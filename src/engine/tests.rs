use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::Permissions,
};

use nix::unistd::{getegid, geteuid};
use serde_json::{Value, json};

use super::change::{Change, Keys};
use super::entry::{Standing, Without, put_in, runtimes, standing, take_out};
use super::host::{About, Act, FileAt, Found, HostError, Look, Package, Reload, Service};
use super::listing::{Market, NotMade, Offer};
use super::record::{Record, Row, State};
use super::rooted::{Locked, Rooted, device_of, is_anothers_lock, is_still_at, lock_open};
use super::simulated::{DOCKER, Fault, Item, SimulatedHost};
use super::work::WORK;
use super::{Coordinator, Hands, Phase, Plan, Probe, Step, Stop, apply, record};
use crate::clock::{Clock, ManualClock};
use crate::coordinator::book;
use crate::local::client::Silence;
use crate::machine::long::{ERRORS, Ended, Long, OUTPUT, RUNNING};
use crate::machine::{Container, Exec, Gpu, MachineError, Reading};
use crate::recipe::machine::Machine;
use crate::recipe::{At, Choices, Recipe};
use crate::secret::Secret;
use crate::temp::TempDir;

const NAME: &str = "nvidia-stock";
const PROGRAM: &str = "/usr/bin/nvidia-container-runtime";

/// Configurations in every layout that Docker reads.
const LAYOUTS: &[&str] = &[
    DOCKER,
    "{}",
    "{ }\n",
    "{\n}\n",
    "\n\t{\"debug\":true}",
    "{\"runtimes\":{}}",
    "{\"runtimes\": { }, \"debug\": true}",
    "{\"debug\":true,\"runtimes\":{\"a\":{\"path\":\"/a\"}}}\n",
    "{\"a}\\\"{\": \"}\", \"b\": [1, {\"c\": \"]\\\\\"}], \"n\": -1.5e3 }",
    "{\"\\u0061\": null,\r\n \"runtimes\"  :  {\r\n \"x y\":{\"path\":\"/x\"}\r\n}\r\n}",
];

#[test]
fn an_entry_goes_in_and_comes_out_byte_for_byte() {
    for text in LAYOUTS {
        let (new, entry) = put_in(Some(text), NAME, PROGRAM).unwrap_or_else(|e| panic!("{e}"));
        let mut expected: Value = serde_json::from_str(text).expect("JSON");
        expected["runtimes"][NAME] = json!({ "path": PROGRAM });
        let data: Value = serde_json::from_str(&new).expect("JSON");
        assert_eq!(data, expected);
        assert_eq!(standing(Some(&new), NAME, PROGRAM), Ok(Standing::There));
        assert_eq!(
            take_out(&new, &entry),
            Ok(Without::Text((*text).to_owned())),
            "{text}"
        );
        assert_eq!(take_out(text, &entry), Ok(Without::Same));
    }
    let (new, entry) = put_in(None, NAME, PROGRAM).expect("a new file");
    assert!(entry.made_file && entry.made_table);
    assert_eq!(take_out(&new, &entry), Ok(Without::Nothing));
}

#[test]
fn an_entry_comes_out_of_a_file_that_was_written_anew() {
    for text in LAYOUTS {
        let (new, entry) = put_in(Some(text), NAME, PROGRAM).expect("an entry");
        let mut data: Value = serde_json::from_str(&new).expect("JSON");
        data["added"] = json!([{ "b": 2 }]);
        // As other tools write it: in one line, or with an empty list.
        data["runtimes"][NAME] = json!({ "path": PROGRAM, "runtimeArgs": [] });
        for written in [data.to_string(), format!("{data:#}")] {
            let Ok(Without::Text(left)) = take_out(&written, &entry) else {
                panic!("{written}");
            };
            let mut expected: Value = serde_json::from_str(text).expect("JSON");
            expected["added"] = json!([{ "b": 2 }]);
            let left: Value = serde_json::from_str(&left).expect("JSON");
            assert_eq!(left, expected);
        }
    }
    // The file was made for it, and someone added to it since.
    let (new, entry) = put_in(None, NAME, PROGRAM).expect("a new file");
    let more = new.replacen('{', "{\"debug\": true,", 1);
    let Ok(Without::Text(left)) = take_out(&more, &entry) else {
        panic!("{more}");
    };
    let left: Value = serde_json::from_str(&left).expect("JSON");
    assert_eq!(left, json!({ "debug": true }));
}

#[test]
fn a_configuration_that_is_not_understood_is_refused_without_its_content() {
    for text in [
        "",
        "[]",
        "null",
        "{\"proxy\": \"secret\"",
        "{\"proxy\": \"secret\",}",
        "// secret\n{}",
        "{\"runtimes\": \"secret\"}",
        "{\"runtimes\": null}",
        "{\"secret\": 1, \"secret\": 2}",
        "{\"secret\": 1, \"\\u0073ecret\": 2}",
        "{\"runtimes\": {\"secret\": {}, \"secret\": {}}}",
    ] {
        for why in [
            put_in(Some(text), NAME, PROGRAM).expect_err(text),
            runtimes(Some(text)).expect_err(text),
        ] {
            assert!(!why.contains("secret"), "{why}");
        }
    }
    let other = format!("{{\"runtimes\": {{\"{NAME}\": {{\"path\": \"/x\"}}}}}}");
    assert_eq!(
        standing(Some(&other), NAME, PROGRAM),
        Ok(Standing::Different)
    );
}

/// Notes each command and runs none.
#[derive(Default)]
struct Notes(Mutex<Vec<String>>);

impl Notes {
    fn all(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().expect("the notes"))
    }
}

impl Exec for Notes {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        let command = format!("{program} {}", args.join(" "));
        let answer = match args {
            ["show", "gone", ..] => "LoadState=not-found\nUnitFileState=\nActiveState=inactive\n",
            ["show", "unasked", ..] => "LoadState=loaded\nUnitFileState=bad\nActiveState=active\n",
            ["show", "again", ..] => {
                "LoadState=loaded\nUnitFileState=enabled\nActiveState=activating\n"
            }
            ["show", ..] => "LoadState=loaded\nUnitFileState=enabled\nActiveState=active\n",
            ["--query-gpu=index,uuid,name", ..] => "0, GPU-00000000, A model\n",
            ["--context", _, "ps", ..] => "c1\nc2\nc3\n",
            ["--context", _, "inspect", ..] => "nvidia /one\nrunc /two\nnvidia /three\n",
            ["--show", format] => {
                assert_eq!(
                    *format,
                    "--showformat=${Package}\t${db:Status-Status}\t${Version}\n"
                );
                "one\tinstalled\t1:2-3\ngone\tconfig-files\t1\nhalf\thalf-configured\t2\n\
                 never\tnot-installed\t\n"
            }
            ["--context", ..] => "{\"runc\":{\"path\":\"runc\"},\"nvidia\":{\"path\":\"x\"}}\n",
            _ => "",
        };
        self.0.lock().expect("the notes").push(command);
        Ok(answer.to_owned())
    }

    fn run_long(&self, long: &Long<'_>, directory: &Path) -> Result<Ended, MachineError> {
        let mut all = self.0.lock().expect("the notes");
        let inside = fs::read_dir(directory).expect("its directory");
        let inside = inside.map(|it| it.expect("a file").file_name().into_string());
        let mut inside: Vec<String> = inside.map(|name| name.expect("a name")).collect();
        inside.sort_unstable();
        all.push(format!(
            "{} {} in {inside:?}",
            long.program,
            long.args.join(" ")
        ));
        fs::write(directory.join(OUTPUT), "said").expect("its output");
        Ok(super::simulated::ended(0, "said"))
    }
}

