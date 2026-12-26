//! The names that cross every part of the tool: marketplaces, GPUs and the
//! kind of renter. Each is checked once, when it is made.

#[cfg(test)]
mod tests;

use std::fmt;

use serde::{Deserialize, Serialize};

/// The holder that a rehearsal's hold is recorded under. No marketplace may
/// take this name.
pub const REHEARSAL_HOLDER: &str = "hostmux";

/// Why a name was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidName {
    what: &'static str,
    rule: &'static str,
}

impl fmt::Display for InvalidName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} must be {}", self.what, self.rule)
    }
}

impl std::error::Error for InvalidName {}

fn within(text: &str, longest: usize, allowed: fn(char) -> bool) -> bool {
    !text.is_empty() && text.len() <= longest && text.chars().all(allowed)
}

macro_rules! name {
    ($(#[$doc:meta])* $type:ident, $what:literal, $rule:literal, $check:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $type(String);

        impl $type {
            /// The name as text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $type {
            type Error = InvalidName;

            fn try_from(text: String) -> Result<Self, InvalidName> {
                let check: fn(&str) -> bool = $check;
                if check(&text) {
                    Ok(Self(text))
                } else {
                    Err(InvalidName { what: $what, rule: $rule })
                }
            }
        }

        impl TryFrom<&str> for $type {
            type Error = InvalidName;

            fn try_from(text: &str) -> Result<Self, InvalidName> {
                Self::try_from(text.to_owned())
            }
        }

        impl From<$type> for String {
            fn from(name: $type) -> Self {
                name.0
            }
        }

        impl fmt::Display for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name!(
    /// A marketplace, by the short name the tool uses for it.
    Marketplace,
    "a marketplace's name",
    "1 to 32 lowercase letters, digits or hyphens",
    |text| within(text, 32, |c| c.is_ascii_lowercase()
        || c.is_ascii_digit()
        || c == '-')
);

name!(
    /// A GPU, by the identifier its driver gives it. Unlike its index, it
    /// stays the same when the machine restarts or another GPU fails.
    GpuId,
    "a GPU",
    "the driver's identifier, such as GPU-1f0c9d3e-0000-0000-0000-000000000000",
    |text| text.starts_with("GPU-")
        && text.len() > 4
        && within(text, 64, |c| c.is_ascii_alphanumeric() || c == '-')
);

name!(
    /// The reference a caller gives its hold, unique among that caller's.
    Reference,
    "a reference",
    "1 to 128 letters, digits or any of . _ : -",
    |text| within(text, 128, |c| c.is_ascii_alphanumeric()
        || matches!(c, '.' | '_' | ':' | '-'))
);

/// The kind of renter on a GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Pays for the GPU until they give it back.
    OnDemand,
    /// Pays less, and can lose the GPU to an on-demand renter.
    Interruptible,
}
