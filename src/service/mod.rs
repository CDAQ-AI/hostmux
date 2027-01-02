//! The service that the system starts: the coordinator and its local
//! interface, from one settings file.

pub mod alerts;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::adapter::{self, Adapter, Options};
use crate::clock::SystemClock;
use crate::coordinator::book::{Directory, Storage, StorageError};
use crate::coordinator::drift::{Check, Finding};
use crate::coordinator::{Alerts, Caller, Coordinator, Parts, Priority, TICK};
use crate::digest::sha256;
use crate::engine::host::Look;
use crate::local::{self, Limits, Server};
use crate::machine::{RealMachine, SystemExec};
use crate::names::{MachineId, MachineKind, Marketplace, REHEARSAL_HOLDER};
use crate::threads;
#[cfg(feature = "usage")]
use crate::usage::Usage;

/// Where the settings are, unless the command line says otherwise.
pub const SETTINGS: &str = "/etc/hostmux/coordinator.json";
/// Where the state is kept, unless the settings say otherwise.
pub const STATE_DIRECTORY: &str = "/var/lib/hostmux";
/// Where the local interface is, unless the settings say otherwise.
pub const SOCKET: &str = "/run/hostmux/hostmux.sock";

/// How often it is looked whether a marketplace is due to be asked for earnings.
#[cfg(feature = "usage")]
const EARNINGS_LOOK: std::time::Duration = std::time::Duration::from_secs(60);

/// The version of the settings' format.
const FORMAT: u32 = 1;

