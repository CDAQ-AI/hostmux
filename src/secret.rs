//! A key that the host gave to setup.

use std::fmt;

/// More than any key is long.
pub const LONGEST: usize = 4096;

/// A secret. It can be written to the file that is made for it, and is printed
/// and serialized nowhere.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Secret {
    /// Takes a key as it was typed or read.
    ///
    /// # Errors
    ///
    /// Says what is wrong, without the text.
    pub fn new(text: &str) -> Result<Self, &'static str> {
        let key = text.trim();
        if key.len() < 8 || key.len() > LONGEST || !key.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err("it does not hold one key on one line");
        }
        Ok(Self(key.to_owned()))
    }

    /// What goes into the key's file.
    pub(crate) fn line(&self) -> Vec<u8> {
        format!("{}\n", self.0).into_bytes()
    }
}
