//! Runs a program that was checked, from memory. So a dry run leaves nothing on the disk, and
//! nobody can change the program between the check and the run.

use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitStatus, Stdio};

/// Runs it with these arguments, at this process's terminal, and waits for its end.
///
/// # Errors
///
/// It did not run then.
pub fn run_from_memory(program: &[u8], args: &[String]) -> io::Result<ExitStatus> {
    in_memory(program, args, Command::status)
}

/// Runs it with these arguments for a person who is not at this process's terminal. What it says
/// goes to `says`. Where it asks, it has the answer of `asks`, or no more input if that is `None`.
///
/// # Errors
///
/// It did not run then, or what it said could not be read.
pub fn run_apart(
    program: &[u8],
    args: &[String],
    says: &mut dyn FnMut(&str),
    asks: &mut dyn FnMut() -> Option<String>,
) -> io::Result<ExitStatus> {
    in_memory(program, args, |command| relay(command, says, asks))
}

/// What a program that is run apart writes where it waits for an answer. No text has it.
pub(crate) const ASKS: u8 = 5;

/// Runs a command between two pipes. Both of its outputs are one, so that they keep their order.
fn relay(
    command: &mut Command,
    says: &mut dyn FnMut(&str),
    asks: &mut dyn FnMut() -> Option<String>,
) -> io::Result<ExitStatus> {
    let (mut said, output) = UnixStream::pair()?;
    let errors = output.try_clone()?;
    command
        .stdin(Stdio::piped())
        .stdout(OwnedFd::from(output))
        .stderr(OwnedFd::from(errors));
    let mut child = command.spawn()?;
    // The command holds the other end too, and it has to go for the end to be seen.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut answers = child.stdin.take();
    let (mut text, mut bytes) = (Vec::new(), [0; 4096]);
    let read = loop {
        let count = match said.read(&mut bytes) {
            Ok(0) => break Ok(()),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => break Err(error),
        };
        for byte in &bytes[..count] {
            if *byte != ASKS {
                text.push(*byte);
            }
            // A letter can come in two parts, and a line does not.
            if matches!(*byte, ASKS | b'\n') {
                says(&String::from_utf8_lossy(&text));
                text.clear();
            }
            if *byte == ASKS {
                let given = asks().zip(answers.as_mut());
                let is_given = given.is_some_and(|(answer, to)| {
                    to.write_all(format!("{answer}\n").as_bytes()).is_ok()
                });
                if !is_given {
                    answers = None;
                }
            }
        }
    };
    says(&String::from_utf8_lossy(&text));
    drop(answers);
    // Whatever was read, it is not left at work alone.
    let status = child.wait()?;
    read.map(|()| status)
}

#[cfg(target_os = "linux")]
fn in_memory(
    program: &[u8],
    args: &[String],
    run: impl FnOnce(&mut Command) -> io::Result<ExitStatus>,
) -> io::Result<ExitStatus> {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    use nix::fcntl::{FcntlArg, SealFlag, fcntl};
    use nix::sys::memfd::memfd_create;

    let file = to_be_run(|flags| memfd_create(c"hostmux", flags))?;
    let mut file = File::from(file);
    file.write_all(program)?;
    // Nobody can write it from here on, this process included.
    let seals = SealFlag::F_SEAL_WRITE
        | SealFlag::F_SEAL_GROW
        | SealFlag::F_SEAL_SHRINK
        | SealFlag::F_SEAL_SEAL;
    fcntl(&file, FcntlArg::F_ADD_SEALS(seals))?;
    // The child has the same number for it, until it has become that program.
    let mut command = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
    run(command.arg0("hostmux").args(args))
}

/// Asks for a file in memory that may be run. A system can be set to give none otherwise
/// (`vm.memfd_noexec` 1). With 2 it gives none at all, which is its owner's decision.
#[cfg(target_os = "linux")]
fn to_be_run<T>(
    create: impl Fn(nix::sys::memfd::MFdFlags) -> nix::Result<T>,
) -> Result<T, nix::errno::Errno> {
    use nix::errno::Errno;
    use nix::sys::memfd::MFdFlags;

    let flags = MFdFlags::MFD_CLOEXEC | MFdFlags::MFD_ALLOW_SEALING;
    // `MFD_EXEC`, which nix has no name for.
    match create(flags | MFdFlags::from_bits_retain(0x10)) {
        // A kernel before 6.3 does not know it, and needs no asking.
        Err(Errno::EINVAL) => create(flags),
        created => created,
    }
}