/// Why the service did not start.
#[derive(Debug)]
pub enum StartError {
    /// The settings cannot be read or do not make sense.
    Settings(PathBuf, String),
    /// The settings need something that this build was made without.
    NotInThisBuild(String),
    /// The state directory cannot be used.
    Storage(StorageError),
    /// The socket cannot be made.
    Socket(PathBuf, io::Error),
    /// The system gives it no thread.
    Thread(io::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(path, why) => write!(f, "{}: {why}", path.display()),
            Self::NotInThisBuild(what) => write!(f, "this build has no {what}"),
            Self::Storage(error) => error.fmt(f),
            // As with the rest of the settings, what they hold is not repeated.
            Self::Socket(_, error) => {
                write!(f, "the socket that `socket` names cannot be made: {error}")
            }
            Self::Thread(error) => write!(f, "no thread can be started: {error}"),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            Self::Socket(_, error) | Self::Thread(error) => Some(error),
            Self::Settings(..) | Self::NotInThisBuild(_) => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    format: u32,
    #[serde(default)]
    priority: PrioritySetting,
    #[serde(default)]
    cooperating: Vec<Cooperating>,
    #[serde(default)]
    watched: Vec<Watched>,
    #[serde(default)]
    checks: Vec<CheckSetting>,
    state_directory: Option<PathBuf>,
    socket: Option<PathBuf>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PrioritySetting {
    #[default]
    NeverDisplace,
    OnDemandFirst,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cooperating {
    marketplace: Marketplace,
    /// The system user that its agent runs as.
    uid: u32,
}

/// A step that setup applied and that the coordinator looks at again every few minutes.
/// Setup writes them, because the coordinator cannot read setup's own record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckSetting {
    /// The step's name.
    pub step: String,
    /// The marketplaces that need it. With none named, every one does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marketplaces: Vec<String>,
}

/// The checks that some settings name.
///
/// # Errors
///
/// Says that they cannot be understood, and not what they hold.
pub fn checks(settings: &[u8]) -> Result<Vec<CheckSetting>, String> {
    #[derive(Deserialize)]
    struct Checks {
        #[serde(default)]
        checks: Vec<CheckSetting>,
    }
    let settings: Checks = serde_json::from_slice(settings).map_err(|error| complaint(&error))?;
    Ok(settings.checks)
}

/// A watched marketplace: its name, or its name with what its adapter needs.
struct Watched(Marketplace, Options);

/// What is wrong with the settings, and where. It repeats neither what they hold
/// nor a field that is not known: either may be a key that was put in the wrong
/// place.
fn complaint(error: &serde_json::Error) -> String {
    let text = error.to_string();
    // As in "unknown field `...`, expected ..." and "invalid type: ..., expected ...".
    match text.rsplit_once(", expected ") {
        Some((found, expected)) => {
            let what = found.split([':', '`']).next().unwrap_or_default();
            format!("{}, expected {expected}", what.trim_end())
        }
        None => text,
    }
}

/// Says which field is wrong, and not what it holds, as [`complaint`] does.
impl<'de> Deserialize<'de> for Watched {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = match Value::deserialize(deserializer)? {
            name @ Value::String(_) => {
                let name = serde_json::from_value(name).map_err(D::Error::custom)?;
                return Ok(Self(name, Options::default()));
            }
            Value::Object(fields) => fields,
            _ => {
                return Err(D::Error::custom(
                    "an entry of `watched` is neither a name nor an object",
                ));
            }
        };
        let wrong = |field: &str, what: &str| {
            D::Error::custom(format!("`{field}` in an entry of `watched` is not {what}"))
        };
        let (mut marketplace, mut options) = (None, Options::default());
        let mut machine = None;
        for (field, value) in fields {
            match field.as_str() {
                "marketplace" => {
                    let name = serde_json::from_value(value);
                    marketplace =
                        Some(name.map_err(|_| wrong("marketplace", "a marketplace's name"))?);
                }
                "machine" => {
                    machine = Some(serde_json::from_value::<MachineId>(value).ok());
                }
                "key_file" => {
                    let path = value.as_str().map(PathBuf::from);
                    let path = path.filter(|path| path.is_absolute());
                    let what = "the absolute path of a file, which holds the key";
                    options.key_file = Some(path.ok_or_else(|| wrong("key_file", what))?);
                }
                #[cfg(feature = "usage")]
                "earnings" => {
                    let is_on = value.as_bool();
                    options.earnings =
                        is_on.ok_or_else(|| wrong("earnings", "`true` or `false`"))?;
                }
                _ => {
                    return Err(D::Error::custom(if cfg!(feature = "usage") {
                        "unknown field in an entry of `watched`, which has `marketplace`, \
                         `machine`, `key_file` and `earnings`"
                    } else {
                        "unknown field in an entry of `watched`, which has `marketplace`, \
                         `machine` and `key_file`"
                    }));
                }
            }
        }
        let marketplace: Marketplace = marketplace
            .ok_or_else(|| D::Error::custom("an entry of `watched` has no `marketplace`"))?;
        if let Some(machine) = machine {
            let kind = adapter::machine_kind(marketplace.as_str());
            let what = match kind {
                MachineKind::Number => "a whole number",
                MachineKind::Node => "the marketplace's ID for a machine, a UUID in lowercase",
            };
            let machine = machine.filter(|machine| kind.has(machine));
            options.machine = Some(machine.ok_or_else(|| wrong("machine", what))?);
        }
        Ok(Self(marketplace, options))
    }
}

struct Settings<A = Arc<dyn Adapter>> {
    priority: Priority,
    callers: BTreeMap<u32, Caller>,
    cooperating: Vec<Marketplace>,
    adapters: Vec<A>,
    checks: Vec<(String, BTreeSet<Marketplace>)>,
    state_directory: PathBuf,
    socket: PathBuf,
    /// The digest of the text that all of this was read from.
    digest: String,
}

/// What is wrong with the settings, before the file's name is added.
#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Wrong(String),
    NotBuilt(String),
}

/// One marketplace in the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    /// Its short name.
    pub name: String,
    /// The coordinator watches it, and blocks GPUs on it.
    pub is_watched: bool,
    /// Its entry, as it is there.
    pub entry: Value,
}

