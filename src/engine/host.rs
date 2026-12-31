//! The machine as setup sees it: one interface that reads, and one that also
//! changes.
//!
//! A probe is given a [`Look`]. It has nothing to change the machine with.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde_json::Value;

use crate::local::client::Silence;
use crate::machine::long::{Ended, Long};
use crate::machine::{Container, Gpu, Reading};

/// The longest file that setup reads.
pub const LONGEST: u64 = 1024 * 1024;

/// The machine could not be read or changed. The text is for the host. It says
/// what was tried and never what a file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError(pub String);

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

/// A plain file.
#[derive(Clone, PartialEq, Eq)]
pub struct FileAt {
    /// What it holds. It may be a key.
    pub bytes: Vec<u8>,
    /// Who may do what with it, without the kind of file.
    pub mode: u32,
    /// Its owner.
    pub uid: u32,
    /// Its group.
    pub gid: u32,
}

impl fmt::Debug for FileAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FileAt({} bytes, {:o})", self.bytes.len(), self.mode)
    }
}

/// What is at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// Nothing.
    Nothing,
    /// A plain file.
    File(FileAt),
    /// A directory.
    Directory {
        /// Who may do what with it.
        mode: u32,
        /// Its owner.
        uid: u32,
        /// Its group.
        gid: u32,
    },
    /// A link, a device or anything else. hostmux follows and changes none.
    Other,
}

/// What kind of thing is at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A plain file.
    File,
    /// A directory.
    Directory,
    /// A link, a device or anything else.
    Other,
}

/// What is at a path, without what it holds. A program can be far larger than
/// any file that setup reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About {
    /// What it is.
    pub kind: Kind,
    /// Who may do what with it, without the kind of file.
    pub mode: u32,
    /// Its owner.
    pub uid: u32,
    /// Its group.
    pub gid: u32,
}

impl About {
    /// Whether root alone can change it.
    #[must_use]
    pub const fn is_roots_alone(&self) -> bool {
        self.uid == 0 && self.mode & 0o022 == 0
    }
}

/// What the name of a new file ends with until the file is whole and takes its place.
pub(super) const BESIDE: &str = ".hostmux-new";

/// A service of the system, as systemd shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Service {
    /// systemd knows it.
    pub is_known: bool,
    /// It starts with the machine.
    pub is_enabled: bool,
    /// It runs.
    pub is_active: bool,
    /// It does not run now, and systemd is starting or stopping it, or will
    /// start it again.
    pub is_changing: bool,
}

/// A package of the system, as dpkg shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// Its version.
    pub version: String,
    /// It is installed as a whole. If not, dpkg was stopped in the middle of it.
    pub is_whole: bool,
}

/// Something that has to read its files again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reload {
    /// Docker reads its configuration again. Containers keep running.
    Docker,
    /// systemd reads its files again. Services keep running.
    Systemd,
    /// The coordinator starts again if it runs. It keeps every hold.
    Coordinator,
}

/// Reads the machine. Nothing here changes anything.
pub trait Look: Send + Sync {
    /// Whether this process may change the machine.
    fn is_root(&self) -> bool;

    /// What is at a path.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told, for want of a right for example.
    fn find(&self, path: &str) -> Result<Found, HostError>;

    /// The beginning of a plain file and its end, each up to [`LONGEST`], for a log that can be of
    /// any length. A shorter file is there once. Nothing if no plain file is there.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be read.
    fn both_ends(&self, path: &str) -> Result<Vec<Vec<u8>>, HostError>;

    /// Where a link leads, as it is written in it. `None` if no link is there.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told, for want of a right for example.
    fn leads_to(&self, path: &str) -> Result<Option<String>, HostError>;

    /// What is at a path, without reading it. `None` if nothing is.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told, for want of a right for example.
    fn about(&self, path: &str) -> Result<Option<About>, HostError>;

    /// The free space, in bytes, where `path` is or would be made.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told.
    fn free_space(&self, path: &str) -> Result<u64, HostError>;

