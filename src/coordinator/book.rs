//! What the coordinator must not forget, and the file it is kept in.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};

use crate::clock::Timestamp;
use crate::file::{flush, replace};
use crate::names::{Class, GpuId, Marketplace, Reference};
use crate::text::printable;

/// The book's name in the coordinator's directory.
pub const FILE: &str = "holds.json";
/// What a save writes first, beside it.
pub const NEW: &str = "holds.json.new";
/// The file whose lock keeps a second coordinator out.
pub const LOCK: &str = "lock";

/// The version of the file's format.
const FORMAT: u32 = 1;

/// How much is said of a damaged file, in characters.
const LONGEST: usize = 200;

/// Why a hold exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A marketplace's renter needs the GPUs.
    Renter,
    /// The host keeps the GPUs for one marketplace.
    Standing,
    /// The host is testing that blocks work.
    Rehearsal,
}

/// How far a hold has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The blocks are being made. Nobody has been told that they have the GPUs.
    Pending,
    /// The caller has the GPUs.
    Granted,
}

/// One claim on some GPUs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    /// Names the hold. It is the holder's name and a count of the holder's own
    /// holds, so that it says nothing about anyone else's.
    pub id: String,
    /// Who holds the GPUs.
    pub marketplace: Marketplace,
    /// The caller's own reference.
    pub reference: Reference,
    /// The GPUs.
    pub gpus: BTreeSet<GpuId>,
    /// The disk that is kept from the other marketplaces' renters.
    pub disk_gb: u64,
    /// The kind of renter.
    pub class: Class,
    /// Why it exists.
    pub kind: Kind,
    /// How far it has come.
    pub phase: Phase,
    /// Since when: asked for while it is pending, granted afterwards.
    pub since: Timestamp,
    /// When another marketplace's renter was first seen on one of the GPUs.
    pub conflict_since: Option<Timestamp>,
    /// A look after the grant did not find it blocked everywhere else. It is
    /// kept, so that a restart does not make a good end of it.
    #[serde(default)]
    pub lost_a_block: bool,
    /// Of a rehearsal: the marketplaces that took its block and showed it. What goes wrong
    /// on any other says nothing of a block.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub shown_by: BTreeSet<Marketplace>,
    /// On one of those the block was gone later, or a renter got in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub block_failed: bool,
    /// The GPUs whose interruptible renter this pending hold may displace. The
    /// wait ends with the process, so neither this nor its end is kept.
    #[serde(skip)]
    pub displacing: BTreeSet<GpuId>,
    /// They are being asked to make way now. Before that, every other block is
    /// confirmed.
    #[serde(skip)]
    pub displaces: bool,
    /// Until when this pending hold waits for those renters to clear.
    #[serde(skip)]
    pub waits_until: Option<Timestamp>,
    /// This pending hold was refused because its grant could not be written
    /// down. The disk may have the grant, so its blocks stay for now.
    #[serde(skip)]
    pub abandoned: bool,
}

/// A renter seen on a watched marketplace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rental {
    /// The marketplace.
    pub marketplace: Marketplace,
    /// The GPU.
    pub gpu: GpuId,
    /// The kind of renter.
    pub class: Class,
    /// When it was first seen.
    pub since: Timestamp,
    /// The last look did not find it. It is kept, so that a restart does not
    /// take a renter who made way for one who is there.
    #[serde(default)]
    pub missed: bool,
    /// When a look first did not find it, by the clock of this process.
    #[serde(skip)]
    pub missed_at: Duration,
}

/// Whether sharing has been shown to work on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// Nothing has shown it yet. Every hold still confirms its own blocks.
    NotYetProven,
    /// A rehearsal passed, or a hold was granted and released.
    Proven,
    /// A rehearsal failed. Holds are refused until one passes.
    Failed,
}

/// [`Proof`] and when it was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sharing {
    /// The state.
    pub state: Proof,
    /// Since when, once there is something to date.
    pub since: Option<Timestamp>,
}

/// A step of setup that no longer holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drift {
    /// Since when that is known.
    pub since: Timestamp,
    /// What is wrong.
    pub why: String,
}

/// Everything that is kept on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    format: u32,
    /// Whether sharing works.
    pub sharing: Sharing,
    /// How many holds each holder has asked for.
    pub counts: BTreeMap<Marketplace, u64>,
    /// The holds.
    pub holds: Vec<Hold>,
    /// The renters last seen. They are kept so that a restart while one
    /// marketplace is out of reach does not unblock its renter's GPUs on
    /// another.
    pub rentals: Vec<Rental>,
    /// The steps of setup that no longer hold, by name. They are kept so that a restart
    /// grants nothing that depends on one before it was looked at again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drifted: BTreeMap<String, Drift>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            format: FORMAT,
            sharing: Sharing {
                state: Proof::NotYetProven,
                since: None,
            },
            counts: BTreeMap::new(),
            holds: Vec::new(),
            rentals: Vec::new(),
            drifted: BTreeMap::new(),
        }
    }
}

