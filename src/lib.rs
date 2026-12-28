//! hostmux shares one GPU host across several rental marketplaces, with one
//! renter per GPU.
//!
//! The coordinator keeps one holder per GPU, and the local interface lets a
//! marketplace's own agent ask it for GPUs. The commands a host runs are being
//! built in the open; the tool says which of them this build has.

pub mod adapter;
pub mod cli;
pub mod clock;
pub mod commands;
pub mod coordinator;
mod file;
pub mod local;
pub mod machine;
pub mod names;
pub mod service;

pub use cli::{Exit, run};

/// The version of this build, from the package manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the source and the progress of the project live.
pub const REPOSITORY: &str = "https://github.com/CDAQ-AI/hostmux";

/// The credit to the tool's original developer, printed wherever the tool
/// introduces itself.
pub const CREDIT: &str = "Built by CDAQ. https://www.cdaq.ai";

#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod temp;
