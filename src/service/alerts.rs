//! Where the coordinator's alerts go: the service's log, and a command of the host's own.
//!
//! The command is what the host has put into [`FILE`], beside the settings. It runs as the coordinator does, and
//! whoever can be the coordinator's user can be root here, by way of Docker. So only a
//! program that root alone can change is ever run, by its whole path, without arguments and
//! with nothing of the service's environment. It is given the alert as one line of JSON, and
//! what it writes is thrown away: it may be the host's own secret.
//!
//! Nothing waits for it. The alerts wait in line for one thread, which runs one command at a
//! time and ends one that takes too long.

use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Deserialize;

use crate::clock::{Clock, SystemClock};
use crate::coordinator::note::Note;
use crate::coordinator::{Alert, Alerts};
use crate::engine::change::NAME;
use crate::engine::host::{ENTER, Found, HostError, Kind, Look, READ, Runner};
use crate::machine::{HOME, PATH};

/// The host's file that names the command.
pub const FILE: &str = "alerts.json";

/// What the service's sandbox hides, by `ProtectHome` in its unit.
const HIDDEN: &[&str] = &["/home", "/root", "/run/user"];
/// How long the command may take for one alert.
const LIMIT: Duration = Duration::from_secs(30);
/// How many alerts can wait for it.
const WAITING: usize = 64;

/// Writes one line to the error stream, which the system keeps as the service's log.
fn log(text: &str) {
    // A log that cannot be written must not stop the coordinator.
    let _ = writeln!(io::stderr(), "hostmux: {text}");
}

/// Runs the command for one alert. The error says what went wrong, for the log.
pub type Runs = Box<dyn Fn(&Note) -> Result<(), String> + Send>;

/// Passes alerts on, and never waits.
pub struct Teller {
    clock: SystemClock,
    line: SyncSender<Note>,
    log: fn(&str),
}

impl Teller {
    /// One that runs the command that the host's file names at that moment.
    pub(super) fn new(look: Box<dyn Look>, file: String) -> io::Result<Self> {
        let runs = move |note: &Note| match command(&*look, &file)? {
            Some(program) => run(&program, note, LIMIT),
            None => Ok(()),
        };
        Self::with(Box::new(runs), WAITING, log)
    }

    /// One that runs this for each alert, with so many that can wait for it.
    ///
    /// # Errors
    ///
    /// Fails if the system gives it no thread.
    pub fn with(runs: Runs, waiting: usize, log: fn(&str)) -> io::Result<Self> {
        let (line, alerts) = sync_channel(waiting);
        thread::Builder::new()
            .name("alerts".to_owned())
            .spawn(move || work(&alerts, &runs, log))?;
        Ok(Self {
            clock: SystemClock::default(),
            line,
            log,
        })
    }
}

fn work(alerts: &Receiver<Note>, runs: &Runs, log: fn(&str)) {
    for note in alerts {
        if let Err(why) = runs(&note) {
            log(&format!(
                "the alert command was not given \"{}\" of {}: {why}",
                note.kind, note.at
            ));
        }
    }
}

impl Alerts for Teller {
    fn raise(&self, alert: &Alert) {
        (self.log)(&alert.to_string());
        let note = Note::new(alert, self.clock.now());
        if let Err(TrySendError::Full(note) | TrySendError::Disconnected(note)) =
            self.line.try_send(note)
        {
            (self.log)(&format!(
                "the alert command was not given \"{}\" of {}: too many alerts wait for it",
                note.kind, note.at
            ));
        }
    }
}

