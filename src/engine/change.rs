//! What setup can do to a machine, as data, and the one place that does it and
//! undoes it.
//!
//! Both look first. Doing what is done already changes nothing, and neither does
//! undoing what never happened, so a run that was stopped anywhere can be
//! continued or undone from its record.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::entry::{self, Entry, Standing, Without};
use super::host::{Act, FileAt, Found, Group, HostError, Look, Reload, User, group, user};
use crate::clock::Clock;
use crate::secret::Secret;

/// The keys of this run, by the marketplace and the key's name. They are in
/// memory alone.
pub type Keys = BTreeMap<(String, String), Secret>;

/// How often something that takes effect late is looked at, a second apart.
const LOOKS: u32 = 10;
/// How many looks in a row have to find a service running. One that starts and
/// ends again is found running now and then.
const STEADY: u32 = 3;

/// One change of the machine. It never holds a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// A runtime that Docker is given.
    Runtime {
        /// Docker's configuration.
        path: String,
        /// What is added to it.
        entry: Entry,
    },
    /// A directory.
    Directory {
        /// Where.
        path: String,
        /// Who may do what with it.
        mode: u32,
        /// Its owner. Its group is root's.
        owner: String,
    },
    /// A file of hostmux's own.
    File {
        /// Where.
        path: String,
        /// What it holds.
        text: String,
        /// Who may do what with it.
        mode: u32,
        /// Its group. Its owner is root.
        group: String,
        /// What setup had written there before, until this is done.
        before: Option<String>,
        /// What has to read it.
        reload: Reload,
    },
    /// The file that holds a key, for its owner alone.
    Key {
        /// Where.
        path: String,
        /// Whose key.
        marketplace: String,
        /// Which of its keys.
        key: String,
        /// Who can read it.
        owner: String,
    },
    /// A system user that cannot log in.
    User {
        /// Its name.
        name: String,
        /// Its home, which is not made.
        home: String,
        /// Its group is there already.
        joins_group: bool,
    },
    /// A service that runs, and starts with the machine.
    Service {
        /// Its name.
        name: String,
        /// It started with the machine before.
        was_enabled: bool,
        /// It ran before.
        was_active: bool,
    },
}

/// What became of a change that was to be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undone {
    /// It is not there any more.
    Yes,
    /// It stays, for this reason.
    Left(String),
}

impl Change {
    /// What the host reads in the plan.
    #[must_use]
    pub fn says(&self) -> String {
        match self {
            Self::Runtime { path, entry } => {
                let makes = if entry.made_file { "makes" } else { "changes" };
                format!(
                    "{makes} {path}: adds \"runtimes\" / \"{}\" = {}. Nothing else in it is \
                     touched. Docker reads it again, and containers keep running",
                    entry.name, entry.program
                )
            }
            Self::Directory { path, owner, .. } => format!("makes the directory {path} ({owner})"),
            Self::File { path, before, .. } => match before {
                None => format!("writes {path}"),
                Some(_) => format!("replaces {path}, which setup wrote before"),
            },
            Self::Key { path, owner, .. } => {
                format!("writes the key to {path}, which only {owner} can read")
            }
            Self::User { name, .. } => format!("makes the system user {name}, who cannot log in"),
            Self::Service { name, .. } => {
                format!("starts the service {name}, now and with the machine")
            }
        }
    }

    /// Where it is, for a message.
    #[must_use]
    pub fn place(&self) -> String {
        match self {
            Self::Runtime { path, entry } => format!("the runtime {} in {path}", entry.name),
            Self::Directory { path, .. } | Self::File { path, .. } | Self::Key { path, .. } => {
                path.clone()
            }
            Self::User { name, .. } => format!("the user {name}"),
            Self::Service { name, .. } => format!("the service {name}"),
        }
    }