fn file(text: &str, mode: u32) -> FileAt {
    FileAt {
        bytes: text.as_bytes().to_vec(),
        mode,
        uid: geteuid().as_raw(),
        gid: getegid().as_raw(),
    }
}

#[test]
fn files_are_put_in_place_as_a_whole_and_links_are_not_followed() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let (uid, gid) = (geteuid().as_raw(), getegid().as_raw());
    assert_eq!(host.find("/etc/x"), Ok(Found::Nothing));
    host.make_directory("/etc", 0o750, uid, gid).expect("made");
    assert_eq!(
        host.find("/etc"),
        Ok(Found::Directory {
            mode: 0o750,
            uid,
            gid
        })
    );
    assert!(host.make_directory("/etc", 0o750, uid, gid).is_err());

    // What a stopped run left beside it is no obstacle, and neither is it kept.
    let beside = directory.path().join("etc/x.hostmux-new");
    fs::write(&beside, "half").expect("a file");
    host.clear_beside("/etc/x").expect("cleared");
    host.clear_beside("/etc/x").expect("no error");
    assert!(!beside.exists());
    fs::write(&beside, "half").expect("a file");
    for (text, mode) in [("one", 0o600), ("two", 0o640)] {
        host.write("/etc/x", &file(text, mode)).expect("written");
        assert_eq!(host.find("/etc/x"), Ok(Found::File(file(text, mode))));
        assert!(!beside.exists());
    }

    let hidden = directory.path().join("etc/.a");
    fs::write(&hidden, "hidden").expect("a file");
    let names = [".a", "x"].map(str::to_owned).to_vec();
    assert_eq!(host.entries("/etc"), Ok(names));
    assert_eq!(host.entries("/nothing"), Ok(Vec::new()));
    assert!(host.entries("/etc/x").is_err());
    fs::remove_file(hidden).expect("removed");

    // A link is told, not read, and replaced as itself.
    let outside = directory.path().join("outside");
    fs::write(&outside, "outside").expect("a file");
    symlink(&outside, directory.path().join("etc/link")).expect("a link");
    assert_eq!(host.find("/etc/link"), Ok(Found::Other));
    assert!(host.entries("/etc/link").is_err());
    host.write("/etc/link", &file("new", 0o600))
        .expect("written");
    assert_eq!(fs::read_to_string(&outside).expect("text"), "outside");
    host.remove_file("/etc/link").expect("removed");

    assert_eq!(host.remove_directory("/etc"), Ok(false));
    fs::write(&beside, "half").expect("a file");
    host.remove_file("/etc/x").expect("removed");
    host.remove_file("/etc/x").expect("no error");
    assert!(!beside.exists());
    assert_eq!(host.remove_directory("/etc"), Ok(true));
    assert_eq!(host.remove_directory("/etc"), Ok(true));
    host.remove_file("/etc/x").expect("no error");
    assert!(host.write("/etc/x", &file("", 0o600)).is_err());
    assert!(notes.all().is_empty());
}

/// Only root can give a file to root. Whoever else tries leaves the old one, and nothing beside
/// it.
#[test]
fn a_program_is_put_in_place_as_a_whole_or_not_at_all() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let at = |name: &str| directory.path().join(name);
    let this = fs::read(std::env::current_exe().expect("a path")).expect("a program");
    let is_root = geteuid().is_root();
    for (name, new) in [("this", &this), ("copy", &b"another".to_vec())] {
        fs::write(at("program"), "the old one").expect("a file");
        fs::write(at("other"), "another").expect("a file");
        let done = match name {
            "this" => host.install_this_program("/program"),
            _ => host.copy_program("/other", "/program"),
        };
        assert_eq!(done.is_ok(), is_root, "{name}: {done:?}");
        let now = fs::read(at("program")).expect("a program");
        match is_root {
            true => assert!(now == *new, "{name}"),
            false => assert_eq!(now, b"the old one", "{name}"),
        }
        let count = fs::read_dir(directory.path()).expect("a directory").count();
        assert_eq!(count, 2, "{name}");
    }
    assert!(host.copy_program("/gone", "/program").is_err());
    fs::write(at("other"), "").expect("a file");
    assert!(
        host.copy_program("/other", "/program").is_err(),
        "it is empty"
    );
}

#[test]
fn no_path_leads_out_of_the_machine_or_into_a_message() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    for path in ["", "/", "secret", "/a/../secret", "/a/./secret", "//secret"] {
        let error = host.find(path).expect_err(path);
        assert!(!error.0.contains("secret"));
        assert!(host.write(path, &file("", 0o600)).is_err(), "{path}");
        assert!(host.remove_file(path).is_err(), "{path}");
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let temporary = std::env::temp_dir();
    for real in ["/", "/usr", "/etc"]
        .map(Path::new)
        .iter()
        .chain(&[source, &temporary])
    {
        assert!(Rooted::under(real, &notes, &notes).is_err(), "{real:?}");
    }
    let up = directory.path().join("../".repeat(30));
    assert!(Rooted::under(&up, &notes, &notes).is_err());
}

#[test]
fn only_one_run_has_the_lock() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    fs::create_dir(directory.path().join("state")).expect("a directory");
    let first = host.lock("/state").expect("no error");
    assert!(first.is_some());
    assert!(host.lock("/state").expect("no error").is_none());
    drop(first);
    assert!(host.lock("/state").expect("no error").is_some());
    assert!(host.lock("/gone").is_err());

    // A run opened the directory, and the one before it took it away and made
    // room for a third. The lock on what is gone would keep nobody out.
    let state = directory.path().join("state");
    let open = fs::File::open(&state).expect("a directory");
    assert!(is_still_at(&open, &state).expect("it is there"));
    fs::remove_dir(&state).expect("removed");
    assert!(!is_still_at(&open, &state).expect("it is gone"));
    fs::create_dir(&state).expect("a directory");
    assert!(!is_still_at(&open, &state).expect("it is another"));
    assert!(lock_open(open, &state).expect("no error").is_none());
    let open = fs::File::open(&state).expect("a directory");
    assert!(lock_open(open, &state).expect("no error").is_some());
}

