//! Running a program that takes minutes and starts others: a package manager, or a marketplace's
//! own installer.
//!
//! It gets a group of processes of its own, so that it can be stopped with what it started, and
//! a Ctrl-C at the terminal does not cut it off in the middle. What it writes goes to a file and
//! not to a pipe, so that nobody waits for a program that it leaves behind.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use super::PATH;

/// The file in its directory that a program's output goes to.
pub const OUTPUT: &str = "output";
/// The one for what it writes of errors and warnings, if that is kept apart.
pub const ERRORS: &str = "errors";
/// The file in its directory that says which process it is, as long as it runs: its number, and
/// when it began, as `/proc/<number>/stat` has it.
pub const RUNNING: &str = "running";
/// The home that such a program gets, the one that `sudo` gives it too.
pub const ROOTS_HOME: &str = "/root";

/// How far a program may go.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    /// How long it has to end by itself once it was told to.
    pub(super) grace: Duration,
    /// More output than this is a program that has gone wrong.
    pub(super) written: u64,
    /// How much of the end of its output is read. All that apt says is far shorter.
    pub(super) read: u64,
}

pub(super) const BOUNDS: Bounds = Bounds {
    grace: Duration::from_secs(30),
    written: 256 * 1024 * 1024,
    read: 16 * 1024 * 1024,
};

/// A program that takes long. One of its arguments may be a secret, so it is never printed.
#[derive(Clone, Copy)]
pub struct Long<'a> {
    /// The program.
    pub program: &'a str,
    /// Its arguments.
    pub args: &'a [String],
    /// What it gets of an environment, beside the usual three.
    pub variables: &'a [(&'a str, &'a str)],
    /// How long it may take.
    pub limit: Duration,
    /// Its errors and warnings go to a place of their own, so that its output can be read by a
    /// program.
    pub is_apart: bool,
    /// The name of a log that it writes in its directory itself.
    pub log: Option<&'a str>,
}

/// How such a program ended.
#[derive(Clone, PartialEq, Eq)]
pub struct Ended {
    /// Its status. `None` if a signal ended it.
    pub status: Option<i32>,
    /// It was stopped, because it took too long or wrote too much.
    pub is_stopped: bool,
    /// Something that it started goes on.
    pub has_left: bool,
    /// What it wrote, or the end of it, from the beginning of a line. It may hold a secret.
    pub output: String,
    /// The output is only the end of what it wrote, so nothing can be decided from it.
    pub is_cut: bool,
    /// The same for its errors and warnings, if they were kept apart.
    pub errors: String,
    /// The same for its own log.
    pub log: String,
}

impl std::fmt::Debug for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ended({:?}, {} bytes)", self.status, self.output.len())
    }
}

impl Ended {
    /// Whether it says itself that all went well.
    #[must_use]
    pub fn is_good(&self) -> bool {
        self.status == Some(0) && !self.is_stopped
    }
}

/// Runs it in a directory that only root can reach, and waits for its end.
///
/// # Errors
///
/// It did not start then, or it cannot be ended.
pub fn run(long: &Long<'_>, directory: &Path) -> io::Result<Ended> {
    run_within(long, directory, BOUNDS)
}

pub(super) fn run_within(long: &Long<'_>, directory: &Path, bounds: Bounds) -> io::Result<Ended> {
    let new = |name| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.join(name))
    };
    let output = new(OUTPUT)?;
    let errors = long.is_apart.then(|| new(ERRORS)).transpose()?;
    let mut command = Command::new(long.program);
    command
        .args(long.args)
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", ROOTS_HOME)
        .env("LC_ALL", "C")
        .envs(long.variables.iter().copied())
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(errors.as_ref().unwrap_or(&output).try_clone()?)
        .process_group(0);
    let mut child = command.spawn()?;
    let group = Pid::from_raw(i32::try_from(child.id()).map_err(io::Error::other)?);
    // If it cannot be written, a later run does not see that this one goes on, and nothing else.
    let running = directory.join(RUNNING);
    let _ = note(&running, child.id());
    let (status, is_stopped) = wait(&mut child, group, &output, long.limit, bounds)?;
    // The number of a group stays taken as long as somebody is in it.
    let has_left = killpg(group, None).is_ok();
    let _ = fs::remove_file(&running);
    let (output, is_cut) = tail(output, bounds.read)?;
    let (errors, _) = errors.map_or(Ok(<_>::default()), |errors| tail(errors, bounds.read))?;
    // That there is none says nothing of how the program ended.
    let log = long.log.map(|name| directory.join(name));
    let log = log.filter(|path| fs::symlink_metadata(path).is_ok_and(|it| it.is_file()));
    let log = log.and_then(|path| tail(File::open(path).ok()?, bounds.read).ok());
    Ok(Ended {
        status: status.code().filter(|_| status.signal().is_none()),
        is_stopped,
        has_left,
        output,
        is_cut,
        errors,
        log: log.unwrap_or_default().0,
    })
}

