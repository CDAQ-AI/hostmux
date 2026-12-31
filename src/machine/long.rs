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
/// The file in its directory that says which process it is, as long as it runs: its number, and
/// when it began, as `/proc/<number>/stat` has it.
pub const RUNNING: &str = "running";
/// The home that such a program gets, the one that `sudo` gives it too.
pub const ROOTS_HOME: &str = "/root";

/// How much of the end of its output is read.
const TAIL: u64 = 16 * 1024;
/// More output than this is a program that has gone wrong.
const LONGEST_OUTPUT: u64 = 256 * 1024 * 1024;
/// How long a program has to end by itself once it was told to.
const GRACE: Duration = Duration::from_secs(30);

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
    /// The end of what it wrote. It may hold a secret.
    pub output: String,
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
    run_with_grace(long, directory, GRACE)
}

pub(super) fn run_with_grace(
    long: &Long<'_>,
    directory: &Path,
    grace: Duration,
) -> io::Result<Ended> {
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join(OUTPUT))?;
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
        .stderr(output.try_clone()?)
        .process_group(0);
    let mut child = command.spawn()?;
    let group = Pid::from_raw(i32::try_from(child.id()).map_err(io::Error::other)?);
    // If it cannot be written, a later run does not see that this one goes on, and nothing else.
    let running = directory.join(RUNNING);
    let _ = note(&running, child.id());
    let (status, is_stopped) = wait(&mut child, group, &output, long.limit, grace)?;
    // The number of a group stays taken as long as somebody is in it.
    let has_left = killpg(group, None).is_ok();
    let _ = fs::remove_file(&running);
    Ok(Ended {
        status: status.code().filter(|_| status.signal().is_none()),
        is_stopped,
        has_left,
        output: tail(&mut output)?,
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
    grace: Duration,
) -> io::Result<(ExitStatus, bool)> {
    let until = Instant::now() + limit;
    let too_long = |output: &File| output.metadata().is_ok_and(|it| it.len() > LONGEST_OUTPUT);
    if let Some(status) = ended_by(child, until, || too_long(output))? {
        return Ok((status, false));
    }
    // Its number is its own until it was waited for, so nobody else is hit.
    for signal in [Signal::SIGTERM, Signal::SIGKILL] {
        let _ = killpg(group, signal);
        if let Some(status) = ended_by(child, Instant::now() + grace, || false)? {
            // Whoever of the group did not end with it.
            let _ = killpg(group, Signal::SIGKILL);
            return Ok((status, true));
        }
    }
    Err(io::Error::other(
        "it took too long, and could not be ended either",
    ))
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

fn tail(output: &mut File) -> io::Result<String> {
    let length = output.metadata()?.len();
    output.seek(SeekFrom::Start(length.saturating_sub(TAIL)))?;
    let mut bytes = Vec::new();
    output.take(TAIL).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
