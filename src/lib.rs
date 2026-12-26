//! hostmux shares one GPU host across several rental marketplaces, with one
//! renter per GPU.
//!
//! This build is the project's starting point. It knows the full list of
//! commands and says which of them it can run; the commands themselves are
//! being built in the open.

pub mod cli;
pub mod commands;

pub use cli::{Exit, run};

/// The version of this build, from the package manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the source and the progress of the project live.
pub const REPOSITORY: &str = "https://github.com/CDAQ-AI/hostmux";

/// The credit to the tool's original developer, printed wherever the tool
/// introduces itself.
pub const CREDIT: &str = "Built by CDAQ. https://www.cdaq.ai";