/// Whether another run is at work is read from the system's own list, and nobody is turned away
/// by whoever looks.
#[test]
fn the_lock_of_another_run_is_seen() {
    let locks = "\
1: POSIX  ADVISORY  WRITE 700 08:02:41 0 EOF
2: FLOCK  ADVISORY  WRITE 800 08:02:42 0 EOF
2: -> FLOCK  ADVISORY  WRITE 801 08:02:43 0 EOF
3: FLOCK  ADVISORY  READ 802 08:02:44 0 EOF
4: FLOCK
";
    let on = |device, inode| Locked { inode, device };
    let here = Some((8, 2));
    for device in [here, None] {
        assert!(is_anothers_lock(locks, on(device, 42), 1));
        // Its own, one that waits, one of another kind, and one on another file.
        assert!(!is_anothers_lock(locks, on(device, 42), 800));
        for inode in [41, 43, 44, 4] {
            assert!(!is_anothers_lock(locks, on(device, inode), 1), "{inode}");
        }
    }
    // A file of the same number on another file system.
    assert!(!is_anothers_lock(locks, on(Some((8, 3)), 42), 1));
    // The numbers are written to the base of sixteen there, and of ten in the list of mounts.
    let locks = locks.replace("08:02:42", "103:1a:42");
    let mounts = "\
25 1 0:23 / /proc rw - proc proc rw
31 1 259:26 / /var rw,relatime shared:1 - btrfs /dev/one rw
";
    let device = device_of("pos:\t0\nflags:\t0100000\nmnt_id:\t31\nino:\t42\n", mounts);
    assert_eq!(device, Some((259, 26)));
    assert!(is_anothers_lock(&locks, on(device, 42), 1));
    assert_eq!(device_of("mnt_id:\t3\n", mounts), None);
    assert_eq!(device_of("", ""), None);

    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    assert_eq!(host.is_locked("/state"), Ok(false));
    fs::create_dir(directory.path().join("state")).expect("a directory");
    assert_eq!(host.is_locked("/state"), Ok(false));
    if cfg!(target_os = "linux") {
        let state = directory.path().join("state");
        let mut other = std::process::Command::new("flock")
            .arg(&state)
            .args(["-c", "echo has it; read line"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("flock is there");
        let mut said = [0; 7];
        let out = other.stdout.as_mut().expect("its words");
        std::io::Read::read_exact(out, &mut said).expect("it has the lock");
        // It is the process that took it, or a child that has it from there.
        assert_eq!(host.is_locked("/state"), Ok(true));
        drop(other.stdin.take());
        other.wait().expect("it ends");
        assert_eq!(host.is_locked("/state"), Ok(false));
    }
}

#[test]
fn a_program_is_told_by_its_digest() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    assert_eq!(host.digest("/program"), Ok(None));
    fs::write(directory.path().join("program"), "abc").expect("a file");
    let digest = crate::digest::sha256(b"abc");
    assert_eq!(host.digest("/program"), Ok(Some(digest)));
    fs::create_dir(directory.path().join("other")).expect("a directory");
    assert!(host.digest("/other").is_err());
    // What is behind a link is another file, and a pipe is not waited for.
    symlink("program", directory.path().join("link")).expect("a link");
    let said = host.digest("/link").expect_err("a link");
    assert!(said.0.ends_with("it is a link"), "{said}");
    let pipe = directory.path().join("pipe");
    nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).expect("a pipe");
    let said = host.digest("/pipe").expect_err("a pipe");
    assert!(said.0.ends_with("it is no plain file"), "{said}");
    assert_eq!(host.is_this_program("/pipe"), Ok(false));
    // It has no bytes on the disk.
    let large = fs::File::create(directory.path().join("large")).expect("a file");
    large.set_len(512 * 1024 * 1024 + 1).expect("its length");
    let said = host.digest("/large").expect_err("too large");
    assert!(said.0.ends_with("it is too large"), "{said}");
}

/// What systemd says of a service that runs and whose file is gone: `bad`, or nothing once it has
/// read its files again. Its link is still there, and a disable fails.
#[test]
fn a_service_without_its_file_is_enabled_as_long_as_its_link_is_there() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let links = directory
        .path()
        .join("etc/systemd/system/multi-user.target.wants");
    fs::create_dir_all(&links).expect("a directory");
    for name in ["gone", "unasked"] {
        assert!(!host.service(name).expect("a service").is_enabled, "{name}");
        let file = format!("{name}.service");
        // It leads nowhere.
        let to = format!("/etc/systemd/system/{file}");
        std::os::unix::fs::symlink(to, links.join(file)).expect("a link");
        assert!(host.service(name).expect("a service").is_enabled, "{name}");
    }
    fs::remove_dir_all(&links).expect("no directory");
    std::os::unix::fs::symlink(&links, &links).expect("a link to itself");
    let untold = host.service("gone").map_err(|error| error.0);
    let why = untold.expect_err("nobody can tell");
    assert!(
        why.contains("starts with the machine cannot be told"),
        "{why}"
    );
}

