//! The machine under one directory: the real one, or a test's.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{
    DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown, fchown,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg, OFlag};
use nix::sys::statvfs::statvfs;
use serde_json::Value;

use super::change::SHELL;
use super::host::{
    About, Act, BESIDE, FileAt, Found, HostError, Kind, LONGEST, Look, Package, Reload, Service,
};
use super::work::WORK;
use crate::digest::sha256;
use crate::file::flush;
use crate::local::client::{self, Silence};
use crate::machine::long::{ERRORS, Ended, Long, OUTPUT, RUNNING};
use crate::machine::{Container, Exec, Gpu, Machine, PATH, Reading, RealMachine, SystemExec};

/// The longest program that is read for its digest. A build with everything for a debugger in it
/// stays far below that.
const LONGEST_PROGRAM: u64 = 512 * 1024 * 1024;

/// Where systemd has the links of the services that start with the machine.
const STARTED: &str = "/etc/systemd/system/multi-user.target.wants";

/// How long a command that changes the machine may take. systemd itself gives a
/// service 90 seconds to stop.
const CHANGE_LIMIT: Duration = Duration::from_secs(120);

/// A machine whose files are under one directory, and whose commands are run by
/// `look` if they only read and by `act` if they change something.
#[derive(Debug)]
pub struct Rooted<E> {
    root: PathBuf,
    look: E,
    act: E,
}

/// This machine, to read and not to change. The type does not say what it is, so
/// that nobody can take more from it.
#[must_use]
pub fn this_machine() -> impl Look {
    real()
}

/// This machine, to change.
///
/// A build with debug assertions has no such function. `cargo test` makes such a
/// build, so no test can change the machine it runs on, whoever runs it.
#[cfg(not(debug_assertions))]
#[must_use]
pub fn this_machine_to_change() -> impl Act {
    real()
}

fn real() -> Rooted<SystemExec> {
    Rooted {
        root: PathBuf::from("/"),
        look: SystemExec::default().with_bare_environment(),
        act: SystemExec::new(CHANGE_LIMIT).with_bare_environment(),
    }
}

impl<E: Exec> Rooted<E> {
    /// A machine under a directory of a test's own.
    ///
    /// # Errors
    ///
    /// Fails unless it is below the directory for temporary files.
    pub fn under(directory: &Path, look: E, act: E) -> Result<Self, HostError> {
        let real =
            |path: &Path| fs::canonicalize(path).map_err(|error| HostError(error.to_string()));
        let (root, temporary) = (real(directory)?, real(&std::env::temp_dir())?);
        // The variable that names that directory can name any.
        let is_safe = temporary.parent().is_some() && root.starts_with(&temporary);
        if !is_safe || root == temporary {
            return Err(HostError("that is this machine and no test's".to_owned()));
        }
        Ok(Self { root, look, act })
    }

    fn at(&self, path: &str) -> Result<PathBuf, HostError> {
        let inside = path.strip_prefix('/').unwrap_or_default();
        let is_plain = |part: &str| !part.is_empty() && part != "." && part != "..";
        if !inside.split('/').all(is_plain) {
            // The path may be a key that was put in the wrong place.
            return Err(HostError("this is not an absolute path".to_owned()));
        }
        Ok(self.root.join(inside))
    }

    fn change(&self, program: &str, args: &[&str]) -> Result<(), HostError> {
        let done = self.act.run(program, args);
        done.map(drop)
            .map_err(|error| HostError(format!("`{program} {}`: {error}", args.join(" "))))
    }
}

/// Where a file is written before it takes its place.
fn beside(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(BESIDE);
    path.with_file_name(name)
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if !is_missing(&error) => Err(error),
        _ => Ok(()),
    }
}

