//! The person at the terminal.

use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::panic;
use std::sync::{Mutex, Once, PoisonError};

use nix::sys::termios::{self, LocalFlags, SetArg, SpecialCharacterIndices, Termios};

use crate::release::ASKS;
use crate::secret::LONGEST;

/// Someone who can be asked.
pub trait Person {
    /// Whether anybody is there.
    fn is_there(&self) -> bool;

    /// Whether they are somewhere else than at this process's own terminal, as on the web page.
    /// Then another program cannot ask them by itself.
    fn is_elsewhere(&self) -> bool {
        false
    }

    /// From here on another hostmux stands between this program and the person, and relays what
    /// each says. See [`crate::release::run_apart`].
    fn is_relayed(&mut self) {}

    /// Reads one line. `None` if there is no more.
    ///
    /// # Errors
    ///
    /// Fails if the terminal cannot be read.
    fn ask(&mut self) -> io::Result<Option<String>>;

    /// Reads one line without showing it. `None` if the person gave up.
    ///
    /// # Errors
    ///
    /// Fails if the terminal cannot be read, or cannot be kept from showing it.
    fn ask_unseen(&mut self) -> io::Result<Option<String>>;
}

/// The terminal that this process was started from.
#[derive(Debug, Default)]
pub struct Terminal {
    open: Option<File>,
    /// Another hostmux is at the other end, and the person is at that one's page.
    is_relayed: bool,
}

impl Terminal {
    fn open(&mut self) -> io::Result<&mut File> {
        if self.open.is_none() {
            let terminal = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
            self.open = Some(terminal);
        }
        self.open
            .as_mut()
            .ok_or_else(|| io::Error::other("there is no terminal"))
    }
}

impl Person for Terminal {
    fn is_there(&self) -> bool {
        // Something piped in is not a person who read the plan.
        self.is_relayed || io::stdin().is_terminal() && io::stdout().is_terminal()
    }

    fn is_relayed(&mut self) {
        self.is_relayed = true;
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        if self.is_relayed {
            let mut out = io::stdout();
            out.write_all(&[ASKS])?;
            out.flush()?;
            return read_line(&mut io::stdin().lock());
        }
        read_line(self.open()?)
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        // An upgrade asks for no key, so none is relayed.
        if self.is_relayed {
            return Ok(None);
        }
        ask_unseen(self.open()?)
    }
}

/// The terminal that does not show what is typed now, and how it was before.
static SILENT: Mutex<Option<(File, Termios)>> = Mutex::new(None);

/// Puts the terminal back as it was, if one is silent.
pub(super) fn put_back() {
    let silent = SILENT.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some((terminal, before)) = silent {
        // What was typed and not read is dropped, so that no rest of a key
        // reaches the shell.
        let _ = termios::tcsetattr(terminal.as_fd(), SetArg::TCSAFLUSH, &before);
    }
}

/// Puts the terminal back when the question ends.
pub(super) struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        put_back();
    }
}

/// Notes how a terminal is, so that it is put back whatever ends the question.
pub(super) fn remember(terminal: &File, before: Termios) -> io::Result<Restore> {
    // In a release a panic ends the process at once, and nothing is dropped.
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let usual = panic::take_hook();
        panic::set_hook(Box::new(move |what| {
            put_back();
            usual(what);
        }));
    });
    let terminal = terminal.try_clone()?;
    *SILENT.lock().unwrap_or_else(PoisonError::into_inner) = Some((terminal, before));
    Ok(Restore)
}

/// Reads a line from a terminal that does not show it.
pub(super) fn ask_unseen(terminal: &File) -> io::Result<Option<String>> {
    let before = termios::tcgetattr(terminal.as_fd())?;
    let _restore = remember(terminal, before.clone())?;
    let mut silent = before;
    // Ctrl-C arrives as a character, so that the terminal is put back first.
    silent.local_flags &=
        !(LocalFlags::ECHO | LocalFlags::ECHONL | LocalFlags::ICANON | LocalFlags::ISIG);
    silent.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
    silent.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    termios::tcsetattr(terminal.as_fd(), SetArg::TCSAFLUSH, &silent)?;
    read_unseen(&mut &*terminal)
}

/// Reads up to Return, and minds the keys that a terminal minds otherwise.
pub(super) fn read_unseen(input: &mut dyn Read) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    while let Some(byte) = next(input)? {
        match byte {
            b'\r' | b'\n' => return text(line).map(Some),
            // Ctrl-C and Ctrl-D.
            3 | 4 => return Ok(None),
            // Backspace, and Ctrl-U for the whole line.
            8 | 127 => drop(line.pop()),
            21 => line.clear(),
            _ if line.len() > LONGEST => return Err(io::Error::other("the line is too long")),
            _ => line.push(byte),
        }
    }
    Ok(None)
}

/// Reads up to the end of a line, which has to be there.
pub(super) fn read_line(input: &mut dyn Read) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    while let Some(byte) = next(input)? {
        match byte {
            b'\n' => return text(line).map(Some),
            _ if line.len() > LONGEST => return Err(io::Error::other("the line is too long")),
            _ => line.push(byte),
        }
    }
    Ok(None)
}

fn next(input: &mut dyn Read) -> io::Result<Option<u8>> {
    let mut byte = [0];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn text(line: Vec<u8>) -> io::Result<String> {
    // The error of the conversion would hold the line.
    String::from_utf8(line).map_err(|_| io::Error::other("the line is not text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What stands between this program and the person passes on no key.
    #[test]
    fn no_key_goes_through_a_relay() {
        let mut person = Terminal::default();
        person.is_relayed();
        assert_eq!(person.ask_unseen().expect("nobody is asked"), None);
        assert!(person.open.is_none());
    }
}
