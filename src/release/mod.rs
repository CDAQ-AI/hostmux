//! A release of hostmux: its versions, the signed list of its files, and how one is fetched.
//!
//! A release has one program, the installer, `SHA256SUMS` and the signature of that list.
//! The list begins with what it is a list of and with the version. So nothing else that the
//! key signed, and no other release, can be taken for the one that is wanted. The keys that
//! it is checked with are in the program and never come from where the release does.

#[cfg(feature = "upgrade")]
mod client;
mod run;
#[cfg(test)]
mod tests;

use std::fmt;

pub(crate) use run::ASKS;
pub use run::{run_apart, run_from_memory};

/// The kind of machine that a release is made for.
pub const TARGET: &str = "x86_64-unknown-linux-musl";
/// How the signed list begins. The number changes with the list's form.
pub const FIRST_LINE: &str = "# hostmux release 1";
/// The signed list's name.
pub const LIST: &str = "SHA256SUMS";
/// The name of its signature.
pub const SIGNATURE: &str = "SHA256SUMS.sig";

/// The public keys that a build is made with.
const KEYS: &str = include_str!("../../packaging/release-keys.pem");
/// Where the releases are. GitHub sends whoever asks for a file on to one of [`STORES`].
const SITE: &str = "https://github.com/CDAQ-AI/hostmux/releases";
/// Where GitHub keeps the files of a release.
const STORES: &[&str] = &[
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// A version: three numbers, and a fourth for one that is made to be tried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3], u32);

impl Version {
    /// This build's.
    ///
    /// # Panics
    ///
    /// Never: a test reads the manifest's.
    #[must_use]
    pub fn of_this_build() -> Self {
        Self::read(crate::VERSION).expect("the manifest's version is one")
    }

    /// Reads `1.2.3` or `1.2.3-pre.4`, written in the one usual way.
    #[must_use]
    pub fn read(text: &str) -> Option<Self> {
        let number = |text: &str| {
            let is_usual = !text.is_empty()
                && text.len() <= 6
                && text.bytes().all(|byte| byte.is_ascii_digit())
                && (text == "0" || !text.starts_with('0'));
            is_usual.then(|| text.parse::<u32>().ok()).flatten()
        };
        let (numbers, trial) = match text.split_once("-pre.") {
            // The one that is tried out comes before the one that it becomes.
            Some((numbers, trial)) => (numbers, number(trial)?),
            None => (text, u32::MAX),
        };
        let numbers: Option<Vec<u32>> = numbers.split('.').map(number).collect();
        Some(Self(numbers?.try_into().ok()?, trial))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self([one, two, three], trial) = self;
        write!(f, "{one}.{two}.{three}")?;
        match *trial {
            u32::MAX => Ok(()),
            trial => write!(f, "-pre.{trial}"),
        }
    }
}

/// Where a build finds the releases, and what it checks them with.
#[derive(Clone, Debug)]
pub struct Place {
    /// The address of the releases, without a slash at its end.
    pub site: String,
    /// The hosts that it may be sent on to, each with its port if it has one.
    pub stores: Vec<String>,
    /// The public keys, in PEM.
    pub keys: String,
    /// The version of the program that looks.
    pub version: Version,
}

impl Place {
    /// This build's.
    ///
    /// # Errors
    ///
    /// Says why this build can use no release.
    pub fn of_this_build() -> Result<Self, String> {
        if !cfg!(feature = "upgrade") {
            return Err(
                "this build was made without `upgrade`, and cannot fetch a release".to_owned(),
            );
        }
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err("there is no release for this kind of machine".to_owned());
        }
        if !KEYS.contains("-----BEGIN PUBLIC KEY-----") {
            return Err(
                "this build has no key to check a release with, so it takes none".to_owned(),
            );
        }
        Ok(Self {
            site: SITE.to_owned(),
            stores: STORES.iter().map(|it| (*it).to_owned()).collect(),
            keys: KEYS.to_owned(),
            version: Version::of_this_build(),
        })
    }

    /// Fetches the signed list of the newest release, or of this one, and checks it.
    ///
    /// # Errors
    ///
    /// Says why there is none that can be used.
    pub fn list(&self, wanted: Option<Version>, is_quick: bool) -> Result<Release, String> {
        #[cfg(feature = "upgrade")]
        return client::list(self, wanted, is_quick);
        #[cfg(not(feature = "upgrade"))]
        {
            let _ = (wanted, is_quick);
            Err("this build cannot fetch a release".to_owned())
        }
    }

    /// Fetches the program of a release, and gives it only if it is the one that was signed.
    ///
    /// # Errors
    ///
    /// Says why there is none.
    pub fn program(&self, release: &Release) -> Result<Vec<u8>, String> {
        #[cfg(feature = "upgrade")]
        return client::program(self, release);
        #[cfg(not(feature = "upgrade"))]
        {
            let _ = release;
            Err("this build cannot fetch a release".to_owned())
        }
    }
}

/// A release whose list was found to be signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Its version, as the signed list has it.
    pub version: Version,
    /// The SHA-256 of its program.
    pub digest: String,
}

/// How many keys a text has that releases can be checked with. `None` if one of its blocks is not
/// such a key: then none of them is used.
#[cfg(feature = "upgrade")]
#[must_use]
pub fn count_keys(keys: &str) -> Option<usize> {
    client::points(keys).map(|points| points.len())
}

/// The name of a release's program.
#[must_use]
pub fn program_name(version: Version) -> String {
    format!("hostmux-{version}-{TARGET}")
}

/// Reads a list that was found to be signed. Everything in it has to be as a release has it.
///
/// # Errors
///
/// Says what is not.
pub fn read_list(text: &str) -> Result<Release, String> {
    // `install.sh` reads it by the same rules, and a test compares the two. `lines` would pass
    // over the line ends of another system.
    let mut lines = text.strip_suffix('\n').unwrap_or(text).split('\n');
    if lines.next() != Some(FIRST_LINE) {
        return Err("it is signed, and is no list of a release that this build knows".to_owned());
    }
    let version = lines
        .next()
        .and_then(|line| line.strip_prefix("# version "));
    let version = version.and_then(Version::read);
    let version = version.ok_or("it is signed, and names no version")?;
    let wanted = program_name(version);
    let mut digest = None;
    for line in lines {
        let (sum, name) = line.split_once("  ").unwrap_or_default();
        let is_sum = sum.len() == 64
            && sum
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let is_plain =
            |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
        if !is_sum || name.is_empty() || !name.bytes().all(is_plain) {
            return Err("it is signed, and a line of it cannot be understood".to_owned());
        }
        if name == wanted && digest.replace(sum.to_owned()).is_some() {
            return Err("it is signed, and names the program twice".to_owned());
        }
    }
    let digest = digest.ok_or_else(|| format!("it is signed, and has no {wanted}"))?;
    Ok(Release { version, digest })
}