#[test]
fn the_commands_are_these_and_no_shell() {
    let directory = TempDir::new();
    let (look, act) = (Notes::default(), Notes::default());
    let host = Rooted::under(directory.path(), &look, &act).expect("a machine");
    let service = host.service("hostmux").expect("a service");
    assert!(service.is_known && service.is_enabled && service.is_active);
    let gone = host.service("gone").expect("a service");
    assert!(!gone.is_known && !gone.is_enabled && !gone.is_active);
    let again = host.service("again").expect("a service");
    assert!(again.is_changing && !again.is_active && !service.is_changing && !gone.is_changing);
    let runtimes = host.docker_runtimes().expect("runtimes");
    assert_eq!(runtimes.into_iter().collect::<Vec<_>>(), ["nvidia", "runc"]);
    let made_with = host.containers_of("nvidia").expect("containers");
    assert_eq!(made_with.into_iter().collect::<Vec<_>>(), ["one", "three"]);
    assert_eq!(
        look.all(),
        [
            "systemctl show hostmux --property=LoadState,UnitFileState,ActiveState",
            "systemctl show gone --property=LoadState,UnitFileState,ActiveState",
            "systemctl show again --property=LoadState,UnitFileState,ActiveState",
            "docker --context default info --format {{json .Runtimes}}",
            "docker --context default ps --all --quiet --no-trunc",
            "docker --context default inspect --type container --format {{.HostConfig.Runtime}} \
             {{.Name}} c1 c2 c3",
        ]
    );
    // Reading never uses the commands that change something.
    assert!(act.all().is_empty());

    host.add_user("u", "/home/u", false).expect("done");
    host.add_user("u", "/home/u", true).expect("done");
    host.leave_group("u").expect("done");
    host.remove_user("u").expect("done");
    host.remove_group("u").expect("done");
    host.enable("s", true).expect("done");
    host.enable("s", false).expect("done");
    host.run("s", true).expect("done");
    host.run("s", false).expect("done");
    for what in [Reload::Docker, Reload::Systemd, Reload::Coordinator] {
        host.reload(what).expect("done");
    }
    let user = "useradd --system --no-create-home --home-dir /home/u --shell /usr/sbin/nologin";
    assert_eq!(
        act.all(),
        [
            &format!("{user} --user-group u"),
            &format!("{user} --gid u u"),
            "usermod --gid nogroup u",
            "userdel u",
            "groupdel u",
            "systemctl enable s",
            "systemctl disable s",
            "systemctl start s",
            "systemctl stop s",
            "systemctl reload docker",
            "systemctl daemon-reload",
            "systemctl try-restart hostmux",
        ]
    );
    assert!(look.all().is_empty());
}

#[test]
fn a_program_is_compared_whole() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let this = std::env::current_exe().expect("this program");
    let there = directory.path().join("p");
    fs::copy(&this, &there).expect("a copy");
    fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).expect("rights");
    assert_eq!(host.is_this_program("/p"), Ok(true));
    let mut bytes = fs::read(&there).expect("bytes");
    *bytes.last_mut().expect("a byte") ^= 1;
    fs::write(&there, bytes).expect("written");
    assert_eq!(host.is_this_program("/p"), Ok(false));
    assert!(host.is_this_program("/gone").is_err());
    assert!(host.free_space("/not/there/yet").expect("a number") > 0);
}

/// A machine under a directory whose files count as root's: a test is not root.
struct AsRoots<'a>(Rooted<&'a Notes>);

impl Look for AsRoots<'_> {
    fn is_root(&self) -> bool {
        true
    }

    fn find(&self, path: &str) -> Result<Found, HostError> {
        Ok(match self.0.find(path)? {
            Found::File(file) => Found::File(FileAt {
                uid: 0,
                gid: 0,
                ..file
            }),
            Found::Directory { mode, .. } => Found::Directory {
                mode,
                uid: 0,
                gid: 0,
            },
            found => found,
        })
    }

    fn both_ends(&self, path: &str) -> Result<Vec<Vec<u8>>, HostError> {
        self.0.both_ends(path)
    }

    fn leads_to(&self, path: &str) -> Result<Option<String>, HostError> {
        self.0.leads_to(path)
    }

    fn about(&self, path: &str) -> Result<Option<About>, HostError> {
        let about = self.0.about(path)?;
        Ok(about.map(|about| About { uid: 0, ..about }))
    }

    fn free_space(&self, path: &str) -> Result<u64, HostError> {
        self.0.free_space(path).map(|_| 1 << 40)
    }

    fn entries(&self, path: &str) -> Result<Vec<String>, HostError> {
        self.0.entries(path)
    }

    fn is_this_program(&self, path: &str) -> Result<bool, HostError> {
        self.0.is_this_program(path)
    }

    fn digest(&self, path: &str) -> Result<Option<String>, HostError> {
        self.0.digest(path)
    }

    fn is_locked(&self, directory: &str) -> Result<bool, HostError> {
        self.0.is_locked(directory)
    }

    fn variable(&self, _: &str) -> Option<String> {
        None
    }

    fn processor(&self) -> &'static str {
        self.0.processor()
    }

    fn has_command(&self, name: &str) -> bool {
        self.0.has_command(name)
    }

    fn gpus(&self) -> Result<Vec<Gpu>, HostError> {
        self.0.gpus()
    }

    fn on_gpus(&self) -> Result<(Reading, Vec<Container>), HostError> {
        self.0.on_gpus()
    }

    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError> {
        self.0.docker_runtimes()
    }

    fn containers_of(&self, runtime: &str) -> Result<BTreeSet<String>, HostError> {
        self.0.containers_of(runtime)
    }

    fn containers(&self) -> Result<BTreeSet<String>, HostError> {
        self.0.containers()
    }

    fn packages(&self) -> Result<BTreeMap<String, Package>, HostError> {
        self.0.packages()
    }

    fn service(&self, name: &str) -> Result<Service, HostError> {
        // Before setup, systemd knows Docker and not hostmux.
        self.0.service(if name == "docker" { name } else { "gone" })
    }

    fn read_coordinator(&self, socket: &str, path: &str) -> Result<(u16, Value), Silence> {
        self.0.read_coordinator(socket, path)
    }
}

/// Files as a stock Ubuntu has them, by `ls -l` on one: `/etc/os-release` is a
/// link, and a program is larger than any file that setup reads.
fn lay_out(root: &Path) {
    let simulated = SimulatedHost::ready().content();
    for (path, item) in &simulated.items {
        let at = root.join(path.trim_start_matches('/'));
        fs::create_dir_all(at.parent().expect("a parent")).expect("a directory");
        let mode = match item {
            Item::Directory(mode, ..) => {
                fs::create_dir_all(&at).expect("a directory");
                *mode
            }
            Item::File(file) => {
                fs::write(&at, &file.bytes).expect("a file");
                file.mode
            }
            Item::Program { mode, .. } => {
                fs::copy(std::env::current_exe().expect("this program"), &at).expect("a copy");
                assert!(fs::metadata(&at).expect("a copy").len() > super::host::LONGEST);
                *mode
            }
            Item::Link | Item::LinkOf(_) | Item::LinkTo(_) => {
                assert_eq!(path, "/etc/os-release");
                symlink("../usr/lib/os-release", &at).expect("a link");
                continue;
            }
        };
        fs::set_permissions(&at, Permissions::from_mode(mode)).expect("rights");
    }
    for command in ["docker", "nvidia-smi", "systemctl"] {
        fs::write(root.join("usr/bin").join(command), "").expect("a command");
    }
}

