//! Startup, arguments and the exit status. Everything else lives in the library.

use std::io;
use std::process::ExitCode;

use hostmux::Session;
use hostmux::engine::host::{Act, Look};
use hostmux::engine::rooted;
use hostmux::setup::Hosts;
use hostmux::setup::person::Terminal;

/// The machine this process runs on. No test can name it: it is in this program
/// and not in the library.
struct ThisMachine;

impl Hosts for ThisMachine {
    fn look(&self) -> Box<dyn Look> {
        Box::new(rooted::this_machine())
    }

    #[cfg(debug_assertions)]
    fn act(&self) -> Option<Box<dyn Act>> {
        None
    }

    #[cfg(not(debug_assertions))]
    fn act(&self) -> Option<Box<dyn Act>> {
        Some(Box::new(rooted::this_machine_to_change()))
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // Not locked: the service's threads write to the error stream too, and
    // would wait for ever on a lock that is held here.
    let mut session = Session {
        out: &mut io::stdout(),
        err: &mut io::stderr(),
        person: &mut Terminal::default(),
        hosts: &ThisMachine,
        clock: None,
    };
    hostmux::run(&args, &mut session).into()
}
