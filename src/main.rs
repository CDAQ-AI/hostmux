//! Startup, arguments and the exit status. Everything else lives in the library.

use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // Not locked: the service's threads write to the error stream too, and
    // would wait for ever on a lock that is held here.
    hostmux::run(&args, &mut io::stdout(), &mut io::stderr()).into()
}