/// What is installed is read from dpkg, and what takes long gets a directory that is cleared.
#[test]
fn packages_are_read_and_the_work_is_cleared() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let there = host.packages().expect("the packages");
    let there: Vec<_> = there
        .iter()
        .map(|(name, it)| (name.as_str(), it.version.as_str(), it.is_whole))
        .collect();
    assert_eq!(there, [("half", "2", false), ("one", "1:2-3", true)]);
    let names = host.containers().expect("the containers");
    assert_eq!(names, ["one", "two", "three"].map(str::to_owned).into());
    notes.all();

    let work = directory.path().join(WORK.trim_start_matches('/'));
    host.clear_work().expect("nothing is there");
    fs::create_dir_all(&work).expect("a directory");
    let args = ["x".to_owned()];
    let long = Long {
        program: "sh",
        args: &args,
        variables: &[],
        limit: Duration::from_secs(1),
        is_apart: true,
        log: None,
    };
    for _ in 0..2 {
        // Neither the output of the one before is there, nor its errors, nor its process.
        fs::write(work.join(OUTPUT), "").expect("a file");
        fs::write(work.join(ERRORS), "").expect("a file");
        fs::write(work.join(RUNNING), "1 1").expect("a file");
        fs::write(work.join("kept"), "").expect("a file");
        host.run_long(&long).expect("it ran");
    }
    assert_eq!(notes.all(), ["sh x in [\"kept\"]"; 2]);
    // What a link leads to stays.
    let other = directory.path().join("other");
    fs::create_dir(&other).expect("a directory");
    fs::write(other.join("theirs"), "").expect("a file");
    symlink(&other, work.join("link")).expect("a link");
    host.clear_work().expect("it is cleared");
    assert!(!work.exists() && other.join("theirs").exists());
    symlink(&other, &work).expect("a link");
    let _ = host.clear_work();
    assert!(other.join("theirs").exists());
}

/// Of a log of any length the beginning and the end are read, on real files as on the simulated
/// machine, and no link is followed.
#[test]
fn of_a_long_file_both_ends_are_read() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let real = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let simulated = SimulatedHost::default();
    let longest = usize::try_from(super::host::LONGEST).expect("a length");
    for length in [0, 5, longest, longest + 1, 3 * longest] {
        let mut text = "x".repeat(length);
        if length > 4 {
            text.replace_range(..2, "be");
            text.replace_range(length - 2.., "en");
        }
        fs::write(directory.path().join("log"), &text).expect("a file");
        simulated.put("/log", &text);
        let ends = real.both_ends("/log").expect("it is read");
        assert!(ends == simulated.both_ends("/log").expect("it is read"));
        assert_eq!(ends.len(), if length > longest { 2 } else { 1 });
        assert!(ends[0] == text.as_bytes()[..length.min(longest)]);
        assert!(text.as_bytes().ends_with(ends.last().expect("an end")));
    }
    symlink("log", directory.path().join("link")).expect("a link");
    assert!(real.both_ends("/link").is_err());
    simulated.change(|content| drop(content.items.insert("/link".to_owned(), Item::Link)));
    assert!(simulated.both_ends("/link").is_err());
    assert_eq!(real.both_ends("/gone"), Ok(Vec::new()));
    fs::create_dir(directory.path().join("d")).expect("a directory");
    assert_eq!(real.both_ends("/d"), Ok(Vec::new()));
}

/// Whoever owns a log's directory can put a pipe there, on which a reader would wait for ever.
#[test]
fn a_pipe_in_the_place_of_a_log_is_not_waited_for() {
    let directory = TempDir::new();
    let pipe = directory.path().join("log");
    nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).expect("a pipe");
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let reads = scope.spawn(|| {
            let notes = Notes::default();
            let real = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
            let _ = tell.send((real.both_ends("/log"), real.find("/log")));
        });
        let ends = told.recv_timeout(Duration::from_secs(20));
        // Lets a reader that does wait go, so that the test ends.
        while ends.is_err() && !reads.is_finished() {
            let _ = fs::OpenOptions::new().read(true).write(true).open(&pipe);
        }
        reads.join().expect("it ends");
        assert_eq!(ends, Ok((Ok(Vec::new()), Ok(Found::Other))));
    });
}

#[test]
fn a_link_is_read_and_not_followed() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let real = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let simulated = SimulatedHost::default();
    symlink("/usr/bin/bash", directory.path().join("exe")).expect("a link");
    simulated.change(|content| {
        let link = Item::LinkTo("/usr/bin/bash".to_owned());
        content.items.insert("/exe".to_owned(), link);
    });
    fs::write(directory.path().join("file"), "x").expect("a file");
    simulated.put("/file", "x");
    for look in [&real as &dyn Look, &simulated] {
        let to = Ok(Some("/usr/bin/bash".to_owned()));
        assert_eq!(look.leads_to("/exe"), to);
        assert_eq!(look.leads_to("/file"), Ok(None));
        assert_eq!(look.leads_to("/gone"), Ok(None));
    }
}

/// The probes find the same on real files as on the simulated machine.
#[test]
fn a_stock_layout_on_disk_is_read_like_the_simulated_machine() {
    let found = |look: &dyn Look| -> Vec<(String, &'static str)> {
        let machine = Machine {
            need_runtime: vec!["cdaq".to_owned()],
            ports: [(23, None)].into(),
            ..Machine::default()
        };
        let plan = Plan::build(
            &machine.steps(
                &Choices::default(),
                At {
                    look,
                    keys: &Keys::new(),
                },
            ),
            look,
            &Record::default(),
        );
        let state = |probe: &Probe| match probe {
            Probe::Satisfied => "satisfied",
            Probe::Needed(_) => "needed",
            Probe::Blocked(_) => "blocked",
            Probe::Unknown(why) => panic!("{why}"),
        };
        let steps = plan.steps.iter();
        steps
            .map(|step| (step.id.clone(), state(&step.probe)))
            .collect()
    };
    type OnDisk = fn(&Path);
    type Simulated = fn(&SimulatedHost);
    let cases: [(&str, OnDisk, Simulated, &[&str]); 4] = [
        ("as it comes", |_| {}, |_| {}, &[]),
        (
            "others can put another program there",
            |root| {
                fs::set_permissions(root.join("usr/local/bin"), Permissions::from_mode(0o777))
                    .expect("rights");
            },
            |host| {
                host.change(|content| {
                    let open = Item::Directory(0o777, 0, 0);
                    content.items.insert("/usr/local/bin".to_owned(), open);
                });
            },
            &["machine-program"],
        ),
        (
            "the settings' directory is closed",
            |root| {
                fs::create_dir(root.join("etc/hostmux")).expect("a directory");
                fs::set_permissions(root.join("etc/hostmux"), Permissions::from_mode(0o700))
                    .expect("rights");
            },
            |host| {
                host.change(|content| {
                    let closed = Item::Directory(0o700, 0, 0);
                    content.items.insert("/etc/hostmux".to_owned(), closed);
                });
            },
            &["machine-service"],
        ),
        (
            "Docker's configuration and the system's name are links",
            |root| {
                for path in ["etc/docker/daemon.json", "usr/lib/os-release"] {
                    fs::remove_file(root.join(path)).expect("removed");
                    symlink("/nonexistent", root.join(path)).expect("a link");
                }
            },
            |host| {
                host.change(|content| {
                    for path in ["/etc/docker/daemon.json", "/usr/lib/os-release"] {
                        content.items.insert(path.to_owned(), Item::Link);
                    }
                });
            },
            &["machine-system", "machine-runtime"],
        ),
    ];
    for (what, on_disk, simulated, blocked) in cases {
        let directory = TempDir::new();
        lay_out(directory.path());
        on_disk(directory.path());
        let notes = Notes::default();
        let real = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
        let host = SimulatedHost::ready();
        simulated(&host);
        let steps = found(&AsRoots(real));
        assert_eq!(steps, found(&host), "{what}");
        let is_blocked = |step: &&(String, &str)| step.1 == "blocked";
        let ids: Vec<&str> = steps
            .iter()
            .filter(is_blocked)
            .map(|it| it.0.as_str())
            .collect();
        assert_eq!(ids, blocked, "{what}");
    }
}

