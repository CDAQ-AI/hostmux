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
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

impl Hold {
    /// Whether a renter of this marketplace has its GPUs.
    pub(super) fn is_renter_of(&self, marketplace: &Marketplace) -> bool {
        self.kind == Kind::Renter
            && self.phase == Phase::Granted
            && self.marketplace == *marketplace
    }

    /// Whether somebody has its GPUs, and they are not only kept.
    pub(super) fn has_someone(&self) -> bool {
        self.kind != Kind::Standing && self.phase == Phase::Granted
    }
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
    /// The marketplace says that somebody rents there and not on which GPU. This is one that it
    /// could be. Nobody is given it, and no double booking is told because of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unplaced: bool,
    /// The last look did not find it. It is kept, so that a restart does not
    /// take a renter who made way for one who is there.
    #[serde(default)]
    pub missed: bool,
    /// When a look first did not find it, by the clock of this process.
    #[serde(skip)]
    pub missed_at: Duration,
    /// When a look first did not say any more that they are on this GPU, and only that they could
    /// be. Like one who is missed, they count as there until a second look says so too.
    #[serde(skip)]
    pub doubted_at: Option<Duration>,
}

impl Rental {
    /// Whether the last look showed a renter on this very GPU.
    pub(super) fn is_shown(&self) -> bool {
        !self.missed && !self.unplaced && self.doubted_at.is_none()
    }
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

/// What showed that sharing works.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// A hold that was granted, released and ended well. Nobody looked at what the
    /// marketplaces offered meanwhile.
    Hold,
    /// A rehearsal, which looked.
    Rehearsal,
}

/// [`Proof`] and when it was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sharing {
    /// The state.
    pub state: Proof,
    /// Since when, once there is something to date.
    pub since: Option<Timestamp>,
    /// What showed it, if it is proven. An older file does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_by: Option<Evidence>,
}

impl Sharing {
    /// Whether a rehearsal has passed, and none failed since.
    #[must_use]
    pub fn is_rehearsed(&self) -> bool {
        self.state == Proof::Proven && self.shown_by == Some(Evidence::Rehearsal)
    }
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
                shown_by: None,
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
    /// The file is gone. Setup writes the first one, so there was one.
    Lost(PathBuf),
}

/// What gives a coordinator a file again whose own is gone or damaged.
pub const WAY_BACK: &str = "`sudo hostmux repair --lost-holds` shows what is still known, and \
                            begins with a new file once you say yes";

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
                 coordinator does not start without it and nothing is unblocked. {WAY_BACK}"
            ),
            Self::Lost(_) => write!(
                f,
                "holds.json is not in the directory that `state_directory` names. It says who \
                 holds each GPU. `hostmux setup` writes the first one, so it was lost, and the \
                 coordinator does not start without it: it could give a renter's GPU to somebody \
                 else. {WAY_BACK}"
            ),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(_, error) => Some(error),
            Self::InUse(_) | Self::Unreadable(..) | Self::Lost(_) => None,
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
    /// No book is made here. Setup writes the first one, before there are settings to
    /// start with, so one that is not there was lost, whatever else went with it.
    ///
    /// # Errors
    ///
    /// Fails if another coordinator has it, or if the book is gone or cannot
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
                return Err(StorageError::Lost(file));
            }
            Err(error) => return Err(StorageError::Io(file, error)),
        };
        Ok((directory, book))
    }

    fn file(&self) -> PathBuf {
        self.path.join(FILE)
    }
}

/// What the file of a coordinator holds that has never run: that nobody has a GPU.
///
/// # Panics
///
/// Never: a book can always be written as text.
#[must_use]
pub fn first() -> Vec<u8> {
    written(&Book::default())
}

/// A book as the file holds it.
///
/// # Panics
///
/// Never: a book can always be written as text.
#[must_use]
pub fn written(book: &Book) -> Vec<u8> {
    serde_json::to_vec(book).expect("a book is text")
}

/// Whether a file is from a newer hostmux, and so not damaged.
#[must_use]
pub fn is_newer(bytes: &[u8]) -> bool {
    let value: Option<Value> = serde_json::from_slice(bytes).ok();
    let format = value.and_then(|value| value.get("format")?.as_u64());
    format.is_some_and(|format| format > u64::from(FORMAT))
}

/// Whether this can be the name of a hold. The coordinator makes them from these signs alone,
/// and `hostmux release` takes no other.
#[must_use]
pub fn is_hold_id(text: &str) -> bool {
    let mut bytes = text.bytes();
    !text.is_empty()
        && !text.starts_with('-')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// A clock before this is wrong: there was no hostmux yet. It is 2026-01-01T00:00:00Z.
const EARLIEST: Timestamp = Timestamp::from_unix(1_767_225_600);

/// The parts of a book besides its holds that a host is told of if they are lost.
const PARTS: [&str; 3] = ["sharing", "rentals", "drifted"];

/// What a damaged file still says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Salvage {
    /// Everything that could be read whole and can be true at once. A hold that nobody
    /// was told of is not in it.
    pub book: Book,
    /// Holds of which only a part could be read, for the host.
    pub partly: Vec<String>,
    /// Holds that were still being made. No agent was told of them.
    pub unfinished: Vec<String>,
    /// The other parts of which not everything could be read: `sharing`, `rentals` or
    /// `drifted`.
    pub lost: BTreeSet<&'static str>,
    /// The file could be read to its end, so no hold is missing without a word.
    pub is_whole: bool,
}

impl Default for Salvage {
    /// What is known without a file: nothing.
    fn default() -> Self {
        Self {
            book: Book::default(),
            partly: Vec::new(),
            unfinished: Vec::new(),
            lost: PARTS.into(),
            is_whole: false,
        }
    }
}