/// The command that the host's file names, if there is one and it is safe to run.
///
/// # Errors
///
/// Says what the host has to put right. What the file holds is not repeated.
pub(crate) fn command(look: &dyn Look, file: &str) -> Result<Option<PathBuf>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Setting {
        format: u32,
        command: String,
    }
    let wrong = |why: &str| format!("{file}: {why}");
    let bytes = match look.find(file) {
        Ok(Found::Nothing) => return Ok(None),
        Ok(Found::File(file)) if file.uid == 0 && file.mode & 0o022 == 0 => file.bytes,
        Ok(Found::File(_)) => {
            return Err(wrong(
                "others than root can change it. Run `chown root` and `chmod 644` on it, and look \
                 what is in it",
            ));
        }
        Ok(_) => return Err(wrong("it is no plain file")),
        Err(error) => return Err(wrong(&error.0)),
    };
    let setting: Setting = serde_json::from_slice(&bytes)
        .map_err(|_| wrong("it is not {\"format\": 1, \"command\": \"<absolute path>\"}"))?;
    if setting.format != 1 {
        return Err(wrong("its format is not 1"));
    }
    let program = Path::new(&setting.command);
    let is_plain = setting
        .command
        .strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")));
    if !is_plain {
        return Err(wrong(
            "`command` is not the absolute path of a program. It takes no arguments",
        ));
    }
    let mut above = program.ancestors().skip(1);
    let is_roots = |path: &Path, kind: Kind| {
        let about = look.about(&path.to_string_lossy());
        about
            .map(|it| it.filter(|it| it.kind == kind && it.is_roots_alone()))
            .map_err(|error| wrong(&format!("the command: {error}")))
    };
    let is_safe = above.try_fold(true, |is_safe, path| {
        is_roots(path, Kind::Directory).map(|it| is_safe && it.is_some())
    })?;
    match is_roots(program, Kind::File)? {
        Some(it) if is_safe && it.mode & 0o111 != 0 => {}
        _ => {
            return Err(wrong(
                "`command` does not name a program that root alone can change, in directories that \
                 root alone can change, without a link on the way. It was not run",
            ));
        }
    }
    // Root can read all of it. The one who reads it and runs it cannot.
    if HIDDEN.iter().any(|hidden| program.starts_with(hidden)) {
        return Err(wrong(
            "`command` is in /home, /root or /run/user, which the coordinator's service cannot \
             see. Put the program into /usr/local/sbin",
        ));
    }
    let unread = |error: HostError| wrong(&error.0);
    let runner = Runner::named(look, NAME, &["docker"]).map_err(unread)?;
    let runner = runner.ok_or_else(|| wrong("there is no user hostmux to run the command"))?;
    // A script is read by the one who runs it.
    for (what, path, mode) in [
        (READ, file, "644"),
        (READ | ENTER, &*setting.command, "755"),
    ] {
        if let Some(at) = runner.is_kept_out_by(look, what, path).map_err(unread)? {
            let (whom, mode) = match at == path {
                true => (path, mode),
                false => (&*at, "755"),
            };
            return Err(format!(
                "the user {NAME} runs the command and cannot use {path}, because of the rights of \
                 {whom}. `chmod {mode} {whom}` lets everybody read it, so keep no secret there"
            ));
        }
    }
    Ok(Some(program.to_owned()))
}

/// Runs a command and gives it an alert. When this returns the command has ended. One that took
/// too long was ended with everything it started that stayed in its group.
fn run(program: &Path, note: &Note, limit: Duration) -> Result<(), String> {
    let until = Instant::now() + limit;
    let left = || until.saturating_duration_since(Instant::now());
    match run_while(program, note, &left)? {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(format!("it failed ({status})")),
        None => Err(format!("it did not end in {limit:?} and was stopped")),
    }
}

/// The same for as long as there is time `left`. `None` if it was ended then.
fn run_while(
    program: &Path,
    note: &Note,
    left: &dyn Fn() -> Duration,
) -> Result<Option<ExitStatus>, String> {
    let mut child = Command::new(program)
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", HOME)
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // It can be ended with all that it starts then.
        .process_group(0)
        .spawn()
        .map_err(|error| format!("it cannot be run: {error}"))?;
    let mut line = serde_json::to_vec(note).map_err(|error| error.to_string())?;
    line.push(b'\n');
    if let Some(mut input) = child.stdin.take() {
        // A note is small enough for the pipe, so this does not wait. One that does not read
        // its input is no failure.
        let _ = input.write_all(&line);
    }
    let ended = wait(&mut child, left);
    if !matches!(ended, Ok(Some(_))) {
        end(&child);
        // One that a kill does not end keeps the later alerts waiting, and nothing else.
        let _ = child.wait();
    }
    ended.map_err(|error| format!("it was lost: {error}"))
}

fn end(child: &Child) {
    if let Ok(group) = i32::try_from(child.id()) {
        // It may have ended by itself in the meantime.
        let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
    }
}

