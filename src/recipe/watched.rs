//! What the recipes of marketplaces that hostmux watches from outside have in common: the key that
//! the coordinator keeps, and their entry in its settings. It names no marketplace.

use serde_json::Value;
#[cfg(feature = "usage")]
use serde_json::json;

use crate::engine::change::NAME as USER;
use crate::engine::host::{Found, HostError, Kind, Look, user};
use crate::engine::record::{Left, Record};
use crate::engine::{Phase, Probe, Step};
use crate::machine::{Inventory, Machine, MachineError, Reading};
use crate::names::MachineId;
use crate::recipe::SETUP_AGAIN;
use crate::recipe::start::SETTINGS_ANEW;
use crate::secret::Secret;
use crate::service;

/// Setup reads this machine by itself, and asks the adapter for nothing that has
/// to do with it.
pub(super) struct NoMachine;

impl Machine for NoMachine {
    fn read(&self) -> Result<Reading, MachineError> {
        Err(MachineError("setup does not read it here".to_owned()))
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        Err(MachineError("setup does not read them here".to_owned()))
    }
}

/// Why something about a marketplace cannot be done or told.
pub(super) enum Trouble {
    /// The host has to do something.
    Blocked(String),
    /// The key is refused, or can do too much or too little: another one is needed.
    Key(String),
    /// Nobody can tell now.
    Unknown(String),
}

impl From<Trouble> for Probe {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Blocked(why) | Trouble::Key(why) => Self::Blocked(why),
            Trouble::Unknown(why) => Self::Unknown(why),
        }
    }
}

impl From<HostError> for Trouble {
    fn from(error: HostError) -> Self {
        Self::Unknown(error.0)
    }
}

impl Trouble {
    pub(super) fn why(self) -> String {
        match self {
            Self::Blocked(why) | Self::Key(why) | Self::Unknown(why) => why,
        }
    }
}

/// Something that the host has to do.
pub(super) fn blocked<T>(why: impl Into<String>) -> Result<T, Trouble> {
    Err(Trouble::Blocked(why.into()))
}

/// Why a marketplace cannot be asked. What the host does then depends on what they are about to do.
const NO_KEY_FILE: &str = "the file with the coordinator's key is not there";

/// The same for a host who goes on with that marketplace, with what puts it right. Whoever removes
/// it is told something else, where that is said. `not_in_settings` is what its recipe says if the
/// settings do not give what it needs.
pub(super) fn with_way_on(trouble: Trouble, not_in_settings: &str) -> Trouble {
    match trouble {
        Trouble::Blocked(why) if why == NO_KEY_FILE => {
            Trouble::Blocked(format!("{why}. Run `{SETUP_AGAIN}` again, with the key"))
        }
        Trouble::Blocked(why) if why == not_in_settings => Trouble::Blocked(format!(
            "{why}. They are in {}. {SETTINGS_ANEW}",
            service::SETTINGS
        )),
        other => other,
    }
}

/// What the coordinator's settings say of this marketplace: as they are now, or as setup wrote
/// them if they are gone. Its blocks do not go with the file.
pub(super) fn setting_now(
    look: &dyn Look,
    record: &Record,
    name: &str,
) -> Result<Option<Value>, Trouble> {
    let entries = match look.find(service::SETTINGS)? {
        // One that cannot be understood is not setup's, and its own step says so.
        Found::File(file) => service::entries(&file.bytes),
        Found::Nothing => {
            let text = record.settled_text(service::SETTINGS);
            service::entries(text.unwrap_or("{}").as_bytes())
        }
        _ => return Ok(None),
    };
    let mut entries = entries.unwrap_or_default().into_iter();
    Ok(entries.find(|it| it.name == name).map(|it| it.entry))
}

/// Whether the coordinator's settings have it read the host's earnings there.
#[cfg(feature = "usage")]
pub(super) fn reads_earnings(look: &dyn Look, name: &str) -> bool {
    let record = Record::read(look).unwrap_or_default();
    let entry = setting_now(look, &record, name).ok().flatten();
    entry.is_some_and(|entry| entry["earnings"] == json!(true))
}

/// Setup's own key file, if it is there. An error if what is there is no use.
pub(super) fn key_there(
    look: &dyn Look,
    record: &Record,
    file: &str,
) -> Result<Option<Secret>, Trouble> {
    match look.about(file)? {
        None => return Ok(None),
        Some(_) if !record.has_key_at(file) => {
            return blocked(format!(
                "{file} is there, and setup did not write it. Move it away if nothing needs it"
            ));
        }
        Some(it) => {
            let owner = user(look, USER)?.map(|user| user.uid);
            if it.kind != Kind::File || it.mode & 0o077 != 0 || Some(it.uid) != owner {
                return blocked(format!(
                    "{file} is not as setup wrote it. The coordinator needs it as a file that \
                     belongs to {USER} and that nobody else can read. Remove it and run setup again"
                ));
            }
        }
    }
    read_key(look, file).map(Some)
}