    /// Whether its row in the record is for this change too: it is the same one,
    /// or it is the file that this one replaces.
    #[must_use]
    pub fn is_in_place_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { path: one, .. }, Self::File { path: two, .. }) => one == two,
            _ => self == other,
        }
    }

    /// The way back from a file that replaced one of setup's own.
    pub(super) fn replaced(&self) -> Option<Self> {
        match self {
            Self::File {
                path,
                text,
                mode,
                group,
                before: Some(old),
                reload,
            } => Some(Self::File {
                path: path.clone(),
                text: old.clone(),
                mode: *mode,
                group: group.clone(),
                before: Some(text.clone()),
                reload: *reload,
            }),
            _ => None,
        }
    }

    /// The same without what was there before, which is of no use any more.
    pub(super) fn settled(&self) -> Self {
        let mut settled = self.clone();
        if let Self::File { before, .. } = &mut settled {
            *before = None;
        }
        settled
    }

    /// Writes a file of setup's own again.
    pub(super) fn write_own(&self, act: &dyn Act) -> Result<(), HostError> {
        let Self::File {
            path,
            text,
            before,
            reload,
            ..
        } = self
        else {
            return Err(HostError("this is no file".to_owned()));
        };
        let new = self.file(act.as_look(), text)?;
        let is_own = |file: &FileAt| {
            let old = before.as_ref().map(String::as_bytes);
            file.bytes == text.as_bytes() || Some(file.bytes.as_slice()) == old
        };
        match act.find(path)? {
            Found::File(file) if file == new => {}
            Found::File(file) if is_own(&file) => act.write(path, &new)?,
            Found::Nothing if before.is_none() => act.write(path, &new)?,
            _ => return Err(HostError(format!("{path} is not as planned"))),
        }
        read_again(act, *reload)
    }

    /// Makes the change, and returns once it is seen to have worked.
    ///
    /// # Errors
    ///
    /// It may have been made in part.
    pub fn make(&self, act: &dyn Act, clock: &dyn Clock, keys: &Keys) -> Result<(), HostError> {
        match self {
            Self::Runtime { path, entry } => add_runtime(act, clock, path, entry),
            Self::Directory { path, mode, owner } => {
                let uid = id_of(act.as_look(), owner)?;
                match act.find(path)? {
                    Found::Nothing => act.make_directory(path, *mode, uid, 0),
                    Found::Directory {
                        mode: is,
                        uid: whose,
                        ..
                    } if is == *mode && whose == uid => Ok(()),
                    _ => Err(HostError(format!("{path} is there and is not as planned"))),
                }
            }
            Self::File { .. } => self.write_own(act),
            Self::Key {
                path,
                marketplace,
                key,
                owner,
            } => {
                let secret = keys.get(&(marketplace.clone(), key.clone()));
                let secret =
                    secret.ok_or_else(|| HostError("the key is not at hand".to_owned()))?;
                let gid = match group(act.as_look(), owner)? {
                    Some(group) => group.gid,
                    None => return Err(HostError(format!("there is no group {owner}"))),
                };
                let new = FileAt {
                    bytes: secret.line(),
                    mode: 0o600,
                    uid: id_of(act.as_look(), owner)?,
                    gid,
                };
                match act.find(path)? {
                    Found::Nothing => act.write(path, &new),
                    Found::File(file) if file == new => Ok(()),
                    _ => Err(HostError(format!("{path} is there already"))),
                }
            }
            Self::User {
                name,
                home,
                joins_group,
            } => {
                if user(act.as_look(), name)?.is_none() {
                    act.add_user(name, home, *joins_group)?;
                }
                match fits(
                    user(act.as_look(), name)?.as_ref(),
                    group(act.as_look(), name)?.as_ref(),
                ) {
                    true => Ok(()),
                    false => Err(HostError(format!(
                        "the user {name} was not made as planned"
                    ))),
                }
            }
            Self::Service { name, .. } => {
                act.enable(name, true)?;
                act.run(name, true)?;
                let mut steady = 0;
                for _ in 0..LOOKS {
                    clock.sleep(Duration::from_secs(1));
                    steady = if act.service(name)?.is_active {
                        steady + 1
                    } else {
                        0
                    };
                    if steady == STEADY {
                        return Ok(());
                    }
                }
                Err(HostError(format!(
                    "the service {name} was started and does not stay up. `journalctl -u {name}` \
                     says why"
                )))
            }
        }
    }

    fn file(&self, look: &dyn Look, text: &str) -> Result<FileAt, HostError> {
        let Self::File { mode, group, .. } = self else {
            return Err(HostError("this is no file".to_owned()));
        };
        Ok(FileAt {
            bytes: text.as_bytes().to_vec(),
            mode: *mode,
            uid: 0,
            gid: group_id(look, group)?,
        })
    }

    /// Undoes the change if it is there.
    ///
    /// # Errors
    ///
    /// It may still be there, in part or whole.
    pub fn undo(&self, act: &dyn Act) -> Result<Undone, HostError> {
        match self {
            Self::Runtime { path, entry } => remove_runtime(act, path, entry),
            Self::Directory { path, .. } => Ok(match act.find(path)? {
                Found::Nothing => Undone::Yes,
                Found::Directory { .. } if act.remove_directory(path)? => Undone::Yes,
                Found::Directory { .. } => Undone::Left("something is in it".to_owned()),
                _ => Undone::Left("it is no directory any more".to_owned()),
            }),
            Self::File {
                path,
                text,
                before,
                reload,
                ..
            } => {
                let is_own = |file: &FileAt| {
                    let old = before.as_ref().map(String::as_bytes);
                    file.bytes == text.as_bytes() || Some(file.bytes.as_slice()) == old
                };
                match act.find(path)? {
                    // Also what a run that was stopped left beside it.
                    Found::Nothing => act.remove_file(path)?,
                    Found::File(file) if is_own(&file) => act.remove_file(path)?,
                    _ => return Ok(Undone::Left("it was changed since".to_owned())),
                }
                read_again(act, *reload)?;
                Ok(Undone::Yes)
            }
            Self::Key { path, .. } => match act.find(path)? {
                Found::Nothing | Found::File(_) => act.remove_file(path).map(|()| Undone::Yes),
                _ => Ok(Undone::Left("it is no file any more".to_owned())),
            },
            Self::User {
                name, joins_group, ..
            } => {
                let there = user(act.as_look(), name)?;
                if there.is_some() {
                    if there.as_ref().is_some_and(|user| !is_locked(user)) {
                        return Ok(Undone::Left("it was changed since".to_owned()));
                    }
                    act.remove_user(name)?;
                }
                if *joins_group {
                    return Ok(Undone::Yes);
                }
                match group(act.as_look(), name)? {
                    Some(group) if group.members.is_empty() => {
                        act.remove_group(name).map(|()| Undone::Yes)
                    }
                    Some(_) => Ok(Undone::Left(format!(
                        "the user is gone, and its group stays, because other users are in it. \
                         Take them out with `gpasswd --delete <user> {name}`"
                    ))),
                    None => Ok(Undone::Yes),
                }
            }
            Self::Service {
                name,
                was_enabled,
                was_active,
            } => {
                let is = act.service(name)?;
                // One that is starting or failing is not active, and is stopped too.
                if is.is_known && !was_active {
                    act.run(name, false)?;
                }
                if is.is_enabled && !was_enabled {
                    act.enable(name, false)?;
                }
                if !was_active && act.service(name)?.is_active {
                    return Err(HostError(format!("the service {name} still runs")));
                }
                Ok(Undone::Yes)
            }
        }
    }
}

