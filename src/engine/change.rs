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
use super::host::{
    About, Act, FileAt, Found, Group, HostError, Kind, Look, Reload, Service, User, group, user,
};
use super::installer::Installer;
use super::listing::Offer;
use super::packages::Packages;
use crate::clock::Clock;
use crate::coordinator::book;
use crate::secret::Secret;
use crate::service::{SETTINGS, STATE_DIRECTORY};

/// Docker's configuration.
pub const DOCKER: &str = "/etc/docker/daemon.json";
/// The directory it is in.
pub const DOCKER_DIRECTORY: &str = "/etc/docker";
/// The name that NVIDIA's own runtime gets, beside the name `nvidia`, which
/// another marketplace's software may have taken for its own.
pub const RUNTIME: &str = "nvidia-stock";
/// NVIDIA's own runtime.
pub const RUNTIME_PROGRAM: &str = "/usr/bin/nvidia-container-runtime";
/// The user, group and service of the coordinator.
pub const NAME: &str = "hostmux";
/// The directory of the settings and the keys.
pub const SETTINGS_DIRECTORY: &str = "/etc/hostmux";
/// systemd's file for the service.
pub const UNIT: &str = "/etc/systemd/system/hostmux.service";
/// What the host said to `status` looking for a newer version of hostmux. The coordinator
/// does not read it.
pub const NEWER: &str = "/etc/hostmux/look-for-newer-version";
/// What starts when the user logs in: nothing.
pub(super) const SHELL: &str = "/usr/sbin/nologin";

/// The keys of this run, by the marketplace and the key's name. They are in
/// memory alone.
pub type Keys = BTreeMap<(String, String), Secret>;

/// Whether the coordinator would come up if it was started once these changes are made too.
/// The error says why not, or why that cannot be told. It only reads.
///
/// One that runs has its settings and its keys in memory, and what is on the disk can have
/// changed since. So everything that has a running one start again asks this first.
pub type ComesUp<'a> = &'a dyn Fn(&dyn Look, &[&Change]) -> Result<(), String>;

/// How often something that takes effect late is looked at, a second apart.
const LOOKS: u32 = 10;
/// How many looks in a row have to find a service running. One that starts and
/// ends again is found running now and then.
const STEADY: u32 = 3;
/// After how many looks without an answer nobody looks any more.
const UNANSWERED: u32 = 3;

/// Said of each change that a running coordinator has to start again for. Several that need
/// each other end with one start.
const STARTS_AGAIN: &str = "If the coordinator runs, it starts again after this, or after a later \
                            change that it needs too, and keeps every hold";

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
    /// The coordinator's first file of holds, with nobody in it, and the directory for it.
    /// Both are the coordinator's from then on, so undoing it leaves them.
    Holds,
    /// A service that runs, and starts with the machine.
    Service {
        /// Its name.
        name: String,
        /// It started with the machine before.
        was_enabled: bool,
        /// It ran before.
        was_active: bool,
    },
    /// A listing on a marketplace. It is made through [`super::listing::Market`].
    Listing(Offer),
    /// Packages of the machine's own base, with their publisher's source. They stay in an undo:
    /// others may need them by then.
    Packages(Packages),
    /// A run of a marketplace's own installer, which comes through [`super::listing::Market`].
    Installer(Installer),
}

/// How a change's place stood before a run made the change.
#[derive(Clone, Copy, Debug)]
pub(super) struct Before {
    /// It was there already.
    is_there: bool,
    /// The service, for a change that starts it or has it start again.
    service: Service,
}

impl Before {
    /// Whether the change can have taken down a service that ran.
    pub(super) const fn was_up(&self) -> bool {
        self.service.is_active
    }
}

/// Why something was not done, or not seen to work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// It went wrong before anything was changed, or all that was changed is as it was.
    NotBegun(HostError),
    /// It went wrong.
    Failed(HostError),
    /// Everything was done, and whether the coordinator stays up cannot be told. It may work
    /// and have given somebody a GPU by now, so nothing that stops it follows from this.
    Unseen(HostError),
}

impl From<HostError> for Miss {
    fn from(error: HostError) -> Self {
        Self::Failed(error)
    }
}