/// The marketplaces that some settings name.
///
/// # Errors
///
/// Says what is wrong with the settings, and not what they hold.
pub fn entries(settings: &[u8]) -> Result<Vec<Named>, String> {
    let settings: Value = serde_json::from_slice(settings)
        .map_err(|error| format!("they are damaged, at line {}", error.line()))?;
    let mut entries = Vec::new();
    for list in ["cooperating", "watched"] {
        for entry in settings
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = entry
                .as_str()
                .or_else(|| entry.get("marketplace")?.as_str());
            // It may be anything, a key included.
            let name = name.filter(|name| Marketplace::try_from(*name).is_ok());
            let name = name.ok_or_else(|| format!("an entry of `{list}` names no marketplace"))?;
            entries.push(Named {
                name: name.to_owned(),
                is_watched: list == "watched",
                entry: entry.clone(),
            });
        }
    }
    Ok(entries)
}

/// Where a coordinator with these settings answers. If they cannot be read, where one with
/// setup's does.
#[must_use]
pub fn socket(settings: &[u8]) -> String {
    let settings: Value = serde_json::from_slice(settings).unwrap_or_default();
    settings["socket"].as_str().unwrap_or(SOCKET).to_owned()
}

/// Whether the service would start with these settings, for the tests of what
/// writes them.
#[cfg(test)]
pub(crate) fn check_settings(text: &str) -> Result<(), String> {
    read_settings(text).map(drop).map_err(|fault| match fault {
        Fault::Wrong(why) | Fault::NotBuilt(why) => why,
    })
}

fn read_settings(text: &str) -> Result<Settings, Fault> {
    read_settings_with(text, &|name, options| {
        adapter::find(name, options).map(|adapter| adapter.map(Arc::from))
    })
}

/// What a start would make of some settings.
pub(crate) struct WouldRead {
    /// Where the holds are.
    pub(crate) state_directory: PathBuf,
    /// Where the local interface would be.
    pub(crate) socket: PathBuf,
    /// The steps that are looked at again.
    pub(crate) steps: Vec<String>,
}

/// Whether the service would start with these settings. `adapter` says of a watched
/// marketplace whether its settings are of use. It is `None` for one that this build does not
/// have. Nothing else is read.
///
/// # Errors
///
/// Says what is wrong with the settings, and not what they hold.
pub(crate) fn would_read(text: &str, adapter: MakesAdapter<'_, ()>) -> Result<WouldRead, String> {
    let settings = read_settings_with(text, adapter).map_err(|fault| match fault {
        Fault::Wrong(why) => why,
        Fault::NotBuilt(what) => {
            format!(
                "this build of hostmux has no {what}. Use the one that this machine was set up with"
            )
        }
    })?;
    Ok(WouldRead {
        state_directory: settings.state_directory,
        socket: settings.socket,
        steps: settings.checks.into_iter().map(|(step, _)| step).collect(),
    })
}

/// Makes the adapter of a watched marketplace. `None` if this build has none.
pub(crate) type MakesAdapter<'a, A> =
    &'a dyn Fn(&Marketplace, &Options) -> Option<Result<A, String>>;

