//! Marketplaces that know nothing about hostmux and are watched from outside.
//!
//! The coordinator tells an adapter which GPUs must be blocked, always as the
//! whole set and never as a change to it. The same call can therefore be made
//! again after a failure or a restart, and one hold's end cannot unblock a GPU
//! that another hold still needs.

#[cfg(feature = "clore")]
pub mod clore;
pub mod fake;
#[cfg(any(feature = "vast", feature = "clore", feature = "lium"))]
mod key;
#[cfg(feature = "lium")]
pub mod lium;
#[cfg(test)]
mod tests;
#[cfg(feature = "vast")]
pub mod vast;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::names::{Class, GpuId, MachineId, MachineKind, Marketplace};

/// Every address on a network that an adapter may reach, with the marketplace
/// it belongs to. A test sweeps the coordinator and the adapters and fails on
/// any other. A build without an adapter does not reach its address.
pub const DESTINATIONS: &[(&str, &str)] = &[
    ("vast", "console.vast.ai"),
    ("clore", "api.clore.ai"),
    ("lium", "provider-api.lium.io"),
    ("lium", "lium.io"),
];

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
    /// Renters there of whom the marketplace does not say which GPUs they have. Those that are
    /// known all the same are in `rentals` too.
    pub somewhere: Option<Somewhere>,
    /// Every GPU that the marketplace itself confirms it cannot rent because of
    /// a block this adapter made, now or in an earlier run. Never what was
    /// merely asked for.
    ///
    /// If the marketplace can only block more than was asked, the extra GPUs
    /// are here too: the adapter does not know what the coordinator wants, and
    /// must not guess. The coordinator asks for them back a few times and then
    /// about once a minute.
    pub blocked: BTreeSet<GpuId>,
    /// GPUs that nobody rents there any more and that are not free yet, because
    /// a container of the marketplace still has them. Nobody is given one.
    pub busy: BTreeSet<GpuId>,
    /// The machine is not on offer there, and the marketplace has no renter's
    /// contract on it, running or stored. So it can rent nothing here, and
    /// needs no block and can make none.
    pub off_market: bool,
    /// The adapter has a block there, or may have one, of which it does not know
    /// that it harms nobody. The next [`Adapter::unblock`] settles that or says
    /// why it cannot. Until then nobody is given a GPU.
    pub unsettled: bool,
    /// Something is wrong there that does not make the rest of this less true.
    /// Nobody is given a GPU while it lasts, and the host is told why.
    pub wrong: Option<AdapterError>,
    /// What the host is to be told once. It stops nothing.
    pub notices: Vec<String>,
}

/// Renters who have some of these GPUs, and nobody says which.
///
/// The coordinator compares the count with the GPUs that others surely have, and the counts of all
/// the marketplaces that do not say which with the GPUs that are left to them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Somewhere {
    /// The GPUs that it could be.
    pub among: BTreeSet<GpuId>,
    /// How many of them have a renter, at the least.
    pub count: usize,
    /// The kind of renter.
    pub class: Class,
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
    /// The GPUs that someone has now: a hold that was granted, or a renter of
    /// another marketplace. `gpus` can name more, such as those of a request that
    /// may yet be refused. What blocks one of these is never taken away for want
    /// of a proof, and a renter whom a block paused stays paused only for one of
    /// these or of `displace`.
    pub held: BTreeSet<GpuId>,
}

/// Why a marketplace did not do or answer what was asked. The text is for the
/// host's log: it never holds a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    /// It could not be reached.
    Unreachable(String),
    /// The key was refused or lacks a permission.
    Denied(String),
    /// It has moved an address where it is asked about the key, which says nothing against the
    /// key. What is rented there can still be read.
    Moved(String),
    /// It answered with something else.
    Failed(String),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "it cannot be reached: {why}"),
            Self::Denied(why) => write!(f, "it refused the key: {why}"),
            Self::Moved(why) | Self::Failed(why) => write!(f, "it failed: {why}"),
        }
    }
}

impl std::error::Error for AdapterError {}