/// A machine with setup's user, settings and holds, on which the coordinator runs.
fn running() -> SimulatedHost {
    let host = SimulatedHost::ready();
    for (path, row) in [
        ("/etc/passwd", "hostmux:x:997:997::/:/usr/sbin/nologin\n"),
        ("/etc/group", "hostmux:x:997:\n"),
    ] {
        let text = host.text(path).expect("a file");
        host.put(path, &format!("{text}{row}"));
    }
    host.put(crate::service::SETTINGS, "{}");
    host.change(|content| {
        let service = Service {
            is_known: true,
            is_enabled: true,
            is_active: true,
            is_changing: false,
        };
        content.services.insert("hostmux".to_owned(), service);
    });
    let first = String::from_utf8(book::first()).expect("text");
    host.put("/var/lib/hostmux/holds.json", &first);
    host
}

/// No step here makes a listing.
struct NoMarket;

impl Market for NoMarket {
    fn list(&self, _: &Offer, _: &Keys, _: &dyn Look) -> Result<Vec<String>, NotMade> {
        panic!("nothing is listed");
    }

    fn installer(&self, _: &str, _: &dyn Look) -> Result<Vec<u8>, String> {
        panic!("nothing is installed");
    }
}

/// The file says who has a GPU. One that came after the plan was made is not written over,
/// whatever is in it.
#[test]
fn a_file_of_holds_that_is_there_is_never_written_over() {
    let at = Change::Holds.place();
    let make = |host: &SimulatedHost| {
        Change::Holds.make(host, &ManualClock::default(), &Keys::new(), true)
    };
    for there in ["", "{\"format\":1,\"holds\":[", "a file of the host's"] {
        let host = SimulatedHost::default();
        host.put(&at, there);
        make(&host).expect("there is a file");
        assert_eq!(host.text(&at).as_deref(), Some(there));
        assert_eq!(host.calls(), [""; 0]);
    }
    let host = SimulatedHost::default();
    host.change(|content| drop(content.items.insert(at.clone(), Item::Link)));
    assert!(make(&host).is_err());
    assert!(host.content().items[&at] == Item::Link);
}

/// What the looks at the coordinator find, one a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Looks {
    /// It runs each time.
    Steady,
    /// Each one is answered, and it never runs.
    Down,
    /// The first one gets no answer. The others are as with `Down`.
    Unseen,
}

/// Plays what the looks find while a run waits for each. A look that is not in the list, or
/// one of the list that nobody took, fails the test.
struct Played {
    host: SimulatedHost,
    looks: Mutex<Vec<Option<bool>>>,
}

impl Played {
    fn new(host: &SimulatedHost, looks: &[Looks]) -> Self {
        let looks = looks.iter().flat_map(|looks| match looks {
            Looks::Steady => vec![Some(true); 3],
            Looks::Down => vec![Some(false); 10],
            Looks::Unseen => [vec![None], vec![Some(false); 9]].concat(),
        });
        let mut looks: Vec<Option<bool>> = looks.collect();
        looks.reverse();
        Self {
            host: host.clone(),
            looks: Mutex::new(looks),
        }
    }
}

impl Clock for Played {
    fn now(&self) -> crate::clock::Timestamp {
        crate::clock::Timestamp::from_unix(0)
    }

    fn elapsed(&self) -> Duration {
        Duration::ZERO
    }

    fn sleep(&self, _: Duration) {
        let look = self.looks.lock().expect("the looks").pop();
        self.host.mend();
        match look.expect("nobody looks more often") {
            None => self.host.break_down("systemctl"),
            Some(is_active) => self.host.change(|content| {
                let service = content.services.get_mut("hostmux").expect("a service");
                (service.is_active, service.is_changing) = (is_active, false);
            }),
        }
    }
}

/// Whether a coordinator ran before a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ran {
    Yes,
    /// It ends again and again, and is between two of its starts.
    Between,
    No,
}

/// What a step changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The settings, which replace older ones.
    File,
    /// The settings, and they cannot be written.
    Unwritten,
    Key,
    /// A key, and then the settings that name it.
    Several,
    Service,
    /// Something that the coordinator does not read.
    Other,
}

/// What the step's own look back says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Back {
    Wanted,
    Not,
    Unknown,
    /// Nobody asks: the change itself failed.
    Unasked,
}

/// What becomes of the step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Done,
    /// It stays, and is on record as started.
    Stays,
    /// It is taken back, on the machine and in the record. The host is told how the
    /// coordinator is.
    TakenBack,
}