fn read_settings_with<A>(text: &str, make: MakesAdapter<'_, A>) -> Result<Settings<A>, Fault> {
    let file: SettingsFile =
        serde_json::from_str(text).map_err(|error| Fault::Wrong(complaint(&error)))?;
    if file.format != FORMAT {
        return Err(Fault::Wrong(format!(
            "it has format {} and this build reads format {FORMAT}",
            file.format
        )));
    }
    let priority = match file.priority {
        PrioritySetting::NeverDisplace => Priority::NeverDisplace,
        #[cfg(feature = "priority")]
        PrioritySetting::OnDemandFirst => Priority::OnDemandFirst,
        #[cfg(not(feature = "priority"))]
        PrioritySetting::OnDemandFirst => {
            return Err(Fault::NotBuilt("option to displace a renter".to_owned()));
        }
    };

    let mut names = BTreeSet::new();
    let cooperating: Vec<Marketplace> = file
        .cooperating
        .iter()
        .map(|entry| entry.marketplace.clone())
        .collect();
    let mut watched: Vec<(Marketplace, Options)> =
        file.watched.into_iter().map(|it| (it.0, it.1)).collect();
    for name in cooperating
        .iter()
        .chain(watched.iter().map(|(name, _)| name))
    {
        if name.as_str() == REHEARSAL_HOLDER {
            return Err(Fault::Wrong(format!("no marketplace is called {name}")));
        }
        if !names.insert(name) {
            return Err(Fault::Wrong(
                "`cooperating` and `watched` have a marketplace that is named twice".to_owned(),
            ));
        }
    }
    let mut checks = Vec::new();
    for check in file.checks {
        let named = check.marketplaces.iter().map(|name| {
            let name = Marketplace::try_from(name.as_str()).ok();
            name.filter(|name| names.contains(name))
        });
        let serves: Option<BTreeSet<Marketplace>> = match check.marketplaces.is_empty() {
            true => Some(names.iter().map(|name| (*name).clone()).collect()),
            false => named.collect(),
        };
        // Neither is repeated: each may be a key that was put in the wrong place.
        let serves = serves.ok_or_else(|| {
            Fault::Wrong(
                "an entry of `checks` names a marketplace that is neither in `cooperating` nor in \
                 `watched`"
                    .to_owned(),
            )
        })?;
        let is_name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let is_twice = checks.iter().any(|(step, _)| *step == check.step);
        if check.step.is_empty() || check.step.len() > 64 || !check.step.chars().all(is_name) {
            return Err(Fault::Wrong(
                "an entry of `checks` has a `step` that is no step's name".to_owned(),
            ));
        }
        if is_twice {
            return Err(Fault::Wrong(
                "`checks` has a step that is named twice".to_owned(),
            ));
        }
        checks.push((check.step, serves));
    }
    for (field, path) in [
        ("state_directory", &file.state_directory),
        ("socket", &file.socket),
    ] {
        if path.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(Fault::Wrong(format!("`{field}` is not an absolute path")));
        }
    }
    let mut callers = BTreeMap::from([(0, Caller::Host)]);
    for entry in file.cooperating {
        let caller = Caller::Marketplace(entry.marketplace);
        if callers.insert(entry.uid, caller).is_some() {
            return Err(Fault::Wrong(format!(
                "each marketplace needs a system user of its own that is not root, and {} is not",
                entry.uid
            )));
        }
    }
    let state_directory = file
        .state_directory
        .unwrap_or_else(|| STATE_DIRECTORY.into());
    let is_alone = watched.len() == 1;
    for (_, options) in &mut watched {
        options.is_alone = is_alone;
        options.state_directory = Some(state_directory.clone());
    }
    let adapters = watched
        .iter()
        .zip(1..)
        .map(|((name, options), number)| {
            let missing = || {
                let mut known = adapter::DESTINATIONS.iter();
                Fault::NotBuilt(match known.find(|(known, _)| *known == name.as_str()) {
                    Some((known, _)) => format!("adapter for {known}"),
                    None => format!("adapter for the marketplace in entry {number} of `watched`"),
                })
            };
            make(name, options)
                .ok_or_else(missing)?
                .map_err(|why| Fault::Wrong(format!("{name}: {why}")))
        })
        .collect::<Result<_, _>>()?;
    Ok(Settings {
        priority,
        callers,
        cooperating,
        adapters,
        checks,
        state_directory,
        socket: file.socket.unwrap_or_else(|| SOCKET.into()),
        digest: sha256(text.as_bytes()),
    })
}

/// A step that this build knows how to look at.
pub struct Known {
    /// What the step does.
    pub says: String,
    /// The command that puts it right.
    pub fix: String,
    /// Looks at it.
    pub probe: Box<dyn Fn() -> Finding + Send + Sync>,
}

/// The checks of the settings. One of a step that this build does not know cannot be told.
fn known_checks(
    checks: Vec<(String, BTreeSet<Marketplace>)>,
    known: &dyn Fn(&str) -> Option<Known>,
) -> Vec<Check> {
    let checks = checks.into_iter().map(|(step, serves)| {
        let known = known(&step).unwrap_or_else(|| Known {
            says: "A step that this build of hostmux does not know".to_owned(),
            fix: "hostmux setup".to_owned(),
            probe: Box::new(|| {
                Finding::Unclear("this build of hostmux does not know the step".to_owned())
            }),
        });
        Check {
            step,
            says: known.says,
            serves,
            fix: known.fix,
            probe: known.probe,
        }
    });
    checks.collect()
}