/// How long one call to an adapter may take, all its requests and repeats
/// included. The coordinator makes the calls one after another, and nobody is
/// granted or released anything meanwhile. It is long because a marketplace may
/// want pauses between requests and show late what a block did.
pub const CALL_LIMIT: Duration = Duration::from_secs(40);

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
/// - **No doubt counts.** A block whose effect is not known, because an answer
///   was lost or the process stopped, is not reported as blocked. The adapter
///   may remember what it found out about a block, and a block of which it
///   remembers nothing is such a one.
/// - **Any order.** The first call after a start may be an `unblock` with
///   nothing to keep, on a marketplace with no block at all. Every call may
///   come again.
/// - **No answer twice.** The coordinator counts a renter as gone once two looks leave them out. An
///   adapter that does not ask at each look gives an answer again only if an earlier one, a tick
///   before it, said the same, and never after [`Adapter::ask_anew`].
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

    /// Nothing that the marketplace said before this moment counts any more. Who asks it at each
    /// look does nothing here. It changes nothing, and waits for nothing.
    fn ask_anew(&self) {}

    /// Whether the last look went by an answer from before it. Nobody is granted a hold on one.
    fn has_kept(&self) -> bool {
        false
    }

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
    /// uncovering a GPU of `keep` on the way. A block that is at a renter's cost
    /// goes too, unless it may have a GPU of `keep.held`. It makes no block:
    /// `keep` may name GPUs that are not blocked, such as one with a renter of
    /// the marketplace's own.
    ///
    /// Nothing may take effect after it returns. The GPU can be blocked again
    /// and given to someone at once, and a late unblock would open it under
    /// them. If the marketplace works later than it answers, the adapter waits
    /// until it reports the change, or fails.
    ///
    /// # Errors
    ///
    /// Some blocks may remain, or it cannot be told whether one harms someone.
    /// The coordinator asks again, and grants nothing meanwhile.
    fn unblock(&self, keep: &Block) -> Result<(), AdapterError>;

    /// Whether an interruptible renter there can be made to leave at all. Nobody waits for one who
    /// cannot.
    fn can_displace(&self) -> bool {
        true
    }

    /// What reads the host's earnings there, if the host turned that on. It is asked on another
    /// thread, and nothing above ever waits for it.
    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<std::sync::Arc<dyn crate::usage::earnings::Earnings>> {
        None
    }
}

/// What the settings say about one watched marketplace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Options {
    /// The marketplace's own number or ID for this machine.
    pub machine: Option<MachineId>,
    /// The file that holds the coordinator's key, and nothing else.
    pub key_file: Option<PathBuf>,
    /// Whether the host's earnings there are read.
    #[cfg(feature = "usage")]
    #[serde(default)]
    pub earnings: bool,
    /// The coordinator's directory. It is not a setting of the marketplace's.
    #[serde(skip)]
    pub state_directory: Option<PathBuf>,
    /// The coordinator watches no other marketplace. This is no setting either.
    #[serde(skip)]
    pub is_alone: bool,
}

/// More than any key is long.
const LONGEST_KEY: usize = 4096;

/// A coordinator's key file as it was found. The coordinator at its start, and whoever asks
/// beforehand whether it would start, judge it here.
#[derive(Clone)]
pub struct KeyFile {
    /// It is a plain file.
    pub is_file: bool,
    /// Who may do what with it.
    pub mode: u32,
    /// Its owner.
    pub uid: u32,
    /// The user that the coordinator runs as.
    pub user: u32,
    /// What it holds.
    pub bytes: Vec<u8>,
}

impl KeyFile {
    /// What it holds, if only its owner can read it, who is the coordinator's user or root.
    ///
    /// # Errors
    ///
    /// Says what is wrong with the file, and not what it holds.
    pub fn text(&self) -> Result<String, String> {
        let user = self.user;
        if !self.is_file || self.mode & 0o077 != 0 || ![0, user].contains(&self.uid) {
            return Err(format!(
                "it must be a file that only its owner can read (chmod 600). It must belong to the \
                 coordinator's user, here number {user}: a file of root's that only root can read \
                 is no use to it"
            ));
        }
        let longest = self.bytes.len().min(LONGEST_KEY);
        let text = std::str::from_utf8(&self.bytes[..longest]);
        text.map(str::to_owned)
            .map_err(|_| "it is not text".to_owned())
    }
}

/// What the settings have as the `machine` of a marketplace, whether this build has its adapter or
/// not.
#[must_use]
pub fn machine_kind(marketplace: &str) -> MachineKind {
    match marketplace {
        "lium" => MachineKind::Node,
        _ => MachineKind::Number,
    }
}

/// The adapter for a marketplace, if this build has one.
///
/// # Errors
///
/// Says what is wrong with the options or the key's file. No marketplace is
/// asked anything.
pub fn find(
    marketplace: &Marketplace,
    options: &Options,
) -> Option<Result<Box<dyn Adapter>, String>> {
    match marketplace.as_str() {
        #[cfg(feature = "vast")]
        vast::NAME => Some(vast::Vast::from_options(options).map(|vast| Box::new(vast) as _)),
        #[cfg(feature = "clore")]
        clore::NAME => Some(clore::Clore::from_options(options).map(|it| Box::new(it) as _)),
        #[cfg(feature = "lium")]
        lium::NAME => Some(lium::Lium::from_options(options).map(|it| Box::new(it) as _)),
        _ => {
            // Only an adapter has a use for them.
            let _ = options;
            None
        }
    }
}