/// Every way in which a step and the coordinator can go together: whether one ran before, what
/// the step changes, what the looks find in turn and what the step's look back says; then what
/// becomes of the step, how often the coordinator is told to start again, to start and to stop,
/// and what the host is told of it.
#[test]
fn a_step_and_the_coordinator() {
    let table = [
        // One that runs reads a new file. What is taken back has it start with the old one, and
        // one that has ended is started.
        "Yes     | File     | Steady               | Wanted  | Done      | 1 0 0 | AsBefore",
        "Yes     | File     | Steady Steady        | Not     | TakenBack | 2 0 0 | AsBefore",
        "Yes     | File     | Steady Down          | Not     | TakenBack | 2 0 0 | Down",
        "Yes     | File     | Steady Unseen        | Not     | TakenBack | 2 0 0 | Unseen",
        "Yes     | File     | Steady Steady        | Unknown | Stays     | 1 0 0 | AsBefore",
        "Yes     | File     | Steady Unseen        | Unknown | Stays     | 1 0 0 | Unseen",
        "Yes     | File     | Steady Down Steady   | Unknown | TakenBack | 1 1 0 | AsBefore",
        "Yes     | File     | Steady Down Down     | Unknown | TakenBack | 1 1 0 | Down",
        "Yes     | File     | Steady Down Unseen   | Unknown | TakenBack | 1 1 0 | Unseen",
        "Yes     | File     | Down Steady          | Unasked | TakenBack | 1 1 0 | AsBefore",
        "Yes     | File     | Down Down            | Unasked | TakenBack | 1 1 0 | Down",
        "Yes     | File     | Down Unseen          | Unasked | TakenBack | 1 1 0 | Unseen",
        "Yes     | File     | Unseen Steady        | Unasked | Stays     | 1 1 0 | AsBefore",
        "Yes     | File     | Unseen Unseen        | Unasked | Stays     | 1 1 0 | Unseen",
        "Yes     | File     | Unseen Down Steady   | Unasked | TakenBack | 1 2 0 | AsBefore",
        "Yes     | File     | Unseen Down Down     | Unasked | TakenBack | 1 2 0 | Down",
        "Yes     | File     | Unseen Down Unseen   | Unasked | TakenBack | 1 2 0 | Unseen",
        // A key that goes is not read again.
        "Yes     | Key      | Steady               | Wanted  | Done      | 1 0 0 | AsBefore",
        "Yes     | Key      | Steady Steady        | Not     | TakenBack | 1 0 0 | AsBefore",
        "Yes     | Key      | Steady Steady        | Unknown | Stays     | 1 0 0 | AsBefore",
        "Yes     | Key      | Down Steady          | Unasked | TakenBack | 1 1 0 | AsBefore",
        "Yes     | Key      | Unseen Steady        | Unasked | Stays     | 1 1 0 | AsBefore",
        "Yes     | Key      | Unseen Down Steady   | Unasked | TakenBack | 1 2 0 | AsBefore",
        // systemd starts this one by itself, or somebody is stopping it.
        "Between | File     |                      | Wanted  | Done      | 1 0 0 | AsBefore",
        "Between | File     |                      | Not     | TakenBack | 2 0 0 | AsBefore",
        "Between | File     | Steady               | Unknown | Stays     | 1 0 0 | AsBefore",
        "Between | File     | Unseen               | Unknown | Stays     | 1 0 0 | Unseen",
        "Between | File     | Down                 | Unknown | TakenBack | 1 0 0 | AsBefore",
        "Between | Key      |                      | Wanted  | Done      | 1 0 0 | AsBefore",
        "Between | Key      |                      | Not     | TakenBack | 1 0 0 | AsBefore",
        "Between | Key      | Steady               | Unknown | Stays     | 1 0 0 | AsBefore",
        "Between | Service  | Steady               | Wanted  | Done      | 0 1 0 | AsBefore",
        "Between | Service  | Steady               | Not     | TakenBack | 0 1 0 | AsBefore",
        "Between | Service  | Down                 | Unasked | TakenBack | 0 1 0 | AsBefore",
        // Nothing was written, so one that does not run is not started for it.
        "Yes     | Unwritten | Steady              | Unasked | TakenBack | 1 0 0 | AsBefore",
        "No      | Unwritten |                     | Unasked | TakenBack | 0 0 0 | AsBefore",
        // Each change is read by itself, and all of them stay or go.
        "Yes     | Several  | Steady Steady        | Wanted  | Done      | 2 0 0 | AsBefore",
        "Yes     | Several  | Steady Steady Steady | Unknown | Stays     | 2 0 0 | AsBefore",
        "Yes     | Several  | Steady Steady Steady | Not     | TakenBack | 3 0 0 | AsBefore",
        "Yes     | Several  | Steady Down Steady   | Unasked | TakenBack | 2 1 0 | AsBefore",
        "Yes     | Several  | Steady Unseen Steady | Unasked | Stays     | 2 1 0 | AsBefore",
        "No      | Several  |                      | Unknown | TakenBack | 0 0 0 | AsBefore",
        // One that does not run is left alone by everything but its own step.
        "No      | File     |                      | Wanted  | Done      | 0 0 0 | AsBefore",
        "No      | File     |                      | Not     | TakenBack | 0 0 0 | AsBefore",
        "No      | File     |                      | Unknown | TakenBack | 0 0 0 | AsBefore",
        "No      | Key      |                      | Unknown | TakenBack | 0 0 0 | AsBefore",
        // Its first start. Taken back, it is stopped, and is as it was.
        "No      | Service  | Steady               | Wanted  | Done      | 0 1 0 | AsBefore",
        "No      | Service  | Steady               | Not     | TakenBack | 0 1 1 | AsBefore",
        "No      | Service  | Steady Steady        | Unknown | Stays     | 0 1 0 | AsBefore",
        "No      | Service  | Steady Unseen        | Unknown | Stays     | 0 1 0 | Unseen",
        "No      | Service  | Steady Down          | Unknown | TakenBack | 0 1 1 | AsBefore",
        "No      | Service  | Down                 | Unasked | TakenBack | 0 1 1 | AsBefore",
        "No      | Service  | Unseen Steady        | Unasked | Stays     | 0 1 0 | AsBefore",
        "No      | Service  | Unseen Unseen        | Unasked | Stays     | 0 1 0 | Unseen",
        "No      | Service  | Unseen Down          | Unasked | TakenBack | 0 1 1 | AsBefore",
        // It ran, and did not start with the machine.
        "Yes     | Service  | Steady               | Wanted  | Done      | 0 1 0 | AsBefore",
        "Yes     | Service  | Steady Steady        | Not     | TakenBack | 0 1 0 | AsBefore",
        "Yes     | Service  | Steady Steady        | Unknown | Stays     | 0 1 0 | AsBefore",
        "Yes     | Service  | Down Down            | Unasked | TakenBack | 0 2 0 | Down",
        "Yes     | Service  | Unseen Unseen        | Unasked | Stays     | 0 2 0 | Unseen",
        "Yes     | Service  | Unseen Down Steady   | Unasked | TakenBack | 0 3 0 | AsBefore",
        // The coordinator has nothing to do with it.
        "Yes     | Other    |                      | Wanted  | Done      | 0 0 0 | AsBefore",
        "Yes     | Other    |                      | Not     | TakenBack | 0 0 0 | AsBefore",
        "Yes     | Other    |                      | Unknown | TakenBack | 0 0 0 | AsBefore",
        "No      | Other    |                      | Unknown | TakenBack | 0 0 0 | AsBefore",
    ];
    for row in table {
        walk(row);
    }
}

/// The one of these that has this name.
fn named<T: Copy + std::fmt::Debug>(all: &[T], name: &str) -> T {
    let mut all = all.iter();
    let one = all.find(|it| format!("{it:?}") == name);
    *one.unwrap_or_else(|| panic!("nothing is called {name}"))
}