    /// The names of what is in a directory, hidden ones too, in their order. None if it is not
    /// there.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be read or is no directory.
    fn entries(&self, path: &str) -> Result<Vec<String>, HostError>;

    /// Whether the file at `path` is the program that runs now, byte for byte.
    ///
    /// # Errors
    ///
    /// Fails if either cannot be read.
    fn is_this_program(&self, path: &str) -> Result<bool, HostError>;

    /// The SHA-256 of a program, which can be far larger than any file that setup reads. `None`
    /// if nothing is there.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be read.
    fn digest(&self, path: &str) -> Result<Option<String>, HostError>;

    /// Whether another process keeps this directory locked, as [`Act::lock`] does. It takes no
    /// lock itself.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told.
    fn is_locked(&self, directory: &str) -> Result<bool, HostError>;

    /// A variable of this process's environment. It may be a key.
    fn variable(&self, name: &str) -> Option<String>;

    /// The machine's kind of processor, as Rust names it. A program runs only on its own kind.
    fn processor(&self) -> &'static str;

    /// Whether a command of this name is installed.
    fn has_command(&self, name: &str) -> bool;

    /// The GPUs, from their driver.
    ///
    /// # Errors
    ///
    /// Fails if the driver does not answer.
    fn gpus(&self) -> Result<Vec<Gpu>, HostError>;

    /// What runs on the GPUs: those that a process computes on, and the running containers
    /// with the GPUs that each was given.
    ///
    /// # Errors
    ///
    /// Fails rather than leave out what it could not read.
    fn on_gpus(&self) -> Result<(Reading, Vec<Container>), HostError>;

    /// The names of the runtimes that Docker has now.
    ///
    /// # Errors
    ///
    /// Fails if Docker does not answer.
    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError>;

    /// The names of the containers, running or not, that were made with a runtime.
    /// Docker starts none of them again once it no longer has that runtime.
    ///
    /// # Errors
    ///
    /// Fails if Docker does not answer.
    fn containers_of(&self, runtime: &str) -> Result<BTreeSet<String>, HostError>;

    /// The names of all of Docker's containers, running or not.
    ///
    /// # Errors
    ///
    /// Fails if Docker does not answer.
    fn containers(&self) -> Result<BTreeSet<String>, HostError>;

    /// The packages that are installed, as a whole or in part, by their names.
    ///
    /// # Errors
    ///
    /// Fails if dpkg does not answer.
    fn packages(&self) -> Result<BTreeMap<String, Package>, HostError>;

    /// A service.
    ///
    /// # Errors
    ///
    /// Fails if systemd does not answer.
    fn service(&self, name: &str) -> Result<Service, HostError>;

    /// Reads something from the coordinator through its local interface, as this process's
    /// user. Gives the status and the body of its answer.
    ///
    /// # Errors
    ///
    /// Says why there is no answer.
    fn read_coordinator(&self, socket: &str, path: &str) -> Result<(u16, Value), Silence>;
}

/// Changes the machine.
///
/// A call that fails may have done what was asked all the same. Whoever needs
/// to know looks again.
pub trait Act: Look {
    /// The same machine, to read alone.
    fn as_look(&self) -> &dyn Look;

    /// Puts a file in place as a whole. When it returns, the new one survives a
    /// loss of power.
    ///
    /// # Errors
    ///
    /// The file is then the old one or the new one.
    fn write(&self, path: &str, file: &FileAt) -> Result<(), HostError>;

    /// Puts the program that runs now at a path, as root's, for everybody to run. When it
    /// returns, it survives a loss of power.
    ///
    /// # Errors
    ///
    /// The program there is then the old one or the new one, and whole.
    fn install_this_program(&self, path: &str) -> Result<(), HostError>;

    /// The same for a program that is at another path.
    ///
    /// # Errors
    ///
    /// The program at `to` is then the old one or the new one, and whole.
    fn copy_program(&self, from: &str, to: &str) -> Result<(), HostError>;

    /// Removes what a write that was stopped left beside a file, and not the
    /// file.
    ///
    /// # Errors
    ///
    /// Fails if it may still be there.
    fn clear_beside(&self, path: &str) -> Result<(), HostError>;