/// Has something read its files again, if it is there to do so.
fn read_again(act: &dyn Act, what: Reload) -> Result<(), HostError> {
    match what {
        // systemd does not know the service if someone removed its file.
        Reload::Coordinator if !act.service("hostmux")?.is_known => Ok(()),
        _ => act.reload(what),
    }
}

fn id_of(look: &dyn Look, name: &str) -> Result<u32, HostError> {
    match name {
        "root" => Ok(0),
        _ => match user(look, name)? {
            Some(user) => Ok(user.uid),
            None => Err(HostError(format!("there is no user {name}"))),
        },
    }
}

fn group_id(look: &dyn Look, name: &str) -> Result<u32, HostError> {
    match name {
        "root" => Ok(0),
        _ => match group(look, name)? {
            Some(group) => Ok(group.gid),
            None => Err(HostError(format!("there is no group {name}"))),
        },
    }
}

/// Whether a user is one of the system's that cannot log in.
fn is_locked(user: &User) -> bool {
    let shell = user.shell.rsplit('/').next();
    (1..1000).contains(&user.uid) && matches!(shell, Some("nologin" | "false"))
}

/// Whether a user is as setup makes it: the system's, locked, and in the group
/// of its own name.
#[must_use]
pub fn fits(user: Option<&User>, group: Option<&Group>) -> bool {
    match (user, group) {
        (Some(user), Some(group)) => is_locked(user) && user.gid == group.gid,
        _ => false,
    }
}

