//! A key that the host gave to setup.

use std::fmt;

/// Keeps this process's memory out of a core dump from here on. A machine can be
/// set to give every dump to a program of someone else's, whatever the limits are.
///
/// # Errors
///
/// Fails if the system refuses, which Linux never does.
pub fn keep_out_of_dumps() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    nix::sys::prctl::set_dumpable(false)?;
    Ok(())
}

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

    /// The key itself, for the marketplace that it belongs to.
    #[cfg(feature = "vast")]
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// What goes into the key's file.
    pub(crate) fn line(&self) -> Vec<u8> {
        format!("{}\n", self.0).into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::Secret;

    #[test]
    fn a_secret_is_not_in_what_is_printed_for_a_developer() {
        let secret = Secret::new("planted-key-0123").expect("a key");
        assert!(!format!("{secret:?} {secret:#?}").contains("planted"));
        let error = Secret::new("planted key").expect_err("two words");
        assert!(!error.contains("planted"));
    }
}