impl Miss {
    /// What went wrong, for the host.
    #[must_use]
    pub fn why(self) -> String {
        match self {
            Self::NotBegun(error) | Self::Failed(error) | Self::Unseen(error) => error.0,
        }
    }
}

const NOT_AS_MADE: &str = "it is not as setup makes it";
/// Why a directory stays.
pub const NOT_EMPTY: &str = "something is in it";
/// Why installed software stays.
const NOT_REMOVED: &str = "hostmux removes no software but its own";
const NO_DIRECTORY: &str = "it is no directory any more";

/// What became of a change that was to be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undone {
    /// It is not there any more.
    Yes,
    /// It stays, for this reason.
    Left(String),
}

/// What a look can tell of a change that an undo would leave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stays {
    /// It stays, for this reason.
    Because(String),
    /// It is a directory. What stays in it, and that of which this cannot be told.
    With {
        /// These stay.
        sure: Vec<String>,
        /// These may.
        untold: Vec<String>,
    },
    /// Whether it does cannot be told. An undo that still cannot tell stops there.
    Untold(String),
}

/// What becomes of a file or a directory in an undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// It goes.
    Goes,
    /// It stays.
    Stays,
    /// Nobody can tell.
    Untold,
}

impl Stays {
    /// What becomes of the thing itself.
    pub(super) fn fate(&self) -> Fate {
        match self {
            Self::With { sure, .. } if sure.is_empty() => Fate::Untold,
            Self::Because(_) | Self::With { .. } => Fate::Stays,
            Self::Untold(_) => Fate::Untold,
        }
    }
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
                     touched. Docker then reads the file again. Containers keep running. Whatever \
                     else was changed in it since Docker last read it takes effect too",
                    entry.name, entry.program
                )
            }
            Self::Directory { path, owner, .. } => format!("makes the directory {path} ({owner})"),
            Self::File {
                path,
                text,
                before,
                reload,
                ..
            } => {
                let writes = match before {
                    None => format!("writes {path}"),
                    Some(before) if before == text => {
                        format!("has {path} read once more, as it is there")
                    }
                    Some(_) => format!("replaces {path}, which setup wrote before"),
                };
                let reads = match reload {
                    Reload::Systemd => ". systemd reads its files again, and services keep running",
                    Reload::Docker | Reload::Coordinator => "",
                };
                let starts = match self.restarts() {
                    true => format!(". {STARTS_AGAIN}"),
                    false => String::new(),
                };
                format!("{writes}{reads}{starts}")
            }
            Self::Key { path, owner, .. } => {
                format!("writes the key to {path}, which only {owner} can read. {STARTS_AGAIN}")
            }
            Self::User { name, .. } => {
                format!("makes the system user {name}, who cannot log in")
            }
            Self::Holds => format!(
                "writes {}, where the coordinator keeps who has each GPU, with nobody in it",
                self.place()
            ),
            Self::Service { name, .. } => {
                format!("starts the service {name}, now and with the machine")
            }
            Self::Listing(offer) => format!(
                "sends {} these values for machine {}, once",
                offer.title, offer.machine
            ),
            Self::Packages(packages) => packages.says(),
            Self::Installer(installer) => installer.says(),
        }
    }

    /// Whether it has a coordinator that runs start again. That reads its files only when it
    /// starts.
    #[must_use]
    pub fn restarts(&self) -> bool {
        match self {
            Self::Key { .. } => true,
            Self::File { path, .. } => path != NEWER,
            // Its user is there before it is.
            Self::User { .. }
            | Self::Runtime { .. }
            | Self::Directory { .. }
            | Self::Holds
            | Self::Service { .. }
            | Self::Listing(_)
            | Self::Packages(_)
            | Self::Installer(_) => false,
        }
    }

    /// Whether taking it back stops a coordinator, or starts one again. Where none ran before
    /// it and it starts none, nobody notices.
    pub(super) fn is_felt(&self, before: Before) -> bool {
        match self {
            Self::Service { .. } => true,
            // One between two crashes may be cured by it.
            _ => self.restarts() && (before.service.is_active || before.service.is_changing),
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
            Self::Holds => format!("{STATE_DIRECTORY}/{}", book::FILE),
            Self::Service { name, .. } => format!("the service {name}"),
            Self::Listing(offer) => format!("the listing on {}", offer.title),
            Self::Packages(packages) => packages.place(),
            Self::Installer(installer) => installer.place(),
        }
    }

    /// Whether this is something that setup does at all: to hostmux's own files,
    /// user and service, and to its entry in Docker's configuration. Root undoes
    /// what the record says, so nothing else in one is acted on.
    #[must_use]
    pub fn is_hostmuxs(&self) -> bool {
        let is_whose = |name: &str| name == "root" || name == NAME;
        match self {
            Self::Runtime { path, entry } => {
                path == DOCKER && entry.name == RUNTIME && entry.program == RUNTIME_PROGRAM
            }
            Self::Directory { path, mode, owner } => {
                (path == DOCKER_DIRECTORY || is_own_path(path))
                    && mode & !0o755 == 0
                    && is_whose(owner)
            }
            Self::File {
                path, mode, group, ..
            } => (path == UNIT || is_own_path(path)) && mode & !0o644 == 0 && is_whose(group),
            Self::Key { path, owner, .. } => is_own_path(path) && is_whose(owner),
            Self::User { name, home, .. } => name == NAME && home == STATE_DIRECTORY,
            Self::Service { name, .. } => name == NAME,
            // Undoing one does nothing to it.
            Self::Listing(_) | Self::Holds | Self::Packages(_) | Self::Installer(_) => true,
        }
    }

    /// Whether its row in the record is for this change too: it is the same one,
    /// or it is the file or the listing that this one replaces.
    #[must_use]
    pub fn is_in_place_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { path: one, .. }, Self::File { path: two, .. }) => one == two,
            (Self::Listing(one), Self::Listing(two)) => one.marketplace == two.marketplace,
            (Self::Packages(one), Self::Packages(two)) => one.what == two.what,
            (Self::Installer(one), Self::Installer(two)) => one.marketplace == two.marketplace,
            _ => self == other,
        }
    }

    /// The coordinator's settings, if it writes them.
    pub(super) fn settings(&self) -> Option<&str> {
        match self {
            Self::File { path, text, .. } if path == SETTINGS => Some(text),
            _ => None,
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

    /// The same as the file that is there again. What was there before is of no use any more.
    /// While the coordinator has not read it, its own text is kept as that: it is still what
    /// setup last finished with.
    pub(super) fn settled(&self, is_read: bool) -> Self {
        let mut settled = self.clone();
        if let Self::File { text, before, .. } = &mut settled {
            *before = (!is_read).then(|| text.clone());
        }
        settled
    }

    /// Writes a file of setup's own, and has what reads it read it again, the coordinator
    /// only if `starts_again`. Whether that stays up is not looked at.
    pub(super) fn write_own(&self, act: &dyn Act, starts_again: bool) -> Result<(), HostError> {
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
        if *reload == Reload::Systemd {
            act.reload(Reload::Systemd)?;
        }
        match starts_again && self.restarts() {
            true => read_again(act),
            false => Ok(()),
        }
    }

    /// How its place stands now.
    pub(super) fn before(&self, look: &dyn Look) -> Result<Before, HostError> {
        let mut service = Service::default();
        let is_there = match self {
            Self::Runtime { path, entry } => {
                let now = configuration(look, path)?;
                let text = now.as_ref().map(|now| now.0.as_str());
                entry::standing(text, &entry.name, &entry.program) == Ok(Standing::There)
            }
            Self::File { path, text, .. } => {
                if self.restarts() {
                    service = look.service(NAME)?;
                }
                matches!(look.find(path)?, Found::File(file) if file.bytes == text.as_bytes())
            }
            Self::Directory { path, .. } => look.about(path)?.is_some(),
            Self::Key { path, .. } => {
                service = look.service(NAME)?;
                look.about(path)?.is_some()
            }
            Self::User { name, .. } => user(look, name)?.is_some(),
            Self::Service { name, .. } => {
                service = look.service(name)?;
                false
            }
            Self::Holds => look.about(&self.place())?.is_some(),
            Self::Listing(_) | Self::Packages(_) | Self::Installer(_) => false,
        };
        Ok(Before { is_there, service })
    }

    /// Whether making it ends with a look whether the coordinator stays up.
    pub(super) fn is_looked_at(&self, before: Before) -> bool {
        match self {
            Self::Service { .. } => true,
            _ => self.restarts() && before.was_up(),
        }
    }

    /// Takes back what a run did that made this change and failed. What was there
    /// right before the change stays: it is an earlier run's, or someone else's.
    pub(super) fn take_back(
        &self,
        act: &dyn Act,
        clock: &dyn Clock,
        before: &Before,
    ) -> Result<Undone, HostError> {
        match self {
            Self::Service { name, .. } => {
                go_back(act, name, before.service)?;
                Ok(Undone::Yes)
            }
            _ if before.is_there => Ok(Undone::Yes),
            // It was put in a moment ago, so no container was made with it.
            Self::Runtime { path, entry } => remove_runtime(act, clock, path, entry),
            _ => self.undo(act, clock),
        }
    }

    /// Makes the change, and returns once it is seen to have worked. Without
    /// `starts_again` a coordinator that runs is left as it is, for a later change.
    ///
    /// # Errors
    ///
    /// It may have been made in part.
    pub fn make(
        &self,
        act: &dyn Act,
        clock: &dyn Clock,
        keys: &Keys,
        starts_again: bool,
    ) -> Result<(), Miss> {
        let failed = |why: String| Err(Miss::Failed(HostError(why)));
        match self {
            Self::Runtime { path, entry } => Ok(add_runtime(act, clock, path, entry)?),
            Self::Directory { path, mode, owner } => {
                let uid = id_of(act.as_look(), owner)?;
                match act.find(path)? {
                    Found::Nothing => Ok(act.make_directory(path, *mode, uid, 0)?),
                    Found::Directory {
                        mode: is,
                        uid: whose,
                        ..
                    } if is == *mode && whose == uid => Ok(()),
                    _ => failed(format!("{path} is there and is not as planned")),
                }
            }
            Self::File { .. } => {
                let is_read = starts_again && self.restarts();
                let was_up = is_read && act.service(NAME)?.is_active;
                self.write_own(act, starts_again)?;
                match was_up {
                    true => stays_up(act.as_look(), clock, NAME),
                    false => Ok(()),
                }
            }
            Self::Key {
                path,
                marketplace,
                key,
                owner,
            } => {
                let gid = match group(act.as_look(), owner)? {
                    Some(group) => group.gid,
                    None => return failed(format!("there is no group {owner}")),
                };
                let secret = keys.get(&(marketplace.clone(), key.clone()));
                let uid = id_of(act.as_look(), owner)?;
                // The rights that the step's probe takes too: its owner reads it, nobody else.
                let is_closed = |file: &FileAt| file.mode & 0o477 == 0o400 && file.uid == uid;
                match (act.find(path)?, secret) {
                    (Found::Nothing, Some(secret)) => {
                        let bytes = secret.line();
                        let mode = 0o600;
                        act.write(
                            path,
                            &FileAt {
                                bytes,
                                mode,
                                uid,
                                gid,
                            },
                        )?;
                    }
                    (Found::Nothing, None) => {
                        return failed("the key is not at hand".to_owned());
                    }
                    (Found::File(file), Some(secret))
                        if is_closed(&file) && file.bytes == secret.line() => {}
                    // An earlier run wrote it, and was stopped before the coordinator read it.
                    // Nobody is asked for the key again.
                    (Found::File(file), None) if is_closed(&file) => {}
                    _ => return failed(format!("{path} is there already")),
                }
                match starts_again {
                    true => start_over(act, clock),
                    false => Ok(()),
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
                    false => failed(format!("the user {name} was not made as planned")),
                }
            }
            Self::Holds => match act.find(&self.place())? {
                // It may have holds in it by now.
                Found::File(_) => Ok(()),
                Found::Nothing => {
                    let look = act.as_look();
                    let (uid, gid) = (id_of(look, NAME)?, group_id(look, NAME)?);
                    Ok(write_holds(act, book::first(), uid, gid)?)
                }
                _ => failed(format!("{} is no plain file", self.place())),
            },
            Self::Service { name, .. } => {
                act.enable(name, true)?;
                act.run(name, true)?;
                stays_up(act.as_look(), clock, name)
            }
            Self::Packages(packages) => packages.make(act, clock),
            Self::Listing(_) | Self::Installer(_) => {
                failed("this comes from a marketplace".to_owned())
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

    /// Whether an undo would leave this, as far as a look can tell. `fate` says of a path what the
    /// undo has done with it by then.
    pub fn stays(&self, look: &dyn Look, fate: &dyn Fn(&str) -> Fate) -> Option<Stays> {
        let found = match self {
            Self::Directory { path, .. } => match look.about(path) {
                Ok(Some(there)) if there.kind == Kind::Directory => {
                    look.entries(path).map(|names| {
                        let (mut sure, mut untold) = (Vec::new(), Vec::new());
                        for name in names {
                            match fate(&format!("{path}/{name}")) {
                                Fate::Goes => {}
                                Fate::Stays => sure.push(name),
                                Fate::Untold => untold.push(name),
                            }
                        }
                        let is_empty = sure.is_empty() && untold.is_empty();
                        (!is_empty).then_some(Stays::With { sure, untold })
                    })
                }
                Ok(None) => Ok(None),
                Ok(Some(_)) => Ok(Some(Stays::Because(NO_DIRECTORY.to_owned()))),
                Err(error) => Err(error),
            },
            _ => self.is_left(look).map(|why| why.map(Stays::Because)),
        };
        found.unwrap_or_else(|error| Some(Stays::Untold(error.0)))
    }

    /// The file or directory that this is about.
    pub(super) fn path(&self) -> Option<&str> {
        match self {
            Self::Runtime { path, .. }
            | Self::Directory { path, .. }
            | Self::File { path, .. }
            | Self::Key { path, .. } => Some(path),
            _ => None,
        }
    }

    /// The file or directory that an undo takes away, if it does not leave it.
    pub(super) fn takes(&self, look: &dyn Look) -> Option<&str> {
        match self {
            Self::Runtime { path, entry } => {
                let now = configuration(look, path).ok()?;
                let is_all = now
                    .is_none_or(|(text, _)| entry::take_out(&text, entry) == Ok(Without::Nothing));
                is_all.then_some(path)
            }
            _ => self.path(),
        }
    }

    /// Why an undo leaves this, unless it is a directory, which stays with what is in it.
    fn is_left(&self, look: &dyn Look) -> Result<Option<String>, HostError> {
        Ok(match self {
            Self::Runtime { path, entry } => match still_needed(look, path, entry)? {
                Some(why) => Some(why),
                None => match configuration(look, path) {
                    Ok(None) => None,
                    Ok(Some((text, _))) => entry::take_out(&text, entry).err(),
                    Err(error) => Some(unusable(&error)),
                },
            },
            Self::File {
                path, text, before, ..
            } => {
                let is_own = |file: &FileAt| {
                    let old = before.as_ref().map(String::as_bytes);
                    file.bytes == text.as_bytes() || Some(file.bytes.as_slice()) == old
                };
                match look.find(path)? {
                    Found::Nothing => None,
                    Found::File(file) if is_own(&file) => None,
                    _ => Some("it was changed since".to_owned()),
                }
            }
            Self::Key { path, owner, .. } => match look.about(path)? {
                None => None,
                Some(there) if is_key_as_written(look, &there, owner)? => None,
                Some(_) => Some(
                    "it is not as setup wrote it, so hostmux does not delete it. Delete that file \
                     yourself if nothing else needs it"
                        .to_owned(),
                ),
            },
            Self::User {
                name,
                home,
                joins_group,
            } => {
                let own = group(look, name)?;
                if let Some(there) = user(look, name)? {
                    if !is_setups(look, &there, own.as_ref(), home, *joins_group)? {
                        return Ok(Some(NOT_AS_MADE.to_owned()));
                    }
                }
                let is_shared = own.is_some_and(|group| !group.members.is_empty());
                (!*joins_group && is_shared).then(|| {
                    format!(
                        "the user goes, and its group stays, because other users are in it. Take \
                         them out with `gpasswd --delete <user> {name}`"
                    )
                })
            }
            Self::Listing(_) => Some("hostmux ends no listing".to_owned()),
            Self::Packages(_) | Self::Installer(_) => Some(NOT_REMOVED.to_owned()),
            Self::Directory { .. } | Self::Service { .. } | Self::Holds => None,
        })
    }

    /// Undoes the change if it is there.
    ///
    /// # Errors
    ///
    /// It may still be there, in part or whole.
    pub fn undo(&self, act: &dyn Act, clock: &dyn Clock) -> Result<Undone, HostError> {
        match self {
            Self::Runtime { path, entry } => match still_needed(act.as_look(), path, entry)? {
                Some(why) => {
                    act.clear_beside(path)?;
                    Ok(Undone::Left(why))
                }
                None => remove_runtime(act, clock, path, entry),
            },
            Self::Directory { path, .. } => Ok(match act.find(path)? {
                Found::Nothing => Undone::Yes,
                Found::Directory { .. } if act.remove_directory(path)? => Undone::Yes,
                Found::Directory { .. } => Undone::Left(NOT_EMPTY.to_owned()),
                _ => Undone::Left(NO_DIRECTORY.to_owned()),
            }),
            Self::File { path, reload, .. } => {
                if let Some(why) = self.is_left(act.as_look())? {
                    return Ok(Undone::Left(why));
                }
                // Also what a run that was stopped left beside it.
                act.remove_file(path)?;
                if *reload == Reload::Systemd {
                    act.reload(Reload::Systemd)?;
                }
                Ok(Undone::Yes)
            }
            Self::Key { path, .. } => match self.is_left(act.as_look())? {
                None => act.remove_file(path).map(|()| Undone::Yes),
                Some(why) => {
                    // What a run that was stopped left beside it holds the key.
                    act.clear_beside(path)?;
                    Ok(Undone::Left(why))
                }
            },
            Self::User {
                name,
                home,
                joins_group,
            } => {
                if let Some(there) = user(act.as_look(), name)? {
                    let own = group(act.as_look(), name)?;
                    if !is_setups(act.as_look(), &there, own.as_ref(), home, *joins_group)? {
                        return Ok(Undone::Left(NOT_AS_MADE.to_owned()));
                    }
                    if *joins_group && own.is_some_and(|group| group.gid == there.gid) {
                        act.leave_group(name)?;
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
                let was = Service {
                    is_enabled: *was_enabled,
                    is_active: *was_active,
                    ..Service::default()
                };
                go_back(act, name, was).map(|()| Undone::Yes)
            }
            // Nobody has a GPU by now. The host is told that the directory stays.
            Self::Holds => {
                act.clear_beside(&self.place())?;
                Ok(Undone::Yes)
            }
            Self::Listing(_) => Ok(Undone::Left("hostmux ends no listing".to_owned())),
            Self::Packages(_) | Self::Installer(_) => Ok(Undone::Left(NOT_REMOVED.to_owned())),
        }
    }
}

/// Whether what is at a key's place is as setup puts it there: as a whole, with this owner and
/// these rights. One that differs is someone else's, from after a run that was stopped before
/// it wrote its own, or somebody changed it. It is never deleted.
///
/// # Errors
///
/// Fails if the owner cannot be looked up.
pub(crate) fn is_key_as_written(
    look: &dyn Look,
    there: &About,
    owner: &str,
) -> Result<bool, HostError> {
    Ok(there.kind == Kind::File
        && there.mode == 0o600
        && Some(there.uid) == user(look, owner)?.map(|it| it.uid))
}

/// Writes the coordinator's file of holds for this owner, and makes its directory if it is
/// gone. systemd gives the directory the same owner and rights at each start.
///
/// # Errors
///
/// The file is then the old one or the new one.
pub fn write_holds(act: &dyn Act, bytes: Vec<u8>, uid: u32, gid: u32) -> Result<(), HostError> {
    match act.find(STATE_DIRECTORY)? {
        Found::Nothing => act.make_directory(STATE_DIRECTORY, 0o700, uid, gid)?,
        Found::Directory { .. } => {}
        _ => return Err(HostError(format!("{STATE_DIRECTORY} is no directory"))),
    }
    let file = FileAt {
        bytes,
        mode: 0o600,
        uid,
        gid,
    };
    act.write(&Change::Holds.place(), &file)
}

/// A path that nothing but hostmux uses: its directory of settings, what is right
/// in it, or a name beside it that starts with it.
fn is_own_path(path: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    match path.strip_prefix(SETTINGS_DIRECTORY) {
        Some("") => true,
        Some(rest) => {
            let name = rest.strip_prefix(['/', '-']).unwrap_or_default();
            !name.is_empty() && !name.starts_with('.') && name.bytes().all(is_plain)
        }
        None => false,
    }
}

/// Gives a service back as it was: whether it starts with the machine, and that it
/// does not run if it did not. One that systemd was starting again and again is
/// left to it.
fn go_back(act: &dyn Act, name: &str, was: Service) -> Result<(), HostError> {
    let is = act.service(name)?;
    let is_to_stop = !was.is_active && !was.is_changing;
    // Before it is stopped: a coordinator that is stopped for nothing protects nobody.
    if is.is_enabled && !was.is_enabled && lacks_its_unit(act.as_look(), name) {
        return Err(HostError(without_its_unit(act.as_look())));
    }
    // One that is starting or failing is not active, and is stopped too. One whose
    // file is gone is not known, and can run all the same.
    if is_to_stop && (is.is_known || is.is_active) {
        act.run(name, false)?;
    }
    if is.is_enabled && !was.is_enabled {
        act.enable(name, false)?;
    }
    if is_to_stop && act.service(name)?.is_active {
        return Err(HostError(format!("the service {name} still runs")));
    }
    Ok(())
}

/// Why the coordinator's service cannot be undone without its file. systemd refuses to disable it
/// then, and leaves its link there. A repair does not put the file there under a coordinator that
/// runs and would not start again, so it takes a stop first.
pub(super) fn without_its_unit(look: &dyn Look) -> String {
    // A repair goes by the settings.
    let (again, held_back) = match look.about(SETTINGS) {
        Ok(None) => ("setup", ""),
        _ => (
            "repair",
            " If it holds that back, stop the coordinator with `systemctl stop hostmux` once \
             nobody has a GPU, and repair again.",
        ),
    };
    format!(
        "the file of the service {NAME}, {UNIT}, is gone, and systemd does not take the service \
         back without it. `sudo hostmux {again}` puts the file there again.{held_back} Then \
         uninstall again"
    )
}

/// Whether the file of the coordinator's service is gone.
fn lacks_its_unit(look: &dyn Look, name: &str) -> bool {
    name == NAME && look.about(UNIT) == Ok(None)
}

/// Has a coordinator that runs start again, and returns once it stays up. What it
/// reads only at its start is new to it then: its settings and its keys.
pub(super) fn start_over(act: &dyn Act, clock: &dyn Clock) -> Result<(), Miss> {
    let was_up = act.service(NAME)?.is_active;
    read_again(act)?;
    match was_up {
        true => stays_up(act.as_look(), clock, NAME),
        false => Ok(()),
    }
}

/// Starts a service that ran before and that systemd has given up or someone has
/// stopped meanwhile. It is looked at afterwards, so an error says nothing more.
pub(super) fn start_again(act: &dyn Act, name: &str) {
    if act
        .service(name)
        .is_ok_and(|is| !is.is_active && !is.is_changing)
    {
        let _ = act.run(name, true);
    }
}

/// Returns once a service was found running several times in a row.
///
/// # Errors
///
/// [`Miss::Failed`] says that it does not stay up. Every look was answered then. If one was
/// not, it may run as well as not, which is [`Miss::Unseen`].
pub fn stays_up(look: &dyn Look, clock: &dyn Clock, name: &str) -> Result<(), Miss> {
    let (mut steady, mut unanswered) = (0, 0);
    let mut last = None;
    for _ in 0..LOOKS {
        clock.sleep(Duration::from_secs(1));
        match look.service(name) {
            Ok(service) if service.is_active => steady += 1,
            Ok(_) => steady = 0,
            Err(error) => {
                (steady, unanswered) = (0, unanswered + 1);
                last = Some(error);
            }
        }
        if steady == STEADY {
            return Ok(());
        }
        // Each can take as long as a command may.
        if unanswered == UNANSWERED {
            break;
        }
    }
    Err(match last {
        Some(error) => Miss::Unseen(HostError(format!(
            "whether the service {name} stays up cannot be told: {error}"
        ))),
        None => Miss::Failed(HostError(format!(
            "the service {name} was started and does not stay up. `journalctl -u {name}` says why"
        ))),
    })
}

/// Has a coordinator that runs start again. Whoever calls this has asked [`ComesUp`]
/// before.
fn read_again(act: &dyn Act) -> Result<(), HostError> {
    let is = act.service(NAME)?;
    if is.is_active || is.is_changing {
        act.reload(Reload::Coordinator)?;
    }
    Ok(())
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

/// Whether a user that is there is as setup makes it.
fn is_setups(
    look: &dyn Look,
    there: &User,
    own: Option<&Group>,
    home: &str,
    joins_group: bool,
) -> Result<bool, HostError> {
    let is_in_own = own.is_some_and(|group| group.gid == there.gid);
    let has_left =
        joins_group && group(look, "nogroup")?.is_some_and(|group| group.gid == there.gid);
    // One that was made in part has no group yet, and one that is half undone has left it.
    Ok(is_locked(there) && there.home == home && (is_in_own || own.is_none() || has_left))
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
            "Docker was told to read its configuration again and does not list {}. If it refused \
             something in the file, `journalctl -u docker` says what",
            entry.name
        ))
    }))
}

/// Why Docker has to keep a runtime. It looks a container's runtime up by its name
/// each time it starts it, so one that was made with a runtime that is gone never
/// starts again, and that may be a renter's.
fn still_needed(look: &dyn Look, path: &str, entry: &Entry) -> Result<Option<String>, HostError> {
    let is_there = configuration(look, path).is_ok_and(|now| {
        let text = now.as_ref().map(|now| now.0.as_str());
        entry::standing(text, &entry.name, &entry.program) == Ok(Standing::There)
    });
    let docker = look.service("docker")?;
    if !is_there {
        return Ok(None);
    }
    if !docker.is_known {
        return Ok(None);
    }
    if !docker.is_active {
        return Ok(Some(
            "Docker does not run, so whether a container needs it cannot be told. Start Docker, \
             with `systemctl start docker`"
                .to_owned(),
        ));
    }
    let containers: Vec<String> = look.containers_of(&entry.name)?.into_iter().collect();
    Ok((!containers.is_empty()).then(|| {
        format!(
            "Docker cannot start a container again without the runtime it was made with, and these \
             were made with this one: {}. Once nobody needs them, remove them, with `docker rm`",
            containers.join(", ")
        )
    }))
}

/// Why the entry stays in a configuration that is not even read, with the way on.
fn unusable(error: &HostError) -> String {
    format!(
        "{error}. Put a plain text file with the same content in its place, and uninstall again"
    )
}

fn remove_runtime(
    act: &dyn Act,
    clock: &dyn Clock,
    path: &str,
    entry: &Entry,
) -> Result<Undone, HostError> {
    // It would hold a copy of a file that is not hostmux's.
    act.clear_beside(path)?;
    let now = match configuration(act.as_look(), path) {
        Ok(now) => now,
        Err(error) => return Ok(Undone::Left(unusable(&error))),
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
    if !act.service("docker")?.is_active {
        return Ok(Undone::Yes);
    }
    act.reload(Reload::Docker)?;
    let now = configuration(act.as_look(), path).ok().flatten();
    if !now.is_some_and(|(text, _)| entry::has_table(&text)) {
        // Docker keeps the runtimes that it has when its file names none.
        return Ok(Undone::Yes);
    }
    // It reads the file a moment later. That it still has the name is no reason to
    // stop: nothing uses it, and it goes when Docker starts again.
    for _ in 0..LOOKS {
        match act.docker_runtimes() {
            Ok(runtimes) if runtimes.contains(&entry.name) => clock.sleep(Duration::from_secs(1)),
            _ => break,
        }
    }
    Ok(Undone::Yes)
}
