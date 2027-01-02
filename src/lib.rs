//! hostmux shares one GPU host across several rental marketplaces, with one
//! renter per GPU.
//!
//! The coordinator keeps one holder per GPU, and the local interface lets a
//! marketplace's own agent ask it for GPUs. Setup prepares a machine for it, by a
//! plan that the host reads first. The commands a host runs are being built in the
//! open; the tool says which of them this build has.

pub mod adapter;
pub mod cli;
pub mod clock;
pub mod commands;
pub mod coordinator;
pub mod digest;
pub mod engine;
mod file;
mod http;
pub mod local;
pub mod machine;
pub mod names;
pub mod recipe;
pub mod release;
pub mod secret;
pub mod service;
pub mod setup;
mod text;
pub mod threads;
pub mod ui;
#[cfg(feature = "usage")]
pub mod usage;
#[cfg(any(
    feature = "vast",
    feature = "clore",
    feature = "lium",
    feature = "upgrade"
))]
mod web;
pub mod yaml;

pub use cli::{Exit, Session, run};

/// The version of this build, from the package manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the source and the progress of the project live.
pub const REPOSITORY: &str = "https://github.com/CDAQ-AI/hostmux";

/// The credit to the tool's original developer, printed wherever the tool
/// introduces itself.
pub const CREDIT: &str = "Built by CDAQ. https://www.cdaq.ai";

/// The credit on setup's first screen, in the words of `NOTICE`.
pub const FIRST_SCREEN_CREDIT: &str = "hostmux was first developed by CDAQ (https://www.cdaq.ai).";

#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod temp;
