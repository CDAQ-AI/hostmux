//! The service that the system starts: the coordinator and its local
//! interface, from one settings file.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use crate::adapter::{self, Adapter};
use crate::clock::SystemClock;
use crate::coordinator::book::{Directory, StorageError};
use crate::coordinator::{Alert, Alerts, Caller, Coordinator, Parts, Priority};
use crate::local::{self, Limits, Server};
use crate::machine::{RealMachine, SystemExec};
use crate::names::{Marketplace, REHEARSAL_HOLDER};

/// Where the settings are, unless the command line says otherwise.
pub const SETTINGS: &str = "/etc/hostmux/coordinator.json";
/// Where the state is kept, unless the settings say otherwise.
pub const STATE_DIRECTORY: &str = "/var/lib/hostmux";
/// Where the local interface is, unless the settings say otherwise.
pub const SOCKET: &str = "/run/hostmux/hostmux.sock";

/// How often the machine and the marketplaces are looked at.
const TICK: Duration = Duration::from_secs(5);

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
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(path, why) => write!(f, "{}: {why}", path.display()),
            Self::NotInThisBuild(what) => write!(f, "this build has no {what}"),
            Self::Storage(error) => error.fmt(f),
            Self::Socket(path, error) => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            Self::Socket(_, error) => Some(error),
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
    watched: Vec<Marketplace>,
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

struct Settings {
    priority: Priority,
    callers: BTreeMap<u32, Caller>,
    cooperating: Vec<Marketplace>,
    adapters: Vec<Arc<dyn Adapter>>,
    state_directory: PathBuf,
    socket: PathBuf,
}

/// What is wrong with the settings, before the file's name is added.
#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Wrong(String),
    NotBuilt(String),
}

fn read_settings(text: &str) -> Result<Settings, Fault> {
    let file: SettingsFile =
        serde_json::from_str(text).map_err(|error| Fault::Wrong(error.to_string()))?;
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
    for name in cooperating.iter().chain(&file.watched) {
        if name.as_str() == REHEARSAL_HOLDER {
            return Err(Fault::Wrong(format!("no marketplace is called {name}")));
        }
        if !names.insert(name) {
            return Err(Fault::Wrong(format!("{name} is named twice")));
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
    let adapters = file
        .watched
        .iter()
        .map(|name| {
            adapter::find(name)
                .map(Arc::from)
                .ok_or_else(|| Fault::NotBuilt(format!("adapter for {name}")))
        })
        .collect::<Result<_, _>>()?;
    Ok(Settings {
        priority,
        callers,
        cooperating,
        adapters,
        state_directory: file
            .state_directory
            .unwrap_or_else(|| STATE_DIRECTORY.into()),
        socket: file.socket.unwrap_or_else(|| SOCKET.into()),
    })
}

/// Writes alerts to the error stream, which the system keeps as the service's
/// log.
struct Log;

impl Alerts for Log {
    fn raise(&self, alert: &Alert) {
        // A log that cannot be written must not stop the coordinator.
        let _ = writeln!(io::stderr(), "hostmux: {alert}");
    }
}

/// Runs the coordinator. It returns only if it cannot start.
///
/// Stopping it needs no care: whatever it was doing is put right from its
/// directory at the next start, and until then it grants nothing.
///
/// # Errors
///
/// Says why it did not start. Nothing was blocked or unblocked.
pub fn run(settings: &Path) -> Result<Infallible, StartError> {
    let wrong = |why: String| StartError::Settings(settings.to_owned(), why);
    let text = fs::read_to_string(settings).map_err(|error| wrong(error.to_string()))?;
    let settings = read_settings(&text).map_err(|fault| match fault {
        Fault::Wrong(why) => wrong(why),
        Fault::NotBuilt(what) => StartError::NotInThisBuild(what),
    })?;

    // The directory comes first: its lock is what keeps a second coordinator
    // from taking this one's socket.
    let (directory, book) =
        Directory::open(&settings.state_directory).map_err(StartError::Storage)?;
    let listener = local::bind(&settings.socket)
        .map_err(|error| StartError::Socket(settings.socket, error))?;
    let parts = Parts {
        machine: Arc::new(RealMachine::<SystemExec>::default()),
        adapters: settings.adapters,
        cooperating: settings.cooperating,
        clock: Arc::new(SystemClock::default()),
        storage: Box::new(directory),
        alerts: Arc::new(Log),
        priority: settings.priority,
    };
    // A caller that connects now waits until the holds have been compared with
    // what is there.
    let coordinator = Arc::new(Coordinator::start(parts, book));
    let server = Server::new(
        Arc::clone(&coordinator),
        settings.callers,
        Limits::default(),
    );
    thread::spawn(move || server.serve(&listener));
    loop {
        thread::sleep(TICK);
        coordinator.tick();
    }
}
