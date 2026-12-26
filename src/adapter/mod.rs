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
use std::time::Duration;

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
    /// Every GPU that the marketplace itself confirms it cannot rent because of
    /// a block this adapter made, now or in an earlier run. Never what was
    /// merely asked for.
    ///
    /// If the marketplace can only block more than was asked, the extra GPUs
    /// are here too: the adapter does not know what the coordinator wants, and
    /// must not guess. The coordinator asks for them back a few times and then
    /// about once a minute.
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

/// How long one call to an adapter may take, all its requests and repeats
/// included. The coordinator makes the calls one after another, and nobody is
/// granted or released anything meanwhile.
pub const CALL_LIMIT: Duration = Duration::from_secs(10);

/// One watched marketplace.
///
/// An adapter keeps what follows, or a GPU can be booked twice.
/// `tests/support/contract.rs` tests it, and every adapter passes that test
/// against the double of its marketplace.
///
/// - **Fresh.** [`Adapter::observe`] tells how things are after the last
///   [`Adapter::block`] or [`Adapter::unblock`] returned, or fails. A
///   marketplace that serves a list of rentals from a cache can leave out a
///   renter who came just before the block: the adapter then waits the cache
///   out, reads something that is not cached, or fails.
/// - **Blocks before rentals.** `observe` reads the blocks first and the
///   rentals after them. No renter gets in behind a block that is there, so
///   whoever got in before it is then in the list. The other way round, a
///   renter could come after the rentals were read and before the block took
///   effect, and be missed.
/// - **No memory.** An adapter knows its own blocks from what the marketplace
///   says, by a name or a mark on them, and never from what it remembers. The
///   coordinator can stop at any moment, and its next run has to find them.
/// - **Any order.** The first call after a start may be an `unblock` with
///   nothing to keep, on a marketplace with no block at all. Every call may
///   come again.
/// - **In time.** Every call returns within [`CALL_LIMIT`], whatever the
///   marketplace does. One that takes longer fails.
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

    /// Reads the marketplace's blocks on this machine and then its rentals. It
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// Fails rather than leave out a rental it could not read, or give an
    /// answer that may be older than the last block or unblock.
    fn observe(&self) -> Result<Observation, AdapterError>;

    /// Makes sure that at least `block` is blocked. It may block more than
    /// asked, and never unblocks. A running renter stays, unless `displace`
    /// names the GPU and the renter is interruptible. What it achieved is read
    /// afterwards with [`Adapter::observe`].
    ///
    /// # Errors
    ///
    /// Fails if the disk cannot be kept. Some of the block may have been made.
    fn block(&self, block: &Block) -> Result<(), AdapterError>;

    /// Removes this adapter's blocks that `keep` does not need, without
    /// uncovering a GPU of `keep` on the way. It makes no block: `keep` may name
    /// GPUs that are not blocked, such as one with a renter of the
    /// marketplace's own.
    ///
    /// Nothing may take effect after it returns. The GPU can be blocked again
    /// and given to someone at once, and a late unblock would open it under
    /// them. If the marketplace works later than it answers, the adapter waits
    /// until it reports the change, or fails.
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