/// One row of the table.
fn walk(when: &str) {
    use crate::service::SETTINGS;

    let cells: Vec<&str> = when.split('|').map(str::trim).collect();
    let [ran, kind, looks, back, end, counts, told] = cells[..] else {
        panic!("{when}");
    };
    let ran = named(&[Ran::Yes, Ran::Between, Ran::No], ran);
    let kinds = [
        Kind::File,
        Kind::Unwritten,
        Kind::Key,
        Kind::Several,
        Kind::Service,
        Kind::Other,
    ];
    let kind = named(&kinds, kind);
    let looks = looks.split_whitespace();
    let looks = looks.map(|it| named(&[Looks::Steady, Looks::Down, Looks::Unseen], it));
    let looks: Vec<Looks> = looks.collect();
    let backs = [Back::Wanted, Back::Not, Back::Unknown, Back::Unasked];
    let back = named(&backs, back);
    let end = named(&[End::Done, End::Stays, End::TakenBack], end);
    let told_of = [
        Coordinator::AsBefore,
        Coordinator::Down,
        Coordinator::Unseen,
    ];
    let told = named(&told_of, told);

    let host = running();
    let is_new = kind == Kind::Service;
    host.put(super::change::UNIT, "a unit");
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("a service");
        service.is_active = ran == Ran::Yes;
        service.is_changing = ran == Ran::Between;
        service.is_enabled = !is_new;
        for path in ["/etc/hostmux", "/var/lib/hostmux"] {
            let directory = Item::Directory(0o755, 0, 0);
            content.items.insert(path.to_owned(), directory);
        }
    });
    let settings = |text: &str, before: Option<&str>| Change::File {
        path: SETTINGS.to_owned(),
        text: text.to_owned(),
        mode: 0o644,
        group: "root".to_owned(),
        before: before.map(str::to_owned),
        reload: Reload::Coordinator,
    };
    let key = Change::Key {
        path: "/etc/hostmux/one.key".to_owned(),
        marketplace: "one".to_owned(),
        key: "main".to_owned(),
        owner: "hostmux".to_owned(),
    };
    let new = settings("{\"new\":1}", Some("{}"));
    let changes = match kind {
        Kind::File | Kind::Unwritten => vec![new],
        Kind::Key => vec![key],
        Kind::Several => vec![key, new],
        Kind::Service => vec![Change::Service {
            name: "hostmux".to_owned(),
            was_enabled: false,
            was_active: ran == Ran::Yes,
        }],
        Kind::Other => vec![Change::Directory {
            path: "/etc/hostmux/more".to_owned(),
            mode: 0o755,
            owner: "root".to_owned(),
        }],
    };
    let mut record = Record::default();
    if matches!(kind, Kind::File | Kind::Unwritten | Kind::Several) {
        host.put(SETTINGS, "{}");
        record.changes.push(Row {
            step: "step".to_owned(),
            change: settings("{}", None),
            state: State::Done,
            at: ManualClock::default().now(),
            cannot_be_undone: None,
        });
    }
    if kind == Kind::Unwritten {
        // The directory of the record and the record come first.
        host.set_fault(2, Fault::FailsBefore);
    }
    let (rows, items) = (record.changes.clone(), host.content().items);

    // The plan asks, and the run right before the step. What comes third is the look back.
    let asked = Arc::new(Mutex::new(0));
    let (count, needed) = (asked.clone(), changes.clone());
    let probe = move |_: &dyn Look, _: &Record| {
        let mut count = count.lock().expect("a count");
        *count += 1;
        match (*count, back) {
            (1 | 2, _) | (_, Back::Not) => Probe::Needed(needed.clone()),
            (_, Back::Wanted) => Probe::Satisfied,
            (_, Back::Unknown | Back::Unasked) => Probe::Unknown("no answer".to_owned()),
        }
    };
    let steps = [Step {
        id: "step".to_owned(),
        marketplace: None,
        phase: Phase::Coexist,
        says: "a step".to_owned(),
        risks: Vec::new(),
        cannot_be_undone: None,
        listing: None,
        probe: Box::new(probe),
    }];
    let plan = Plan::build(&steps, &host, &record);
    let clock = Played::new(&host, &looks);
    let key = Secret::new("planted-key").expect("a key");
    let mut hands = Hands {
        act: &host,
        clock: &clock,
        keys: &Keys::from([(("one".to_owned(), "main".to_owned()), key)]),
        market: &NoMarket,
        comes_up: &|_, _| Ok(()),
        tell: &mut |_| {},
    };
    let result = apply(&steps, &plan, &mut record, &[], &mut hands);

    assert!(clock.looks.lock().expect("the looks").is_empty(), "{when}");
    let is_asked = *asked.lock().expect("a count") == 3;
    assert_eq!(is_asked, back != Back::Unasked, "{when}");
    let calls = host.calls();
    let count = |name: &str| calls.iter().filter(|call| *call == name).count();
    let made = ["reload Coordinator", "start hostmux", "stop hostmux"].map(count);
    assert_eq!(
        made.map(|it| it.to_string()).join(" "),
        counts,
        "{when}: {calls:?}"
    );
    let is_enabled = host.content().services["hostmux"].is_enabled;
    assert_eq!(is_enabled, !is_new || end != End::TakenBack, "{when}");
    let mut now = host.content().items;
    now.retain(|path, _| !path.starts_with(record::DIRECTORY));
    let mut then = items;
    then.retain(|path, _| !path.starts_with(record::DIRECTORY));
    let is_a_file = kind != Kind::Service;
    assert_eq!(now == then, !is_a_file || end == End::TakenBack, "{when}");
    let state = match end {
        End::Done => {
            assert_eq!(result, Ok(()), "{when}");
            State::Done
        }
        End::Stays | End::TakenBack => {
            let Err(Stop::Failed {
                why,
                left,
                coordinator,
                ..
            }) = result
            else {
                panic!("{when}: {result:?}");
            };
            assert_eq!(coordinator, told, "{when}: {why}");
            assert_eq!(left.is_empty(), end == End::TakenBack, "{when}: {left:?}");
            if end == End::TakenBack {
                assert_eq!(record.changes, rows, "{when}");
                return;
            }
            assert!(left[0].contains("it was made, and stays"), "{when}");
            State::Started
        }
    };
    let rows = record.changes.iter();
    let rows: Vec<_> = rows.map(|row| (row.change.clone(), row.state)).collect();
    let wanted: Vec<_> = changes.into_iter().map(|it| (it, state)).collect();
    assert_eq!(rows, wanted, "{when}");
}