    /// Removes a file, and what a write that was stopped left beside it. One
    /// that is not there is no error.
    ///
    /// # Errors
    ///
    /// Fails if it may still be there.
    fn remove_file(&self, path: &str) -> Result<(), HostError>;

    /// Makes one directory.
    ///
    /// # Errors
    ///
    /// Fails if it is there already.
    fn make_directory(&self, path: &str, mode: u32, uid: u32, gid: u32) -> Result<(), HostError>;

    /// Removes a directory if it is empty, and says whether it has gone.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told whether it is still there.
    fn remove_directory(&self, path: &str) -> Result<bool, HostError>;

    /// Makes a system user that cannot log in, in the group of its own name.
    ///
    /// # Errors
    ///
    /// The user may have been made in part.
    fn add_user(&self, name: &str, home: &str, joins_group: bool) -> Result<(), HostError>;

    /// Takes a user out of its own group, which it leaves for `nogroup`. A group
    /// goes with the user of its name otherwise, whoever made it.
    ///
    /// # Errors
    ///
    /// It may have been done.
    fn leave_group(&self, name: &str) -> Result<(), HostError>;

    /// Removes a user, and leaves its files. A group of its name goes with it if
    /// it is the user's own and nobody else is in it.
    ///
    /// # Errors
    ///
    /// The user may still be there.
    fn remove_user(&self, name: &str) -> Result<(), HostError>;

    /// Removes a group.
    ///
    /// # Errors
    ///
    /// The group may still be there.
    fn remove_group(&self, name: &str) -> Result<(), HostError>;

    /// Has a service start with the machine, or not any more.
    ///
    /// # Errors
    ///
    /// It may have been done.
    fn enable(&self, service: &str, on: bool) -> Result<(), HostError>;

    /// Starts a service, or stops it.
    ///
    /// # Errors
    ///
    /// It may have been done.
    fn run(&self, service: &str, on: bool) -> Result<(), HostError>;

    /// Has something read its files again.
    ///
    /// # Errors
    ///
    /// It may have been done.
    fn reload(&self, what: Reload) -> Result<(), HostError>;

    /// Asks the coordinator through its local interface, as the host. Gives the
    /// status and the body of its answer.
    ///
    /// # Errors
    ///
    /// Says whether it can have done what it was asked all the same.
    fn ask_coordinator(
        &self,
        socket: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), Silence>;

    /// Runs a program that takes long, such as apt or a marketplace's installer, in
    /// [`super::work::WORK`], and waits for its end. Its status is for the caller to judge.
    ///
    /// # Errors
    ///
    /// It did not start then, or it goes on and cannot be ended.
    fn run_long(&self, long: &Long<'_>) -> Result<Ended, HostError>;

    /// Removes [`super::work::WORK`] with everything in it, and nothing else. That it is not
    /// there is no error.
    ///
    /// # Errors
    ///
    /// Some of it may still be there.
    fn clear_work(&self) -> Result<(), HostError>;

    /// Keeps every other setup and uninstall out for as long as the value
    /// lives. `None` if one is running.
    ///
    /// # Errors
    ///
    /// Fails if the directory is not there.
    fn lock(&self, directory: &str) -> Result<Option<Box<dyn Send>>, HostError>;
}

/// A user of the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// Its number.
    pub uid: u32,
    /// Its group's number.
    pub gid: u32,
    /// Its home.
    pub home: String,
    /// What starts when it logs in.
    pub shell: String,
}

/// A group of the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// Its number.
    pub gid: u32,
    /// The users that joined it. One whose own group it is, is not among them.
    pub members: Vec<String>,
}

fn text(look: &dyn Look, path: &str) -> Result<String, HostError> {
    match look.find(path)? {
        Found::File(file) => {
            String::from_utf8(file.bytes).map_err(|_| HostError(format!("{path} is not text")))
        }
        _ => Err(HostError(format!("{path} is not there"))),
    }
}

/// Who a service runs as, for whether it can read a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runner {
    uid: u32,
    gid: u32,
    gids: BTreeSet<u32>,
}