/// Reads what can be read of a damaged file. Nothing is guessed: a part counts only if it is
/// there as a whole, and reading ends at the first place that makes no sense.
#[must_use]
pub fn salvage(bytes: &[u8]) -> Salvage {
    let mut found = Salvage::default();
    let mut rest = Rest(bytes);
    if !rest.skip(b'{') {
        return found;
    }
    let (mut has_holds, mut has_drifted) = (false, false);
    while let Some(name) = rest
        .next()
        .and_then(|name| name.as_str().map(str::to_owned))
    {
        if !rest.skip(b':') {
            break;
        }
        has_holds |= name == "holds";
        has_drifted |= name == "drifted";
        let mut is_read = true;
        if matches!(name.as_str(), "holds" | "rentals") && rest.skip(b'[') {
            // One by one, so that the first ones count if the last one was cut off.
            while let Some(value) = rest.next() {
                is_read &= found.take(&name, value);
                if !rest.skip(b',') {
                    break;
                }
            }
            if !rest.skip(b']') {
                break;
            }
        } else {
            match rest.next() {
                Some(value) => is_read = found.take(&name, value),
                None => break,
            }
        }
        if is_read {
            found.lost.remove(name.as_str());
        }
        if !rest.skip(b',') {
            found.is_whole = rest.skip(b'}') && has_holds && rest.0.trim_ascii().is_empty();
            break;
        }
    }
    if found.is_whole && !has_drifted {
        // A book in which every step holds does not name them.
        found.lost.remove("drifted");
    }
    found
}

impl Salvage {
    /// Has every marketplace whose count is lost begin at the seconds since 1970, and none
    /// below a hold of its own that stays. A hold's name is a count, and an agent may still end
    /// one by its old name, which must not be the name of a new one. Nobody was given as many
    /// holds as there were seconds.
    ///
    /// # Errors
    ///
    /// The clock is wrong, and a count that begins there says nothing.
    pub fn count_from(
        &mut self,
        now: Timestamp,
        names: impl IntoIterator<Item = Marketplace>,
    ) -> Result<(), String> {
        if now < EARLIEST {
            return Err(format!(
                "the clock of this machine says {now}, which cannot be right, and new holds are \
                 numbered by it. Set the clock, `timedatectl` shows it, and run this again"
            ));
        }
        // By its name, which is what must not come again.
        let numbers = self.book.holds.iter().filter_map(|hold| {
            let (name, number) = hold.id.rsplit_once('-')?;
            Some((Marketplace::try_from(name).ok()?, number.parse().ok()?))
        });
        let numbers: Vec<(Marketplace, u64)> = numbers.collect();
        let counts = &mut self.book.counts;
        for name in names {
            counts.entry(name).or_insert(now.unix());
        }
        for (name, number) in numbers {
            let count = counts.entry(name).or_insert(now.unix());
            *count = number.max(*count);
        }
        Ok(())
    }

    /// Takes what this part of the file says. `false` says that it could not be read.
    fn take(&mut self, name: &str, value: Value) -> bool {
        fn read<T: DeserializeOwned>(value: Value, into: &mut T) -> bool {
            let value = serde_json::from_value(value);
            value.map(|value| *into = value).is_ok()
        }
        let book = &mut self.book;
        match name {
            "sharing" => read(value, &mut book.sharing),
            "counts" => read(value, &mut book.counts),
            "drifted" => read(value, &mut book.drifted),
            "rentals" => match serde_json::from_value(value) {
                Ok(rental) => {
                    book.rentals.push(rental);
                    true
                }
                Err(_) => false,
            },
            "holds" => {
                match serde_json::from_value::<Hold>(value.clone()) {
                    Ok(hold) if hold.phase == Phase::Pending => {
                        self.unfinished.push(in_part(&value));
                    }
                    Ok(hold) if !is_hold_id(&hold.id) => {
                        let why = "nobody could end it by its name";
                        self.partly.push(format!("{}: {why}", in_part(&value)));
                    }
                    Ok(hold) => {
                        book.holds.push(hold);
                        if let Err(why) = book.check() {
                            book.holds.pop();
                            self.partly.push(format!("{}: {why}", in_part(&value)));
                        }
                    }
                    Err(_) => self.partly.push(in_part(&value)),
                }
                true
            }
            _ => true,
        }
    }
}

/// Who has what, by a hold that cannot be read whole.
fn in_part(hold: &Value) -> String {
    let text = |value: &Value| value.as_str().map(printable);
    let gpus = hold["gpus"].as_array().into_iter().flatten();
    let gpus: Vec<String> = gpus.filter_map(text).collect();
    let line = format!(
        "{} on {}",
        text(&hold["marketplace"]).unwrap_or_else(|| "an unknown marketplace".to_owned()),
        match gpus.is_empty() {
            true => "GPUs that it does not name".to_owned(),
            false => gpus.join(" and "),
        }
    );
    line.chars().take(LONGEST).collect()
}

/// What is left to read of a damaged file.
struct Rest<'a>(&'a [u8]);

impl Rest<'_> {
    /// Goes on after this sign, if it comes next.
    fn skip(&mut self, sign: u8) -> bool {
        let rest = self.0.trim_ascii_start();
        let is_next = rest.first() == Some(&sign);
        if is_next {
            self.0 = &rest[1..];
        }
        is_next
    }

    /// The next value, if it is there as a whole.
    fn next(&mut self) -> Option<Value> {
        let mut values = serde_json::Deserializer::from_slice(self.0).into_iter();
        let value = values.next()?.ok()?;
        self.0 = &self.0[values.byte_offset()..];
        Some(value)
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
        replace(&self.file(), &written(book), self.flush)
    }
}