/// What the coordinator works with, by its settings.
fn parts(
    settings: Settings,
    checks: Vec<Check>,
    storage: Box<dyn Storage>,
    alerts: Arc<dyn Alerts>,
) -> Parts {
    Parts {
        machine: Arc::new(RealMachine::<SystemExec>::default()),
        adapters: settings.adapters,
        cooperating: settings.cooperating,
        clock: Arc::new(SystemClock::default()),
        storage,
        alerts,
        priority: settings.priority,
        checks,
        settings_digest: Some(settings.digest),
    }
}

/// Runs the coordinator. It returns only if it cannot start.
///
/// Stopping it needs no care: whatever it was doing is put right from its
/// directory at the next start, and until then it grants nothing.
///
/// `known` gives the way to look at each step that the settings name, and `look` reads the
/// host's own file about alerts.
///
/// # Errors
///
/// Says why it did not start. Nothing was blocked or unblocked.
pub fn run(
    settings: &Path,
    look: Box<dyn Look>,
    known: &dyn Fn(&str) -> Option<Known>,
) -> Result<Infallible, StartError> {
    let wrong = |why: String| StartError::Settings(settings.to_owned(), why);
    let text = fs::read_to_string(settings).map_err(|error| wrong(error.to_string()))?;
    let alerts_file = std::path::absolute(settings).map_err(|error| wrong(error.to_string()))?;
    let alerts_file = alerts_file.with_file_name(alerts::FILE);
    let alerts_file = alerts_file.to_string_lossy().into_owned();
    let mut settings = read_settings(&text).map_err(|fault| match fault {
        Fault::Wrong(why) => wrong(why),
        Fault::NotBuilt(what) => StartError::NotInThisBuild(what),
    })?;

    let checks = known_checks(mem::take(&mut settings.checks), known);

    // The directory comes first: its lock is what keeps a second coordinator
    // from taking this one's socket.
    let (directory, book) =
        Directory::open(&settings.state_directory).map_err(StartError::Storage)?;
    let listener = local::bind(&settings.socket)
        .map_err(|error| StartError::Socket(settings.socket.clone(), error))?;
    let teller = alerts::Teller::new(look, alerts_file).map_err(StartError::Thread)?;
    let callers = mem::take(&mut settings.callers);
    #[cfg(feature = "usage")]
    let state_directory = settings.state_directory.clone();
    let parts = parts(settings, checks, Box::new(directory), Arc::new(teller));
    // A caller that connects now waits until the holds have been compared with
    // what is there.
    #[cfg(feature = "usage")]
    let coordinator = {
        let readers = parts.adapters.iter().filter_map(|it| it.earnings());
        let usage = Usage::new(&state_directory, parts.clock.clone(), readers.collect());
        if usage.has_earnings() {
            let usage = Arc::clone(&usage);
            // A marketplace may take its time, and no hold waits for what was earned.
            threads::start("earnings", move || {
                loop {
                    usage.look_at_earnings();
                    thread::sleep(EARNINGS_LOOK);
                }
            })
            .map_err(StartError::Thread)?;
        }
        Coordinator::start_recording(parts, book, usage)
    };
    #[cfg(not(feature = "usage"))]
    let coordinator = Coordinator::start(parts, book);
    let coordinator = Arc::new(coordinator);
    let server = Server::new(Arc::clone(&coordinator), callers, Limits::default());
    threads::start("callers", move || server.serve(&listener)).map_err(StartError::Thread)?;
    // On a thread of their own: a look can take as long as Docker does, and no hold waits for
    // one.
    let checked = Arc::clone(&coordinator);
    threads::start("checks", move || {
        loop {
            let pause = checked.check();
            thread::sleep(pause);
        }
    })
    .map_err(StartError::Thread)?;
    loop {
        thread::sleep(TICK);
        coordinator.tick();
    }
}