/// Writes down which process it is.
fn note(path: &Path, id: u32) -> io::Result<()> {
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    writeln!(file, "{id} {}", began(&stat).unwrap_or("-"))
}

/// When a process began, as its `/proc/<number>/stat` says. Its name comes before that in
/// brackets, and can have spaces and brackets in it.
#[must_use]
pub fn began(stat: &str) -> Option<&str> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_ascii_whitespace().nth(19)
}

/// Waits for its end, and stops it with its whole group once it takes too long or writes too
/// much.
fn wait(
    child: &mut Child,
    group: Pid,
    output: &File,
    limit: Duration,
    bounds: Bounds,
) -> io::Result<(ExitStatus, bool)> {
    let until = Instant::now() + limit;
    let too_much = |output: &File, most| output.metadata().is_ok_and(|it| it.len() > most);
    if let Some(status) = ended_by(child, until, || too_much(output, bounds.written))? {
        return Ok((status, false));
    }
    // Whoever of the group still tidies up has the same time as the one that leads it. That one is
    // not waited for before the last signal. So the group's number cannot be anybody else's.
    let _ = killpg(group, Signal::SIGTERM);
    let until = Instant::now() + bounds.grace;
    let mut pause = Duration::from_millis(1);
    while !looked(child, group)? {
        let left = until.saturating_duration_since(Instant::now());
        // The time is there to tidy up, and not to fill the disk.
        if left.is_zero() || too_much(output, 2 * bounds.written) {
            let _ = killpg(group, Signal::SIGKILL);
            break;
        }
        thread::sleep(pause.min(left));
        pause = (pause * 2).min(Duration::from_millis(500));
    }
    let status = ended_by(child, Instant::now() + bounds.grace, || false)?;
    let status = status
        .ok_or_else(|| io::Error::other("it took too long, and could not be ended either"))?;
    Ok((status, true))
}

/// Whether all of a group have ended. If that cannot be told, nobody of it is left to go on.
fn looked(child: &mut Child, group: Pid) -> io::Result<bool> {
    is_empty(child, group).inspect_err(|_| {
        // Nobody has waited for the one that leads it, so the number is still the group's.
        let _ = killpg(group, Signal::SIGKILL);
        let _ = child.wait();
    })
}

/// Whether all of a group have ended, the one that leads it too, which is left as it is: as long
/// as nobody has waited for it, its number is taken.
#[cfg(target_os = "linux")]
fn is_empty(child: &Child, group: Pid) -> io::Result<bool> {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    debug_assert_eq!(u32::try_from(group.as_raw()).ok(), Some(child.id()));
    let only_look = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
    match waitid(Id::Pid(group), only_look) {
        Ok(WaitStatus::StillAlive) | Err(nix::errno::Errno::EINTR) => return Ok(false),
        Ok(_) => {}
        Err(error) => return Err(error.into()),
    }
    // One that cannot be read is no reason to cut the time of the others short.
    let Ok(all) = fs::read_dir("/proc") else {
        return Ok(false);
    };
    let group = group.to_string();
    let runs = |stat: &str| {
        let mut words = stat.rsplit_once(')')?.1.split_ascii_whitespace();
        let (state, of) = (words.next()?, words.nth(1)?);
        Some(of == group && !matches!(state, "Z" | "X"))
    };
    Ok(!all.flatten().any(|entry| {
        let is_number = entry.file_name().as_encoded_bytes()[0].is_ascii_digit();
        let stat = is_number.then(|| fs::read(entry.path().join("stat")).ok());
        let stat = stat.flatten().unwrap_or_default();
        runs(&String::from_utf8_lossy(&stat)).unwrap_or(false)
    }))
}

/// The same where tests run and hostmux does not. There is no look at it there that leaves it as it
/// is, so this waits for it. Its number stays taken as long as somebody is in the group.
#[cfg(not(target_os = "linux"))]
fn is_empty(child: &mut Child, group: Pid) -> io::Result<bool> {
    Ok(child.try_wait()?.is_some() && killpg(group, None).is_err())
}

fn ended_by(
    child: &mut Child,
    until: Instant,
    is_enough: impl Fn() -> bool,
) -> io::Result<Option<ExitStatus>> {
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || is_enough() {
            return Ok(None);
        }
        thread::sleep(pause.min(left));
        pause = (pause * 2).min(Duration::from_millis(500));
    }
}

/// The end of a file, and whether there is more before it. A line that is not whole is left out:
/// the half of a key in it would not be known as one.
fn tail(mut file: File, longest: u64) -> io::Result<(String, bool)> {
    let length = file.metadata()?.len();
    let is_cut = length > longest;
    file.seek(SeekFrom::Start(length.saturating_sub(longest)))?;
    let mut bytes = Vec::new();
    file.take(longest).read_to_end(&mut bytes)?;
    if is_cut {
        let end = bytes.iter().position(|byte| *byte == b'\n');
        bytes.drain(..end.map_or(bytes.len(), |end| end + 1));
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), is_cut))
}