/// Whether the coordinator's key is still as setup wrote it, by the file alone. What the
/// key can do is the marketplace's to say, and it is not asked. Setup is what writes it again: it
/// needs the key, and asks what it can do.
pub(super) fn still_there(look: &dyn Look, file: &str) -> Result<Probe, Trouble> {
    let again = "Run `hostmux setup` again, with the key";
    let Some(it) = look.about(file)? else {
        return blocked(format!("{file} is not there. {again}"));
    };
    let owner = user(look, USER)?.map(|user| user.uid);
    if owner.is_none() && it.kind == Kind::File && it.mode & 0o077 == 0 {
        // Nobody else has seen it.
        return blocked(format!(
            "the user {USER}, whom {file} belongs to, is not there. `hostmux repair` makes the \
             user, and says then whether the file has to be written again"
        ));
    }
    if it.kind != Kind::File || it.mode & 0o077 != 0 || Some(it.uid) != owner {
        return blocked(format!(
            "{file} is not as setup wrote it, as a file that belongs to {USER} and that nobody \
             else can read. Others may have the key: make a new one, remove the file, and run \
             `hostmux setup` again with it"
        ));
    }
    read_key(look, file)?;
    Ok(Probe::Satisfied)
}

/// Reads a key's file. What it holds is in no message.
pub(super) fn read_key(look: &dyn Look, path: &str) -> Result<Secret, Trouble> {
    let text = match look.find(path)? {
        Found::File(file) => String::from_utf8(file.bytes).unwrap_or_default(),
        _ => return blocked(NO_KEY_FILE),
    };
    Secret::new(&text)
        .map_err(|why| Trouble::Blocked(format!("the file with the coordinator's key: {why}")))
}

/// Where the coordinator keeps a file of this name.
#[cfg(any(feature = "clore", feature = "lium"))]
pub(super) fn kept_at(look: &dyn Look, file: &str) -> Result<String, Trouble> {
    let settings = match look.find(service::SETTINGS)? {
        Found::File(file) => serde_json::from_slice::<Value>(&file.bytes).unwrap_or_default(),
        _ => Value::Null,
    };
    let directory = settings.get("state_directory").and_then(Value::as_str);
    let directory = directory.unwrap_or(service::STATE_DIRECTORY);
    Ok(format!("{}/{file}", directory.trim_end_matches('/')))
}

/// A step of a marketplace's.
pub(super) fn step(
    marketplace: &str,
    id: &str,
    phase: Phase,
    says: &str,
    probe: impl Fn(&dyn Look, &Record) -> Result<Probe, Trouble> + 'static,
) -> Step {
    Step {
        id: id.to_owned(),
        marketplace: Some(marketplace.to_owned()),
        phase,
        says: says.to_owned(),
        risks: Vec::new(),
        cannot_be_undone: None,
        listing: None,
        probe: Box::new(move |look, record| probe(look, record).unwrap_or_else(Probe::from)),
    }
}

/// Said if blocks may be left, and which machine they are on is not known.
fn unknown_before(name: &str, title: &str) -> Trouble {
    Trouble::Blocked(format!(
        "an earlier `remove` of {title} did not come to its end, and nothing says any more on which \
         machine there hostmux may have left blocks. Run `hostmux remove {name}` first, at a \
         terminal, and do what it says. It names what to look for on {title}"
    ))
}

/// The step that looks whether what the coordinator watches there now is what the answers say.
/// Without it, its blocks on what it no longer watches would stay, and nobody would be told.
/// `number` tells which machine there this is. `None`: the marketplace is not chosen.
pub(super) fn machine_step(
    name: &'static str,
    title: &'static str,
    number: Option<impl Fn(&dyn Look, &Record) -> Result<MachineId, Trouble> + 'static>,
) -> Step {
    let says = match number {
        Some(_) => format!("This machine is on {title}, and its number there is known"),
        None => format!("The coordinator does not watch {title}, which is not chosen"),
    };
    let probe = move |look: &dyn Look, record: &Record| {
        let first = "Run `hostmux uninstall` first, which names the blocks that hostmux may have \
                     left there, and then setup";
        // Who may not read the settings is told so at the step that writes them.
        let watched = match setting_now(look, record, name) {
            Ok(watched) => watched.map(|entry| MachineId::of_entry(&entry)),
            Err(_) if number.is_none() => None,
            Err(error) => return Err(error),
        };
        let Some(number) = &number else {
            return match watched {
                None => Ok(Probe::Satisfied),
                Some(_) => blocked(format!(
                    "the coordinator watches {title}, and the answers leave it out. {first}"
                )),
            };
        };
        let number = number(look, record)?;
        match watched {
            None => match record.left_on(name) {
                Left::Nowhere => Ok(Probe::Satisfied),
                Left::At(entry) => match MachineId::of_entry(&entry) {
                    Some(before) if before == number => Ok(Probe::Satisfied),
                    Some(before) => blocked(format!(
                        "hostmux may have left blocks on machine {before} on {title}, which the \
                         settings do not name any more, and this is machine {number}. Run \
                         `hostmux remove {name}` first, which ends them, or says what to look for \
                         on {title} if it cannot"
                    )),
                    None => Err(unknown_before(name, title)),
                },
                Left::Unknown => Err(unknown_before(name, title)),
            },
            Some(Some(watched)) if watched != number => blocked(format!(
                "the coordinator watches machine {watched} on {title}, and this is machine \
                 {number}. {first}"
            )),
            Some(_) => Ok(Probe::Satisfied),
        }
    };
    step(
        name,
        &format!("{name}-machine"),
        Phase::PreFlight,
        &says,
        probe,
    )
}