/// To read a file.
pub const READ: u32 = 4;
/// To write a file that is there.
pub const WRITE: u32 = 2;
/// To run a program, or to enter a directory.
pub const ENTER: u32 = 1;

impl Runner {
    /// The user with this name, in its own group, in those that it joined and in `also`.
    /// `None` if there is no such user.
    ///
    /// # Errors
    ///
    /// Fails if the lists of users and groups cannot be read.
    pub fn named(look: &dyn Look, name: &str, also: &[&str]) -> Result<Option<Self>, HostError> {
        let Some(user) = user(look, name)? else {
            return Ok(None);
        };
        let groups = text(look, "/etc/group")?;
        let mut gids = BTreeSet::from([user.gid]);
        for line in groups.lines() {
            let row: Vec<&str> = line.split(':').collect();
            let [of, _, gid, members, ..] = row[..] else {
                continue;
            };
            if also.contains(&of) || members.split(',').any(|member| member == name) {
                gids.extend(gid.parse::<u32>().ok());
            }
        }
        Ok(Some(Self {
            uid: user.uid,
            gid: user.gid,
            gids,
        }))
    }

    /// Its number.
    #[must_use]
    pub const fn uid(&self) -> u32 {
        self.uid
    }

    /// The number of its own group.
    #[must_use]
    pub const fn gid(&self) -> u32 {
        self.gid
    }

    /// Whether the rights of a file let it do this: [`READ`], [`ENTER`] or both.
    #[must_use]
    pub fn may(&self, what: u32, there: &About) -> bool {
        // The first that fits counts alone, as in the system.
        let rights = match there {
            it if it.uid == self.uid => it.mode >> 6,
            it if self.gids.contains(&it.gid) => it.mode >> 3,
            it => it.mode,
        };
        rights & what == what
    }

    /// The first thing on the way to a file that keeps it from doing this there, the file
    /// itself included. `None` if nothing does, or if the file is not there.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told.
    pub fn is_kept_out_by(
        &self,
        look: &dyn Look,
        what: u32,
        path: &str,
    ) -> Result<Option<String>, HostError> {
        let mut above: Vec<&Path> = Path::new(path).ancestors().collect();
        above.reverse();
        for at in above {
            let at = at.to_string_lossy();
            let what = if at == path { what } else { ENTER };
            if look
                .about(&at)?
                .is_some_and(|there| !self.may(what, &there))
            {
                return Ok(Some(at.into_owned()));
            }
        }
        Ok(None)
    }
}

/// The user with this name, if there is one.
///
/// # Errors
///
/// Fails if the list of users cannot be read.
pub fn user(look: &dyn Look, name: &str) -> Result<Option<User>, HostError> {
    let users = text(look, "/etc/passwd")?;
    let Some(row) = row(&users, name) else {
        return Ok(None);
    };
    let read = || {
        Some(User {
            uid: row.get(2)?.parse().ok()?,
            gid: row.get(3)?.parse().ok()?,
            home: (*row.get(5)?).to_owned(),
            shell: (*row.get(6)?).to_owned(),
        })
    };
    let wrong = || HostError("a line of /etc/passwd cannot be understood".to_owned());
    read().map(Some).ok_or_else(wrong)
}

/// The group with this name, if there is one.
///
/// # Errors
///
/// Fails if the list of groups cannot be read.
pub fn group(look: &dyn Look, name: &str) -> Result<Option<Group>, HostError> {
    let groups = text(look, "/etc/group")?;
    let Some(row) = row(&groups, name) else {
        return Ok(None);
    };
    let read = || {
        let members = row.get(3)?.split(',').filter(|name| !name.is_empty());
        Some(Group {
            gid: row.get(2)?.parse().ok()?,
            members: members.map(str::to_owned).collect(),
        })
    };
    let wrong = || HostError("a line of /etc/group cannot be understood".to_owned());
    read().map(Some).ok_or_else(wrong)
}

fn row<'a>(table: &'a str, name: &str) -> Option<Vec<&'a str>> {
    table
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|row| row[0] == name)
}