impl Book {
    /// Whether the holds can all be true at once.
    fn check(&self) -> Result<(), &'static str> {
        let mut ids = BTreeSet::new();
        let mut taken = BTreeSet::new();
        let mut kept = BTreeSet::new();
        for hold in &self.holds {
            if !ids.insert(&hold.id) {
                return Err("two holds have one id");
            }
            if hold.gpus.is_empty() {
                return Err("a hold has no GPU");
            }
            // A pending hold may wait for the GPU of a granted one.
            if hold.phase == Phase::Pending {
                continue;
            }
            let seen = match hold.kind {
                Kind::Standing => &mut kept,
                Kind::Renter | Kind::Rehearsal => &mut taken,
            };
            if !hold.gpus.iter().all(|gpu| seen.insert(gpu)) {
                return Err("one GPU has two holds");
            }
        }
        Ok(())
    }
}

/// Where the book is kept.
pub trait Storage: Send + Sync {
    /// Replaces the kept book. When it returns, the book survives a crash.
    ///
    /// # Errors
    ///
    /// The kept book is then the old one or the new one, whole.
    fn save(&self, book: &Book) -> io::Result<()>;
}

/// The coordinator's directory cannot be used.
#[derive(Debug)]
pub enum StorageError {
    /// Another coordinator is using it.
    InUse(PathBuf),
    /// A file or directory could not be read or made.
    Io(PathBuf, io::Error),
    /// The file is damaged, or from a version this build does not know.
    Unreadable(PathBuf, String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The path is not repeated: it may be a key that was put in the wrong place.
        match self {
            Self::InUse(_) => write!(
                f,
                "another coordinator is using the directory that `state_directory` names"
            ),
            Self::Io(_, error) => write!(
                f,
                "the directory that `state_directory` names cannot be used: {error}"
            ),
            Self::Unreadable(_, why) => write!(
                f,
                "holds.json in the directory that `state_directory` names cannot be understood: \
                 {why}. It says who holds each GPU, so the \
                 coordinator does not start without it and nothing is unblocked. Once no \
                 marketplace has a renter on this machine, move the file away and start again"
            ),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(_, error) => Some(error),
            Self::InUse(_) | Self::Unreadable(..) => None,
        }
    }
}

/// A directory that one coordinator at a time keeps its book in.
#[derive(Debug)]
pub struct Directory {
    path: PathBuf,
    // Held for as long as this value lives. The system drops it with the
    // process, however the process ends.
    _lock: Flock<File>,
    /// [`flush`], except in the test that watches when it is called.
    pub(super) flush: fn(&File) -> io::Result<()>,
}

impl Directory {
    /// Opens the directory, making it if needed, and reads the book. Only this
    /// process's user can enter the directory.
    ///
    /// # Errors
    ///
    /// Fails if another coordinator has it, or if the book is there and cannot
    /// be read. A book that cannot be read is left as it is.
    pub fn open(path: &Path) -> Result<(Self, Book), StorageError> {
        let failed = |at: &Path| {
            let at = at.to_owned();
            move |error| StorageError::Io(at, error)
        };
        // Only the directory itself is closed to others. What it is in may
        // hold the socket too, which others have to reach.
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(failed(parent))?;
        }
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(failed(path))?;
        fs::set_permissions(path, Permissions::from_mode(0o700)).map_err(failed(path))?;

        let lock_path = path.join(LOCK);
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(failed(&lock_path))?;
        let lock = Flock::lock(lock, FlockArg::LockExclusiveNonblock).map_err(|(_, errno)| {
            if errno == Errno::EWOULDBLOCK {
                StorageError::InUse(path.to_owned())
            } else {
                StorageError::Io(lock_path, errno.into())
            }
        })?;

        let directory = Self {
            path: path.to_owned(),
            _lock: lock,
            flush,
        };
        let file = directory.file();
        let book = match fs::read(&file) {
            Ok(bytes) => {
                read_book(&bytes).map_err(|why| StorageError::Unreadable(file.clone(), why))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // It is there from the first moment, so that one that runs without it has
                // lost it. The next save is tried again and tells the host if it fails.
                let book = Book::default();
                let _ = directory.save(&book);
                book
            }
            Err(error) => return Err(StorageError::Io(file, error)),
        };
        Ok((directory, book))
    }

    fn file(&self) -> PathBuf {
        self.path.join(FILE)
    }
}

/// Reads a book as it was kept.
///
/// # Errors
///
/// Says why it cannot be understood.
pub fn read_book(bytes: &[u8]) -> Result<Book, String> {
    #[derive(Deserialize)]
    struct Versioned {
        format: u32,
    }
    // An error can repeat what the file holds, which is shown to root.
    let damaged = |error: serde_json::Error| -> String {
        let text = error.to_string();
        printable(&text).chars().take(LONGEST).collect()
    };
    // The version is read first, so that a newer file is called newer and not
    // damaged.
    let versioned: Versioned = serde_json::from_slice(bytes).map_err(damaged)?;
    if versioned.format != FORMAT {
        return Err(format!(
            "it has format {} and this build reads format {FORMAT}",
            versioned.format
        ));
    }
    let book: Book = serde_json::from_slice(bytes).map_err(damaged)?;
    book.check()?;
    Ok(book)
}

impl Storage for Directory {
    fn save(&self, book: &Book) -> io::Result<()> {
        replace(&self.file(), &serde_json::to_vec(book)?, self.flush)
    }
}
