//! Marketplaces that know nothing about hostmux and are watched from outside.
//!
//! The coordinator tells an adapter which GPUs must be blocked, always as the
//! whole set and never as a change to it. The same call can therefore be made
//! again after a failure or a restart, and one hold's end cannot unblock a GPU
//! that another hold still needs.

pub mod fake;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::names::{Class, GpuId, Marketplace};

/// Every address on a network that an adapter may reach, with the marketplace
/// it belongs to. A test sweeps the coordinator and the adapters and fails on
/// any other. This build has no adapter, so it reaches nothing.
pub const DESTINATIONS: &[(&str, &str)] = &[];

/// How much of a machine a marketplace can be blocked on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Single GPUs.
    Gpu,
    /// The whole machine or nothing. It is blocked while any GPU is held by
    /// another marketplace.
    Machine,
}

/// What a marketplace reports about this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observation {
    /// The GPUs a renter there has now, with the kind of renter. The host's
    /// own instances and renters that are paused are left out.
    pub rentals: BTreeMap<GpuId, Class>,
    /// The GPUs that the marketplace itself confirms it cannot rent, because
    /// of a block this adapter made. Never what was merely asked for.
    pub blocked: BTreeSet<GpuId>,
}

/// Everything that must be blocked on one marketplace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    /// The GPUs that must not be rentable.
    pub gpus: BTreeSet<GpuId>,
    /// The disk to keep from the marketplace's renters.
    pub disk_gb: u64,
    /// The GPUs whose interruptible renter may be displaced, by the
    /// marketplace's own rule. Every other renter must be left running.
    pub displace: BTreeSet<GpuId>,
}

/// Why a marketplace did not do or answer what was asked. The text is for the
/// host's log: it never holds a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    /// It could not be reached.
    Unreachable(String),
    /// The key was refused or lacks a permission.
    Denied(String),
    /// It answered with something else.
    Failed(String),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "it cannot be reached: {why}"),
            Self::Denied(why) => write!(f, "it refused the key: {why}"),
            Self::Failed(why) => write!(f, "it failed: {why}"),
        }
    }
}

impl std::error::Error for AdapterError {}

/// One watched marketplace.
///
/// Every call must return within a bounded time: the coordinator makes them
/// one after another.
pub trait Adapter: Send + Sync {
    /// The marketplace.
    fn marketplace(&self) -> &Marketplace;

    /// What a block there covers.
    fn scope(&self) -> Scope;

    /// Whether the marketplace can be reached with a key that may do all that
    /// this adapter needs, blocking included. It changes nothing.
    ///
    /// # Errors
    ///
    /// Says what is wrong. No hold is granted while it does.
    fn health(&self) -> Result<(), AdapterError>;

    /// Reads the marketplace's rentals and blocks on this machine. It changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// Fails rather than leave out a rental it could not read.
    fn observe(&self) -> Result<Observation, AdapterError>;

    /// Makes sure that at least `block` is blocked. Repeating it is harmless.
    /// It may block more than asked, and never unblocks. What it achieved is
    /// read afterwards with [`Adapter::observe`].
    ///
    /// # Errors
    ///
    /// Fails if the disk cannot be kept. Some of the block may have been made.
    fn block(&self, block: &Block) -> Result<(), AdapterError>;

    /// Removes this adapter's blocks that `keep` does not need, without
    /// uncovering a GPU of `keep` on the way. Repeating it is harmless.
    ///
    /// # Errors
    ///
    /// Some blocks may remain. The coordinator asks again.
    fn unblock(&self, keep: &Block) -> Result<(), AdapterError>;
}

/// The adapter for a marketplace, if this build has one.
#[must_use]
pub fn find(_marketplace: &Marketplace) -> Option<Box<dyn Adapter>> {
    None
}