/// Docker's configuration as text, and the file. `None` if there is none.
///
/// # Errors
///
/// Says why it cannot be used, and not what it holds.
pub fn configuration(look: &dyn Look, path: &str) -> Result<Option<(String, FileAt)>, HostError> {
    match look.find(path)? {
        Found::Nothing => Ok(None),
        Found::File(file) => match String::from_utf8(file.bytes.clone()) {
            Ok(text) => Ok(Some((text, file))),
            Err(_) => Err(HostError("it is not text".to_owned())),
        },
        Found::Directory { .. } | Found::Other => Err(HostError(
            "it is no plain file, but a link or a directory".to_owned(),
        )),
    }
}

fn add_runtime(
    act: &dyn Act,
    clock: &dyn Clock,
    path: &str,
    entry: &Entry,
) -> Result<(), HostError> {
    let failed = |why: String| HostError(format!("{path}: {why}"));
    let now = configuration(act.as_look(), path).map_err(|error| failed(error.0))?;
    let text = now.as_ref().map(|now| now.0.as_str());
    match entry::standing(text, &entry.name, &entry.program).map_err(failed)? {
        Standing::There => {}
        Standing::Different => return Err(failed("it is not as planned".to_owned())),
        Standing::Absent => {
            let made = entry::put_in(text, &entry.name, &entry.program).map_err(failed)?;
            if made.1 != *entry {
                return Err(failed("it is not as planned".to_owned()));
            }
            let bytes = made.0.into_bytes();
            let new = match now {
                Some((_, file)) => FileAt { bytes, ..file },
                None => FileAt {
                    bytes,
                    mode: 0o644,
                    uid: 0,
                    gid: 0,
                },
            };
            act.write(path, &new)?;
        }
    }
    act.reload(Reload::Docker)?;
    let mut last = None;
    for _ in 0..LOOKS {
        match act.docker_runtimes() {
            Ok(runtimes) if runtimes.contains(&entry.name) => return Ok(()),
            Ok(_) => last = None,
            Err(error) => last = Some(error),
        }
        clock.sleep(Duration::from_secs(1));
    }
    Err(last.unwrap_or_else(|| {
        HostError(format!(
            "Docker read its configuration again and does not list {}",
            entry.name
        ))
    }))
}

fn remove_runtime(act: &dyn Act, path: &str, entry: &Entry) -> Result<Undone, HostError> {
    let now = match configuration(act.as_look(), path) {
        Ok(now) => now,
        Err(error) => return Ok(Undone::Left(error.0)),
    };
    match now {
        None => act.remove_file(path)?,
        Some((text, file)) => match entry::take_out(&text, entry) {
            Err(why) => return Ok(Undone::Left(why)),
            Ok(Without::Same) => {}
            Ok(Without::Nothing) => act.remove_file(path)?,
            Ok(Without::Text(text)) => {
                let bytes = text.into_bytes();
                act.write(path, &FileAt { bytes, ..file })?;
            }
        },
    }
    // One that does not run reads the file when it starts.
    if act.service("docker")?.is_active {
        act.reload(Reload::Docker)?;
    }
    Ok(Undone::Yes)
}
