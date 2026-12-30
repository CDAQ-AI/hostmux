//! Runs a program that was checked, from memory. So a dry run leaves nothing on the disk, and
//! nobody can change the program between the check and the run.

use std::io;
use std::process::ExitStatus;

/// Runs it with these arguments, at this process's terminal, and waits for its end.
///
/// # Errors
///
/// It did not run then.
#[cfg(target_os = "linux")]
pub fn run_from_memory(program: &[u8], args: &[String]) -> io::Result<ExitStatus> {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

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
    Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .arg0("hostmux")
        .args(args)
        .status()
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

/// The same on a machine that hostmux changes nothing of.
///
/// # Errors
///
/// Always.
#[cfg(not(target_os = "linux"))]
pub fn run_from_memory(_: &[u8], _: &[String]) -> io::Result<ExitStatus> {
    Err(io::Error::other("this is no Linux machine"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use nix::errno::Errno;

    use super::{run_from_memory, to_be_run};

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
}
