//! The coordinator's key for Vast.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// More than any key is long.
const LONGEST: u64 = 4096;

/// A secret. It goes into the header of a request to Vast and nowhere else.
#[derive(Clone)]
pub struct Key {
    text: String,
    /// The other keys of this process, which may not be repeated either.
    others: Others,
}

/// The keys of one run of setup, shared by all that it asks Vast with.
pub type Others = Arc<Mutex<Vec<String>>>;

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    /// Takes a key as it was typed or read.
    ///
    /// # Errors
    ///
    /// Says what is wrong, without the text.
    pub fn new(text: &str) -> Result<Self, String> {
        let key = text.trim();
        // It becomes a header, so nothing in it may end one.
        if key.len() < 8 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("it does not hold one key on one line".to_owned());
        }
        Ok(Self {
            text: key.to_owned(),
            others: Others::default(),
        })
    }

    /// The same key, whose [`Key::clean`] takes these out too, and any that join
    /// them later.
    #[must_use]
    pub fn beside(self, others: Others) -> Self {
        Self { others, ..self }
    }

    /// Reads the key from a file that only its owner can read, who is this
    /// process's user or root.
    ///
    /// # Errors
    ///
    /// Says what is wrong with the file, without what it holds and without its name:
    /// the setting may hold the key itself.
    pub fn read(path: &Path) -> Result<Self, String> {
        let failed = |why: String| format!("the file that `key_file` names: {why}");
        if !path.is_absolute() {
            return Err(failed("this has to be an absolute path".to_owned()));
        }
        let user = nix::unistd::geteuid().as_raw();
        let file = File::open(path).map_err(|error| {
            failed(format!(
                "{error}. It must belong to the coordinator's user, here number {user}"
            ))
        })?;
        // The file that was opened is the one that is judged.
        let about = file.metadata().map_err(|error| failed(error.to_string()))?;
        if !about.is_file() || about.mode() & 0o077 != 0 || ![0, user].contains(&about.uid()) {
            return Err(failed(format!(
                "it must be a file that only its owner can read (chmod 600). It must belong \
                     to the coordinator's user, here number {user}: a file of root's that only \
                     root can read is no use to it"
            )));
        }
        let mut text = String::new();
        file.take(LONGEST)
            .read_to_string(&mut text)
            .map_err(|_| failed("it is not text".to_owned()))?;
        Self::new(&text).map_err(failed)
    }

    /// The header that carries it.
    pub(super) fn header(&self) -> String {
        format!("Bearer {}", self.text)
    }

    /// Makes a text from outside fit for a log: without this key and the others of
    /// the run, on one line and short.
    pub(super) fn clean(&self, text: &str) -> String {
        let others = self.others.lock().unwrap_or_else(PoisonError::into_inner);
        let mut keys: Vec<&str> = others.iter().map(String::as_str).collect();
        keys.push(&self.text);
        // One can be the start of another, whose rest would then stay.
        keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
        let mut text = text.to_owned();
        for key in keys {
            text = text.replace(key, "<key>");
        }
        // Some characters turn the text after them round, or cannot be seen.
        let is_unseen = |c| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
        let printable = text.chars().map(|c| match c.is_control() || is_unseen(c) {
            true => ' ',
            false => c,
        });
        printable.take(200).collect()
    }
}
