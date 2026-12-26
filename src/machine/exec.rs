//! Running a command of the machine, with a limit on its time and output.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::MachineError;

/// The most output that is read from a command.
const LONGEST_OUTPUT: u64 = 8 * 1024 * 1024;

/// Runs a command that only reads.
pub trait Exec: Send + Sync {
    /// Runs `program` and returns what it wrote to its output.
    ///
    /// # Errors
    ///
    /// Fails if the command cannot start, does not succeed or does not end in
    /// time.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError>;
}

/// Runs commands on this machine.
#[derive(Clone, Copy, Debug)]
pub struct SystemExec {
    /// How long a command may take.
    pub limit: Duration,
}

impl Default for SystemExec {
    fn default() -> Self {
        Self {
            limit: Duration::from_secs(15),
        }
    }
}

impl Exec for SystemExec {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        let failed = |why: String| MachineError(format!("{program} {why}"));
        let mut child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| failed(format!("cannot be run: {error}")))?;

        let output = child.stdout.take().expect("the output is piped");
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let mut text = Vec::new();
            let read = output.take(LONGEST_OUTPUT + 1).read_to_end(&mut text);
            // Nobody is listening once the limit has passed.
            let _ = send.send(read.map(|_| text));
        });
        let read = receive.recv_timeout(self.limit);
        if read.is_err() {
            // It may have ended by itself in the meantime.
            let _ = child.kill();
        }
        let read = match read {
            Ok(Ok(text)) if text.len() as u64 > LONGEST_OUTPUT => {
                let _ = child.kill();
                Err(failed("wrote too much".to_owned()))
            }
            Ok(Ok(text)) => Ok(text),
            Ok(Err(error)) => Err(failed(format!("cannot be read: {error}"))),
            Err(_) => Err(failed(format!(
                "did not finish in {} seconds",
                self.limit.as_secs()
            ))),
        };
        // A command that closed its output is about to end.
        let status = child
            .wait()
            .map_err(|error| failed(format!("was lost: {error}")))?;
        let text = read?;
        if !status.success() {
            return Err(failed(format!("failed ({status})")));
        }
        String::from_utf8(text).map_err(|_| failed("did not write UTF-8".to_owned()))
    }
}