/// hostmux changes nothing of another kind of machine.
#[cfg(not(target_os = "linux"))]
fn in_memory(
    _: &[u8],
    _: &[String],
    _: impl FnOnce(&mut Command) -> io::Result<ExitStatus>,
) -> io::Result<ExitStatus> {
    Err(io::Error::other("this is no Linux machine"))
}

#[cfg(test)]
mod relay_tests {
    use std::process::Command;

    use super::relay;

    /// Plays a program, and gives its status and what was said, with each question as `?`.
    fn play(script: &str, answers: &[&str]) -> (Option<i32>, String) {
        let said = std::cell::RefCell::new(String::new());
        let mut answers = answers.iter();
        let status = relay(
            Command::new("/bin/sh").args(["-c", script]),
            &mut |text| said.borrow_mut().push_str(text),
            &mut || {
                said.borrow_mut().push('?');
                answers.next().map(|it| (*it).to_owned())
            },
        );
        (status.expect("it runs").code(), said.into_inner())
    }

    #[test]
    fn a_program_that_is_run_apart_is_heard_and_answered() {
        let script = "echo out; echo err >&2; printf 'Go on: \\005'; read a; echo \"it was $a\"; \
                      printf 'More: \\005'; read b || echo nobody; exit 4";
        assert_eq!(
            play(script, &["yes"]),
            (
                Some(4),
                "out\nerr\nGo on: ?it was yes\nMore: ?nobody\n".to_owned()
            )
        );
    }

    #[test]
    fn a_program_that_ends_by_itself_leaves_nothing_waiting() {
        assert_eq!(play("printf 'half a'", &[]), (Some(0), "half a".to_owned()));
        assert_eq!(play("kill -9 $$", &[]).0, None);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use nix::errno::Errno;

    use super::{run_apart, run_from_memory, to_be_run};

    #[test]
    fn a_file_in_memory_is_asked_for_as_one_that_may_be_run() {
        const EXEC: u32 = 0x10;
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |answer: fn(bool) -> nix::Result<()>| {
            asked.borrow_mut().clear();
            let done = to_be_run(|flags| {
                let may_run = flags.bits() & EXEC != 0;
                asked.borrow_mut().push(may_run);
                answer(may_run)
            });
            (done, asked.borrow().clone())
        };
        assert_eq!(ask(|_| Ok(())), (Ok(()), vec![true]));
        // An older kernel does not know the word for it.
        let older = |may_run| if may_run { Err(Errno::EINVAL) } else { Ok(()) };
        assert_eq!(ask(older), (Ok(()), vec![true, false]));
        // One that is set to give none is not asked for one that may not be run.
        let refuses = |_| Err(Errno::EACCES);
        assert_eq!(ask(refuses), (Err(Errno::EACCES), vec![true]));
    }

    #[test]
    fn a_program_runs_from_memory_and_its_status_is_told() {
        let shell = std::fs::read("/bin/sh").expect("a shell");
        // It has its arguments, can read itself, which is how it puts itself in its place, and
        // nobody can write to it.
        let script = "test \"$1\" = two && cmp -s /proc/$$/exe /bin/sh && \
                      ! (: >>/proc/$$/exe) 2>/dev/null && exit 7";
        let args = ["-c", script, "one", "two"].map(str::to_owned);
        let status = run_from_memory(&shell, &args).expect("it runs");
        assert_eq!(status.code(), Some(7));
        assert!(run_from_memory(b"no program", &[]).is_err());
    }

    /// The same for a person who is somewhere else. The program can still read itself.
    #[test]
    fn a_program_that_runs_apart_runs_from_memory_too() {
        let shell = std::fs::read("/bin/sh").expect("a shell");
        let script = "cmp -s /proc/$$/exe /bin/sh && printf 'Yes? \\005'; read a; echo \"$a\"";
        let args = ["-c", script].map(str::to_owned);
        let mut said = String::new();
        let mut says = |text: &str| said.push_str(text);
        let status = run_apart(&shell, &args, &mut says, &mut || Some("yes".to_owned()));
        assert!(status.expect("it runs").success());
        assert_eq!(said, "Yes? yes\n");
    }
}