/// Whether an open directory is still the one at a path. A run that ends takes the
/// record's directory away, and a lock on one that is gone keeps nobody out.
pub(super) fn is_still_at(open: &File, path: &Path) -> io::Result<bool> {
    let open = open.metadata()?;
    match fs::symlink_metadata(path) {
        Ok(there) => Ok((there.dev(), there.ino()) == (open.dev(), open.ino())),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Locks a directory that was opened at this path. `None` if another run has it.
pub(super) fn lock_open(open: File, path: &Path) -> io::Result<Option<Flock<File>>> {
    match Flock::lock(open, FlockArg::LockExclusiveNonblock) {
        // Another run ended just now, and took the directory with it.
        Ok(lock) if !is_still_at(&lock, path)? => Ok(None),
        Ok(lock) => Ok(Some(lock)),
        Err((_, Errno::EWOULDBLOCK)) => Ok(None),
        Err((_, error)) => Err(error.into()),
    }
}

/// A file as `/proc/locks` names it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Locked {
    pub(super) inode: u64,
    /// The numbers of its file system, if they can be told.
    pub(super) device: Option<(u32, u32)>,
}

/// Whether a row of `/proc/locks` has the lock that [`lock_open`] takes on this file, for another
/// process than `own`.
pub(super) fn is_anothers_lock(locks: &str, file: Locked, own: u32) -> bool {
    locks.lines().any(|row| {
        let row: Vec<&str> = row.split_ascii_whitespace().collect();
        // One that waits for a lock has an arrow before its kind, and no lock.
        let [_, "FLOCK", _, "WRITE", process, place, ..] = row[..] else {
            return false;
        };
        let [major, minor, inode] = place.split(':').collect::<Vec<_>>()[..] else {
            return false;
        };
        let number = |text| u32::from_str_radix(text, 16);
        let is_there = match file.device {
            Some((one, other)) => number(major) == Ok(one) && number(minor) == Ok(other),
            None => true,
        };
        is_there && inode.parse() == Ok(file.inode) && process.parse() != Ok(own)
    })
}

/// The numbers of the file system that an open file is on, as the system's own lists have them.
/// Some file systems tell another one of each file, so that one is no use here.
pub(super) fn device_of(about: &str, mounts: &str) -> Option<(u32, u32)> {
    let mount = about
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?;
    mounts.lines().find_map(|line| {
        let mut row = line.split_ascii_whitespace();
        let is_it = row.next() == Some(mount.trim());
        let (major, minor) = row.nth(1).filter(|_| is_it)?.split_once(':')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    })
}

/// A name in a directory reaches the disk with the directory.
fn flush_parent(path: &Path) -> io::Result<()> {
    flush(&File::open(path.parent().unwrap_or(Path::new("/")))?)
}

/// Where the program that runs now can be read. One that runs from memory, or whose file was
/// replaced since, has no path of its own any more.
fn this_program() -> io::Result<PathBuf> {
    match cfg!(target_os = "linux") {
        true => Ok(PathBuf::from("/proc/self/exe")),
        false => std::env::current_exe(),
    }
}

/// Compares two files without holding both. A pipe is not waited for: it has no length.
fn are_equal(one: &Path, other: &Path) -> io::Result<bool> {
    let open = |path: &Path| {
        let mut how = OpenOptions::new();
        how.read(true).custom_flags(OFlag::O_NONBLOCK.bits());
        how.open(path)
    };
    let (mut one, mut other) = (open(one)?, open(other)?);
    if one.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    loop {
        a.clear();
        b.clear();
        Read::by_ref(&mut one).take(LONGEST).read_to_end(&mut a)?;
        Read::by_ref(&mut other).take(LONGEST).read_to_end(&mut b)?;
        if a != b || a.is_empty() {
            return Ok(a == b);
        }
    }
}

impl<E: Exec> Look for Rooted<E> {
    fn is_root(&self) -> bool {
        nix::unistd::geteuid().is_root()
    }

    fn find(&self, path: &str) -> Result<Found, HostError> {
        let failed = |error: io::Error| HostError(format!("it cannot be read: {error}"));
        let at = self.at(path)?;
        let about = match fs::symlink_metadata(&at) {
            Ok(about) => about,
            Err(error) if is_missing(&error) => return Ok(Found::Nothing),
            Err(error) => return Err(failed(error)),
        };
        if about.is_dir() {
            return Ok(Found::Directory {
                mode: about.mode() & 0o7777,
                uid: about.uid(),
                gid: about.gid(),
            });
        }
        if !about.is_file() {
            return Ok(Found::Other);
        }
        // Whatever took its place meanwhile is neither followed nor waited for.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(&at)
            .map_err(failed)?;
        // The file that was opened is the one that is judged.
        let about = file.metadata().map_err(failed)?;
        if !about.is_file() {
            return Ok(Found::Other);
        }
        let mut bytes = Vec::new();
        file.take(LONGEST + 1)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        if bytes.len() as u64 > LONGEST {
            return Err(HostError("it is too large".to_owned()));
        }
        Ok(Found::File(FileAt {
            bytes,
            mode: about.mode() & 0o7777,
            uid: about.uid(),
            gid: about.gid(),
        }))
    }

    fn both_ends(&self, path: &str) -> Result<Vec<Vec<u8>>, HostError> {
        let failed = |error: io::Error| HostError(format!("{path} cannot be read: {error}"));
        // Neither a link nor a pipe that took its place is followed or waited for.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(self.at(path)?);
        let mut file = match file {
            Ok(file) => file,
            Err(error) if is_missing(&error) => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        };
        let about = file.metadata().map_err(failed)?;
        if !about.is_file() {
            return Ok(Vec::new());
        }
        let mut read = |from: u64| -> io::Result<Vec<u8>> {
            let mut end = Vec::new();
            file.seek(SeekFrom::Start(from))?;
            Read::by_ref(&mut file)
                .take(LONGEST)
                .read_to_end(&mut end)?;
            Ok(end)
        };
        let mut ends = vec![read(0).map_err(failed)?];
        if about.len() > LONGEST {
            ends.push(read(about.len() - LONGEST).map_err(failed)?);
        }
        Ok(ends)
    }

    fn leads_to(&self, path: &str) -> Result<Option<String>, HostError> {
        match fs::read_link(self.at(path)?) {
            Ok(to) => Ok(Some(to.to_string_lossy().into_owned())),
            // Something else than a link is there.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => Ok(None),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(HostError(format!("{path} cannot be read: {error}"))),
        }
    }

    fn about(&self, path: &str) -> Result<Option<About>, HostError> {
        let at = match path {
            "/" => self.root.clone(),
            _ => self.at(path)?,
        };
        let about = match fs::symlink_metadata(&at) {
            Ok(about) => about,
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(HostError(format!("it cannot be looked at: {error}"))),
        };
        let kind = match (about.is_file(), about.is_dir()) {
            (true, _) => Kind::File,
            (_, true) => Kind::Directory,
            _ => Kind::Other,
        };
        Ok(Some(About {
            kind,
            mode: about.mode() & 0o7777,
            uid: about.uid(),
            gid: about.gid(),
        }))
    }

    fn free_space(&self, path: &str) -> Result<u64, HostError> {
        let at = self.at(path)?;
        let there = at.ancestors().find(|at| at.exists());
        let about = statvfs(there.unwrap_or(&self.root))
            .map_err(|error| HostError(format!("the free space of {path}: {error}")))?;
        // The types differ between systems.
        #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
        let free = u64::from(about.blocks_available()).saturating_mul(about.fragment_size() as u64);
        Ok(free)
    }

    fn entries(&self, path: &str) -> Result<Vec<String>, HostError> {
        let failed = |error: io::Error| HostError(format!("it cannot be read: {error}"));
        let at = self.at(path)?;
        // A link is not followed: what it leads to is somebody else's.
        match fs::symlink_metadata(&at) {
            Ok(about) if about.is_dir() => {}
            Ok(_) => return Err(HostError("it is no directory".to_owned())),
            Err(error) if is_missing(&error) => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        }
        let names = fs::read_dir(&at).map_err(failed)?;
        let names = names.map(|name| Ok(name?.file_name().to_string_lossy().into_owned()));
        let mut names: Vec<String> = names.collect::<io::Result<_>>().map_err(failed)?;
        names.sort();
        Ok(names)
    }

    fn is_this_program(&self, path: &str) -> Result<bool, HostError> {
        let this = this_program().and_then(|this| are_equal(&this, &self.at_io(path)?));
        this.map_err(|error| HostError(format!("{path} cannot be compared: {error}")))
    }

    fn digest(&self, path: &str) -> Result<Option<String>, HostError> {
        let failed = |why: &dyn fmt::Display| HostError(format!("{path} cannot be read: {why}"));
        // Neither a link nor a pipe that took its place is followed or waited for.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(self.at(path)?);
        let file = match file {
            Ok(file) => file,
            Err(error) if is_missing(&error) => return Ok(None),
            Err(_) if fs::symlink_metadata(self.at(path)?).is_ok_and(|it| it.is_symlink()) => {
                return Err(failed(&"it is a link"));
            }
            Err(error) => return Err(failed(&error)),
        };
        let about = file.metadata().map_err(|error| failed(&error))?;
        if !about.is_file() {
            return Err(failed(&"it is no plain file"));
        }
        if about.len() > LONGEST_PROGRAM {
            return Err(failed(&"it is too large"));
        }
        // It can grow meanwhile.
        let mut bytes = Vec::new();
        let read = file.take(LONGEST_PROGRAM + 1).read_to_end(&mut bytes);
        read.map_err(|error| failed(&error))?;
        if bytes.len() as u64 > LONGEST_PROGRAM {
            return Err(failed(&"it is too large"));
        }
        Ok(Some(sha256(&bytes)))
    }

    fn is_locked(&self, directory: &str) -> Result<bool, HostError> {
        if !cfg!(target_os = "linux") {
            // hostmux changes no other kind of machine.
            return Ok(false);
        }
        let failed = |error: io::Error| {
            HostError(format!(
                "whether {directory} is locked cannot be told: {error}"
            ))
        };
        let open = match File::open(self.at(directory)?) {
            Ok(open) => open,
            Err(error) if is_missing(&error) => return Ok(false),
            Err(error) => return Err(failed(error)),
        };
        let about = fs::read_to_string(format!("/proc/self/fdinfo/{}", open.as_raw_fd()));
        let mounts = fs::read_to_string("/proc/self/mountinfo");
        let file = Locked {
            inode: open.metadata().map_err(failed)?.ino(),
            device: device_of(&about.unwrap_or_default(), &mounts.unwrap_or_default()),
        };
        // To take the lock for a moment would turn away a run that begins just then.
        let locks = fs::read_to_string("/proc/locks").map_err(failed)?;
        Ok(is_anothers_lock(&locks, file, std::process::id()))
    }

    fn variable(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn processor(&self) -> &'static str {
        std::env::consts::ARCH
    }

    fn has_command(&self, name: &str) -> bool {
        PATH.split(':')
            .filter_map(|directory| self.at(&format!("{directory}/{name}")).ok())
            .any(|at| at.is_file())
    }

    fn gpus(&self) -> Result<Vec<Gpu>, HostError> {
        let reading = RealMachine::new(&self.look).read();
        Ok(reading.map_err(|error| HostError(error.0))?.gpus)
    }

    fn on_gpus(&self) -> Result<(Reading, Vec<Container>), HostError> {
        let machine = RealMachine::new(&self.look);
        let read = machine.read().and_then(|reading| {
            let containers = machine.containers()?.containers;
            Ok((reading, containers))
        });
        read.map_err(|error| HostError(error.0))
    }

    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError> {
        // The Docker of this machine, whatever context someone has chosen.
        let args = ["--context", "default", "info"];
        let args = [&args[..], &["--format", "{{json .Runtimes}}"]].concat();
        let answer = self.look.run("docker", &args);
        let answer = answer.map_err(|error| HostError(error.0))?;
        match serde_json::from_str(&answer) {
            Ok(Value::Object(runtimes)) => Ok(runtimes.into_iter().map(|(name, _)| name).collect()),
            _ => Err(HostError(
                "docker info did not say which runtimes it has".to_owned(),
            )),
        }
    }

    fn containers_of(&self, runtime: &str) -> Result<BTreeSet<String>, HostError> {
        let all = self.with_runtimes()?.into_iter();
        let of = all.filter(|(with, _)| with == runtime);
        Ok(of.map(|(_, name)| name).collect())
    }

    fn containers(&self) -> Result<BTreeSet<String>, HostError> {
        let all = self.with_runtimes()?.into_iter();
        Ok(all.map(|(_, name)| name).collect())
    }

    fn packages(&self) -> Result<BTreeMap<String, Package>, HostError> {
        let format = "--showformat=${Package}\t${db:Status-Status}\t${Version}\n";
        let answer = self.look.run("dpkg-query", &["--show", format]);
        let answer = answer.map_err(|error| HostError(error.0))?;
        let mut packages = BTreeMap::new();
        for line in answer.lines() {
            let cells: Vec<&str> = line.split('\t').collect();
            let [name, status, version] = cells[..] else {
                return Err(HostError(
                    "dpkg-query did not say what is installed".to_owned(),
                ));
            };
            // Of one that was removed, only its settings can be there.
            if matches!(status, "not-installed" | "config-files") {
                continue;
            }
            let package = Package {
                version: version.to_owned(),
                is_whole: status == "installed",
            };
            packages.insert(name.to_owned(), package);
        }
        Ok(packages)
    }

    fn service(&self, name: &str) -> Result<Service, HostError> {
        let what = "--property=LoadState,UnitFileState,ActiveState";
        let answer = self.look.run("systemctl", &["show", name, what]);
        let answer = answer.map_err(|error| HostError(error.0))?;
        let value = |field: &str| {
            let mut lines = answer.lines().filter_map(|line| line.split_once('='));
            lines
                .find(|(name, _)| *name == field)
                .map(|(_, value)| value)
                .ok_or_else(|| HostError(format!("systemctl show did not tell {field}")))
        };
        let state = value("ActiveState")?;
        let is_enabled = match value("UnitFileState")? {
            "enabled" => true,
            // systemd has no answer without the service's file: `bad`, or nothing once it has read
            // its files again. The link stays, and starts the service again with the file.
            "" | "bad" => {
                let link = format!("{STARTED}/{name}.service");
                let there = self.about(&link).map_err(|error| {
                    HostError(format!(
                        "whether it starts with the machine cannot be told. {link}: {error}"
                    ))
                })?;
                there.is_some()
            }
            _ => false,
        };
        Ok(Service {
            is_known: value("LoadState")? != "not-found",
            is_enabled,
            is_active: state == "active",
            is_changing: !matches!(state, "active" | "inactive" | "failed"),
        })
    }

    fn read_coordinator(&self, socket: &str, path: &str) -> Result<(u16, Value), Silence> {
        let at = self.at(socket);
        let at = at.map_err(|error| Silence::NotAsked(error.0))?;
        client::ask(&at, "GET", path, None)
    }
}

impl<E: Exec> Rooted<E> {
    /// Every container of Docker's, with the runtime that it was made with.
    fn with_runtimes(&self) -> Result<Vec<(String, String)>, HostError> {
        let docker = |args: &[&str]| {
            let args = [&["--context", "default"], args].concat();
            self.look.run("docker", &args)
        };
        let mut last = None;
        // One that goes between the two calls makes the second one fail.
        for _ in 0..3 {
            let numbers = docker(&["ps", "--all", "--quiet", "--no-trunc"]);
            let numbers = numbers.map_err(|error| HostError(error.0))?;
            let numbers: Vec<&str> = numbers.split_whitespace().collect();
            if numbers.is_empty() {
                return Ok(Vec::new());
            }
            let format = "{{.HostConfig.Runtime}} {{.Name}}";
            let inspect = [
                &["inspect", "--type", "container", "--format", format],
                &numbers[..],
            ];
            match docker(&inspect.concat()) {
                Ok(answer) => {
                    let rows = answer.lines().filter_map(|line| line.split_once(' '));
                    let name = |name: &str| name.trim_start_matches('/').to_owned();
                    return Ok(rows.map(|(of, it)| (of.to_owned(), name(it))).collect());
                }
                Err(error) => last = Some(error),
            }
        }
        let why = last.map(|error| error.0).unwrap_or_default();
        Err(HostError(format!("the containers cannot be read: {why}")))
    }

    fn at_io(&self, path: &str) -> io::Result<PathBuf> {
        self.at(path).map_err(|error| io::Error::other(error.0))
    }

    fn put(&self, path: &str, file: &FileAt) -> io::Result<()> {
        let fill = |out: &mut File| out.write_all(&file.bytes);
        self.put_with(path, (file.uid, file.gid), file.mode, fill)
    }

    fn put_program(&self, from: &Path, path: &str) -> io::Result<()> {
        let mut from = File::open(from)?;
        let length = from.metadata()?.len();
        self.put_with(path, (0, 0), 0o755, |out| {
            match io::copy(&mut from, out)? == length && length > 0 {
                true => Ok(()),
                false => Err(io::Error::other("the program was not read as a whole")),
            }
        })
    }

    /// Puts a file in place as a whole, with what `fill` writes into it.
    fn put_with(
        &self,
        path: &str,
        (uid, gid): (u32, u32),
        mode: u32,
        fill: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        let at = self.at_io(path)?;
        let new = beside(&at);
        // One can be left from a run that was stopped.
        remove(&new)?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        let made = fill(&mut out)
            // The owner first: a change of owner can take rights away.
            .and_then(|()| fchown(&out, Some(uid), Some(gid)))
            .and_then(|()| out.set_permissions(Permissions::from_mode(mode)))
            .and_then(|()| flush(&out))
            .and_then(|()| fs::rename(&new, &at));
        if let Err(error) = made {
            let _ = remove(&new);
            return Err(error);
        }
        flush_parent(&at)
    }

    fn make(&self, path: &str, mode: u32, uid: u32, gid: u32) -> io::Result<()> {
        let at = self.at_io(path)?;
        DirBuilder::new().mode(0o700).create(&at)?;
        chown(&at, Some(uid), Some(gid))?;
        fs::set_permissions(&at, Permissions::from_mode(mode))?;
        flush_parent(&at)
    }
}

impl<E: Exec> Act for Rooted<E> {
    fn as_look(&self) -> &dyn Look {
        self
    }

    fn write(&self, path: &str, file: &FileAt) -> Result<(), HostError> {
        let written = self.put(path, file);
        written.map_err(|error| HostError(format!("{path} cannot be written: {error}")))
    }

    fn install_this_program(&self, path: &str) -> Result<(), HostError> {
        let written = this_program().and_then(|this| self.put_program(&this, path));
        written.map_err(|error| HostError(format!("{path} cannot be written: {error}")))
    }

    fn copy_program(&self, from: &str, to: &str) -> Result<(), HostError> {
        let written = self
            .at_io(from)
            .and_then(|from| self.put_program(&from, to));
        written.map_err(|error| HostError(format!("{to} cannot be written: {error}")))
    }

    fn clear_beside(&self, path: &str) -> Result<(), HostError> {
        let gone = self.at_io(path).and_then(|at| remove(&beside(&at)));
        gone.map_err(|error| HostError(format!("the copy beside {path} cannot go: {error}")))
    }

    fn remove_file(&self, path: &str) -> Result<(), HostError> {
        let gone = self.at_io(path).and_then(|at| {
            remove(&beside(&at))?;
            remove(&at)?;
            // Without its directory, the file is not there either.
            flush_parent(&at).or_else(|error| {
                if is_missing(&error) {
                    Ok(())
                } else {
                    Err(error)
                }
            })
        });
        gone.map_err(|error| HostError(format!("{path} cannot be removed: {error}")))
    }

    fn make_directory(&self, path: &str, mode: u32, uid: u32, gid: u32) -> Result<(), HostError> {
        let made = self.make(path, mode, uid, gid);
        made.map_err(|error| HostError(format!("{path} cannot be made: {error}")))
    }

    fn remove_directory(&self, path: &str) -> Result<bool, HostError> {
        let at = self.at(path)?;
        match fs::remove_dir(&at) {
            Ok(()) => {
                let _ = flush_parent(&at);
                Ok(true)
            }
            Err(error) if is_missing(&error) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
            Err(error) => Err(HostError(format!("{path} cannot be removed: {error}"))),
        }
    }

    fn add_user(&self, name: &str, home: &str, joins_group: bool) -> Result<(), HostError> {
        let mut args = vec!["--system", "--no-create-home", "--home-dir", home];
        args.extend(["--shell", SHELL]);
        match joins_group {
            true => args.extend(["--gid", name]),
            false => args.push("--user-group"),
        }
        args.push(name);
        self.change("useradd", &args)
    }

    fn leave_group(&self, name: &str) -> Result<(), HostError> {
        self.change("usermod", &["--gid", "nogroup", name])
    }

    fn remove_user(&self, name: &str) -> Result<(), HostError> {
        self.change("userdel", &[name])
    }

    fn remove_group(&self, name: &str) -> Result<(), HostError> {
        self.change("groupdel", &[name])
    }

    fn enable(&self, service: &str, on: bool) -> Result<(), HostError> {
        self.change(
            "systemctl",
            &[if on { "enable" } else { "disable" }, service],
        )
    }

    fn run(&self, service: &str, on: bool) -> Result<(), HostError> {
        self.change("systemctl", &[if on { "start" } else { "stop" }, service])
    }

    fn reload(&self, what: Reload) -> Result<(), HostError> {
        let args: &[&str] = match what {
            Reload::Docker => &["reload", "docker"],
            Reload::Systemd => &["daemon-reload"],
            Reload::Coordinator => &["try-restart", "hostmux"],
        };
        self.change("systemctl", args)
    }

    fn ask_coordinator(
        &self,
        socket: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), Silence> {
        let at = self
            .at(socket)
            .map_err(|error| Silence::NotAsked(error.0))?;
        client::ask(&at, method, path, body)
    }

    fn run_long(&self, long: &Long<'_>) -> Result<Ended, HostError> {
        let work = self.at(WORK)?;
        // Of an earlier program in the same directory.
        let mut old = [OUTPUT, ERRORS, RUNNING].iter();
        let cleared = old.try_for_each(|name| remove(&work.join(name)));
        cleared.map_err(|error| HostError(format!("{WORK} cannot be used: {error}")))?;
        let ended = self.act.run_long(long, &work);
        ended.map_err(|error| HostError(error.0))
    }

    fn clear_work(&self) -> Result<(), HostError> {
        let work = self.at(WORK)?;
        // It follows no link.
        match fs::remove_dir_all(&work) {
            Err(error) if !is_missing(&error) => {
                Err(HostError(format!("{WORK} cannot be removed: {error}")))
            }
            _ => Ok(()),
        }
    }

    fn lock(&self, directory: &str) -> Result<Option<Box<dyn Send>>, HostError> {
        let at = self.at(directory)?;
        let lock = File::open(&at).and_then(|open| lock_open(open, &at));
        let lock =
            lock.map_err(|error| HostError(format!("{directory} cannot be locked: {error}")))?;
        Ok(lock.map(|lock| Box::new(lock) as Box<dyn Send>))
    }
}
