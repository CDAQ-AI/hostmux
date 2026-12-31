//! Running a command of the machine, with a limit on its time and output.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use super::MachineError;
use super::long::{self, Ended, Long};
use crate::threads;

/// The most output that is read from a command.
const LONGEST_OUTPUT: u64 = 8 * 1024 * 1024;

/// How long a command may take.
pub const COMMAND_LIMIT: Duration = Duration::from_secs(10);

/// Where setup looks for the system's programs. It is not the caller's own list:
/// `sudo` can be told to keep that, and root would run what is found there.
pub const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/sbin:/usr/local/bin";
/// The home that setup's commands get. There is none, so no file of a person's
/// tells them what to do: `docker` runs programs that it finds in one.
pub const HOME: &str = "/nonexistent";

/// Runs a command of the machine.
pub trait Exec: Send + Sync {
    /// Runs `program` and returns what it wrote to its output.
    ///
    /// # Errors
    ///
    /// Fails if the command cannot start, does not succeed or does not end in
    /// time. It returns within the time limit whatever the command does.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError>;

    /// Runs a program that takes long, in a directory of its own.
    ///
    /// # Errors
    ///
    /// It did not start then, or cannot be ended.
    fn run_long(&self, long: &Long<'_>, _directory: &Path) -> Result<Ended, MachineError> {
        Err(MachineError(format!("{} cannot be run here", long.program)))
    }
}

/// Runs commands on this machine.
///
/// A command that a kill does not end, such as one that waits on a broken
/// driver, is left behind with the one thread that waits for it. Until it has
/// ended, the same program is not started again.
#[derive(Clone, Debug)]
pub struct SystemExec {
    limit: Duration,
    /// Commands get nothing of this process's environment.
    is_bare: bool,
    /// The programs that were given up on and have not ended.
    stuck: Arc<Mutex<Vec<String>>>,
}

impl Default for SystemExec {
    fn default() -> Self {
        Self::new(COMMAND_LIMIT)
    }
}

impl SystemExec {
    /// Runs commands that may each take as long as `limit`.
    #[must_use]
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            is_bare: false,
            stuck: Arc::default(),
        }
    }

    /// Gives a command nothing of this process's environment, and values of its own
    /// for where programs are and for the home. A key in a variable then stays
    /// here, and no variable can point `docker` at another machine.
    #[must_use]
    pub fn with_bare_environment(mut self) -> Self {
        self.is_bare = true;
        self
    }
}

impl<E: Exec + ?Sized> Exec for &E {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        (**self).run(program, args)
    }

    fn run_long(&self, long: &Long<'_>, directory: &Path) -> Result<Ended, MachineError> {
        (**self).run_long(long, directory)
    }
}

/// A run, as the caller who waits and the thread that works both see it.
#[derive(Default)]
struct Run {
    child: Option<Child>,
    has_ended: bool,
    is_given_up: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every statement that changes these leaves them right.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Exec for SystemExec {
    fn run_long(&self, long: &Long<'_>, directory: &Path) -> Result<Ended, MachineError> {
        let ended = long::run(long, directory);
        ended.map_err(|error| MachineError(format!("{} cannot be run: {error}", long.program)))
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        let failed = |why: String| MachineError(format!("{program} {why}"));
        if lock(&self.stuck).iter().any(|stuck| stuck == program) {
            return Err(failed("has not ended since an earlier call".to_owned()));
        }
        let mut command = Command::new(program);
        if self.is_bare {
            command.env_clear().env("PATH", PATH).env("HOME", HOME);
        }
        command
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        // Starting, reading and waiting can each take for ever, so all three
        // happen on a thread that can be left behind.
        let run = Arc::new(Mutex::new(Run::default()));
        let (send, receive) = mpsc::channel();
        let (theirs, stuck, name) = (run.clone(), self.stuck.clone(), program.to_owned());
        threads::start("command", move || {
            let result = work(&mut command, &theirs);
            let mut run = lock(&theirs);
            run.has_ended = true;
            if run.is_given_up {
                let mut stuck = lock(&stuck);
                if let Some(at) = stuck.iter().position(|stuck| *stuck == name) {
                    stuck.swap_remove(at);
                }
            }
            // Nobody is listening once the limit has passed.
            let _ = send.send(result);
        })
        .map_err(|error| failed(format!("cannot be waited for: {error}")))?;

        let result = receive.recv_timeout(self.limit).or_else(|late| {
            let mut run = lock(&run);
            if run.has_ended {
                // It ended at the last moment.
                return receive.try_recv().map_err(|_| late);
            }
            run.is_given_up = true;
            lock(&self.stuck).push(program.to_owned());
            if let Some(child) = &mut run.child {
                // It may have ended by itself in the meantime.
                let _ = child.kill();
            }
            Err(late)
        });
        let (text, status) = result
            .map_err(|_| failed(format!("did not finish in {:?}", self.limit)))?
            .map_err(&failed)?;
        if !status.success() {
            return Err(failed(format!("failed ({status})")));
        }
        String::from_utf8(text).map_err(|_| failed("did not write UTF-8".to_owned()))
    }
}

/// Runs the command to its end, however long that takes.
fn work(command: &mut Command, run: &Mutex<Run>) -> Result<(Vec<u8>, ExitStatus), String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot be run: {error}"))?;
    let output = child.stdout.take().expect("the output is piped");
    {
        let mut run = lock(run);
        if run.is_given_up {
            let _ = child.kill();
        }
        run.child = Some(child);
    }
    let mut text = Vec::new();
    let read = output.take(LONGEST_OUTPUT + 1).read_to_end(&mut text);
    let is_too_long = text.len() as u64 > LONGEST_OUTPUT;
    if is_too_long || read.is_err() {
        if let Some(child) = &mut lock(run).child {
            let _ = child.kill();
        }
    }
    let status = wait(run).map_err(|error| format!("was lost: {error}"))?;
    read.map_err(|error| format!("cannot be read: {error}"))?;
    if is_too_long {
        return Err("wrote too much".to_owned());
    }
    Ok((text, status))
}

/// Waits for the child, and lets go of it in between so that it can be killed.
fn wait(run: &Mutex<Run>) -> io::Result<ExitStatus> {
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(child) = &mut lock(run).child {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_secs(1));
    }
}