fn wait(child: &mut Child, left: &dyn Fn() -> Duration) -> io::Result<Option<ExitStatus>> {
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let left = left();
        if left.is_zero() {
            return Ok(None);
        }
        thread::sleep(pause.min(left));
        pause = (pause * 2).min(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::sync::mpsc::channel;

    use super::*;
    use crate::engine::simulated::{Item, SimulatedHost};
    use crate::names::Marketplace;
    use crate::temp::TempDir;

    const FILE: &str = "/etc/hostmux/alerts.json";

    fn alert() -> Alert {
        Alert::Recovered(Marketplace::try_from("cdaq").expect("a name"))
    }

    fn note() -> Note {
        Note::new(&alert(), SystemClock::default().now())
    }

    /// A shell script in a directory of its own, which goes with the value.
    struct Script(TempDir);

    impl Script {
        fn new(text: &str) -> Self {
            let temp = TempDir::new();
            let directory = temp.path();
            // Another process writes it, so that no child of this one can hold it open for
            // writing while it is run.
            let made = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\"",
                    "sh",
                    text,
                ])
                .arg(directory.join("run"))
                .status();
            assert!(made.expect("a shell").success());
            let mode = Permissions::from_mode(0o755);
            fs::set_permissions(directory.join("run"), mode).expect("a program");
            Self(temp)
        }

        fn program(&self) -> PathBuf {
            self.0.path().join("run")
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.path().join(name)).unwrap_or_default()
        }
    }

    #[test]
    fn a_command_is_given_the_alert_and_nothing_of_the_service() {
        let script = Script::new(
            "d=${0%/*}; cat > $d/alert; env > $d/env; echo $# > $d/count; pwd > $d/pwd",
        );
        let note = note();
        run(&script.program(), &note, LIMIT).expect("it ran");
        let line = script.read("alert");
        assert!(line.ends_with('\n') && line.lines().count() == 1, "{line}");
        let given: serde_json::Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(given, serde_json::to_value(&note).expect("JSON"));
        assert_eq!(given["kind"], "marketplace_recovered");
        assert_eq!(script.read("count"), "0\n");
        assert_eq!(script.read("pwd"), "/\n");
        let env = script.read("env");
        let mut names: Vec<&str> = env.lines().filter_map(|it| it.split('=').next()).collect();
        names.sort_unstable();
        // The shell adds the ones that begin with these.
        names.retain(|name| !matches!(*name, "PWD" | "SHLVL" | "_" | "OLDPWD"));
        assert_eq!(names, ["HOME", "LC_ALL", "PATH"], "{env}");
    }

    #[test]
    fn a_command_that_fails_or_is_not_there_says_so() {
        let script = Script::new("exit 3");
        let why = run(&script.program(), &note(), LIMIT).expect_err("it failed");
        assert!(why.contains("exit status: 3"), "{why}");
        let why = run(&script.0.path().join("nothing"), &note(), LIMIT).expect_err("nothing there");
        assert!(why.contains("cannot be run"), "{why}");
    }

    #[test]
    fn a_command_that_hangs_or_floods_is_ended_with_what_it_started() {
        // The one that floods writes more than any pipe holds, and says how often it did.
        for (name, rounds, text) in [
            ("hangs", 0, "sleep 600 & echo $! > ${0%/*}/child; wait"),
            (
                "floods",
                100,
                "sleep 600 & echo $! > ${0%/*}/child
                while :; do head -c 65536 /dev/zero; echo >> ${0%/*}/rounds; done",
            ),
        ] {
            let script = Script::new(text);
            // Its time is over once it was seen to do so, however long a busy computer takes.
            let is_at_it = || {
                script.read("child").ends_with('\n')
                    && script.read("rounds").lines().count() >= rounds
            };
            let until = Instant::now() + Duration::from_secs(120);
            let left = || match is_at_it() {
                true => Duration::ZERO,
                false => until.saturating_duration_since(Instant::now()),
            };
            let ended = run_while(&script.program(), &note(), &left).expect("it ran");
            assert!(ended.is_none(), "{name}: {ended:?}");
            assert!(is_at_it(), "{name}: it was not seen to");
            let child: i32 = script.read("child").trim().parse().expect("its number");
            // It is gone, or waits for whoever takes its status.
            let is_there = || {
                let mut ps = Command::new("ps");
                ps.args(["-o", "stat=", "-p"]).arg(child.to_string());
                let state = ps.output().expect("ps");
                let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
                !state.is_empty() && !state.starts_with('Z')
            };
            let until = Instant::now() + Duration::from_secs(30);
            while is_there() {
                assert!(Instant::now() < until, "{name}: its child goes on");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// It never ends by itself, so how busy the computer is makes no difference.
    #[test]
    fn a_command_is_ended_after_its_time() {
        let script = Script::new("exec sleep 600");
        let (start, limit) = (Instant::now(), Duration::from_millis(50));
        let why = run(&script.program(), &note(), limit).expect_err("it was ended");
        assert!(why.contains("did not end in 50ms"), "{why}");
        assert!((limit..Duration::from_secs(300)).contains(&start.elapsed()));
    }

    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[test]
    fn a_command_that_hangs_delays_nobody_and_what_it_misses_is_logged() {
        let say = |text: &str| SAID.lock().expect("the log").push(text.to_owned());
        let (begun, begins) = channel();
        let (go_on, waits) = channel::<()>();
        let runs = move |_: &Note| {
            let _ = begun.send(());
            let _ = waits.recv();
            Err("it failed, as the test wants".to_owned())
        };
        let teller = Teller::with(Box::new(runs), 2, say).expect("a thread");
        teller.raise(&alert());
        begins.recv().expect("the first one runs");
        // Nobody ends that one, and each of these returns.
        (0..5).for_each(|_| teller.raise(&alert()));
        let said = SAID.lock().expect("the log").clone();
        let count = |what: &str| said.iter().filter(|it| it.contains(what)).count();
        assert_eq!(count("cdaq is well again"), 6, "{said:?}");
        assert_eq!(count("too many alerts wait"), 3, "{said:?}");
        drop(go_on);
        // The ones that waited had their turn.
        begins.recv().expect("the second one");
        begins.recv().expect("the third one");
    }

    #[test]
    fn a_whole_note_fits_into_a_pipe() {
        let gpu = "GPU-".to_owned() + &"x".repeat(60);
        let mut alert = Alert::RepairNeeded {
            step: "s".repeat(64),
            marketplaces: Vec::new(),
            why: "\u{1f600}\u{7}\"".repeat(9_000),
            fix: "hostmux repair".to_owned(),
        };
        for _ in 0..2 {
            let note = Note::new(&alert, SystemClock::default().now());
            assert!(serde_json::to_vec(&note).expect("JSON").len() < 4_000);
            assert!(!note.message.chars().any(char::is_control));
            alert = Alert::GpuGone {
                gpu: crate::names::GpuId::try_from(gpu.as_str()).expect("a GPU"),
                had_by: "h".repeat(9_000),
                stops_requests: true,
            };
        }
    }

    /// The machine with a command that is safe to run.
    fn host() -> SimulatedHost {
        let host = SimulatedHost::ready();
        for (table, row) in [
            ("/etc/passwd", "hostmux:x:997:997::/:/usr/sbin/nologin\n"),
            ("/etc/group", "hostmux:x:997:\n"),
        ] {
            let rows = host.text(table).expect("a table");
            host.put(table, &(rows + row));
        }
        host.put(FILE, r#"{"format": 1, "command": "/usr/local/bin/tell"}"#);
        host.change(|content| {
            let program = Item::Program {
                build: "theirs".to_owned(),
                mode: 0o755,
                uid: 0,
            };
            let items = &mut content.items;
            items.insert("/usr/local/bin/tell".to_owned(), program);
        });
        host
    }

    #[test]
    fn only_a_program_that_root_alone_can_change_is_run() {
        let tell = "/usr/local/bin/tell";
        assert_eq!(command(&host(), FILE), Ok(Some(PathBuf::from(tell))));
        assert_eq!(command(&SimulatedHost::ready(), FILE), Ok(None));

        type Breaks = fn(&mut std::collections::BTreeMap<String, Item>);
        let breaks: &[(&str, Breaks)] = &[
            ("another's program", |items| {
                let Some(Item::Program { uid, .. }) = items.get_mut("/usr/local/bin/tell") else {
                    panic!("the program");
                };
                *uid = 1000;
            }),
            ("one that others write", |items| {
                let Some(Item::Program { mode, .. }) = items.get_mut("/usr/local/bin/tell") else {
                    panic!("the program");
                };
                *mode = 0o775;
            }),
            ("one that nobody can run", |items| {
                let Some(Item::Program { mode, .. }) = items.get_mut("/usr/local/bin/tell") else {
                    panic!("the program");
                };
                *mode = 0o644;
            }),
            ("a link", |items| {
                items.insert("/usr/local/bin/tell".to_owned(), Item::Link);
            }),
            ("nothing there", |items| {
                items.remove("/usr/local/bin/tell");
            }),
            ("a directory that others write", |items| {
                items.insert("/usr/local/bin".to_owned(), Item::Directory(0o775, 0, 50));
            }),
            ("another's directory further up", |items| {
                items.insert("/usr/local".to_owned(), Item::Directory(0o755, 1000, 0));
            }),
            ("a linked directory", |items| {
                items.insert("/usr/local".to_owned(), Item::Link);
            }),
            ("another's file", |items| {
                let Some(Item::File(file)) = items.get_mut(FILE) else {
                    panic!("the file");
                };
                file.uid = 1000;
            }),
            ("a file that others write", |items| {
                let Some(Item::File(file)) = items.get_mut(FILE) else {
                    panic!("the file");
                };
                file.mode = 0o664;
            }),
            ("a linked file", |items| {
                items.insert(FILE.to_owned(), Item::Link);
            }),
            ("a file that only root reads", |items| {
                let Some(Item::File(file)) = items.get_mut(FILE) else {
                    panic!("the file");
                };
                file.mode = 0o600;
            }),
            ("a program that only root runs", |items| {
                let Some(Item::Program { mode, .. }) = items.get_mut("/usr/local/bin/tell") else {
                    panic!("the program");
                };
                *mode = 0o700;
            }),
            ("a program that only root reads", |items| {
                let Some(Item::Program { mode, .. }) = items.get_mut("/usr/local/bin/tell") else {
                    panic!("the program");
                };
                *mode = 0o711;
            }),
            ("a directory that only root enters", |items| {
                items.insert("/usr/local/bin".to_owned(), Item::Directory(0o700, 0, 0));
            }),
            ("a closed directory over the file", |items| {
                items.insert("/etc/hostmux".to_owned(), Item::Directory(0o700, 0, 0));
            }),
        ];
        for (what, breaks) in breaks {
            let host = host();
            host.change(|content| breaks(&mut content.items));
            assert!(command(&host, FILE).is_err(), "{what}");
        }
        // The rights of its own group are enough.
        let closed = host();
        closed.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(FILE) else {
                panic!("the file");
            };
            (file.mode, file.gid) = (0o640, 997);
        });
        assert_eq!(command(&closed, FILE), Ok(Some(PathBuf::from(tell))));
        // What the sandbox hides cannot be run, whatever its rights are.
        let hidden = host();
        hidden.put(FILE, r#"{"format": 1, "command": "/root/tell"}"#);
        hidden.change(|content| {
            let program = content.items["/usr/local/bin/tell"].clone();
            content.items.insert("/root/tell".to_owned(), program);
            let open = Item::Directory(0o755, 0, 0);
            content.items.insert("/root".to_owned(), open);
        });
        let why = command(&hidden, FILE).expect_err("it is hidden");
        assert!(why.contains("cannot see"), "{why}");
        for (what, text) in [
            ("no path", r#"{"format": 1, "command": "tell"}"#),
            (
                "arguments",
                r#"{"format": 1, "command": "/usr/local/bin/tell now"}"#,
            ),
            (
                "a way round",
                r#"{"format": 1, "command": "/usr/local/bin/../bin/tell"}"#,
            ),
            (
                "a newer format",
                r#"{"format": 2, "command": "/usr/local/bin/tell"}"#,
            ),
            (
                "another field",
                r#"{"format": 1, "command": "/usr/local/bin/tell", "key": "secret"}"#,
            ),
            ("no JSON", "secret"),
        ] {
            let host = host();
            host.put(FILE, text);
            let why = command(&host, FILE).expect_err(what);
            assert!(!why.contains("secret"), "{what}: {why}");
        }
    }
}
