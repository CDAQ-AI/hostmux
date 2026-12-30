//! The marketplaces whose own agent asks the coordinator for each GPU, and that this build
//! cannot connect. The host lets such an agent in by hand, or another build did. Settings that
//! this build writes would not name them.

use super::Kit;
use super::goes_by::STATUS;
use super::machine::NAME;
use crate::coordinator::book::{self, Kind};
use crate::engine::host::{Found, Look};
use crate::engine::record::Record;
use crate::service::{self, SETTINGS, STATE_DIRECTORY};

/// What the host does to keep them. The other way is to end it.
pub(crate) fn keep() -> String {
    format!(
        "Leave {SETTINGS} where it is. If something in it has to change, change it there, and \
         `systemctl restart {NAME}` has the coordinator read it and keeps every hold"
    )
}

/// What keeps settings from being written, if any of them is there.
pub(super) enum Asking {
    /// These, by the name that a person knows, and what is known of them.
    There(String),
    /// Nobody can tell whether there is one.
    Untold(String),
}

/// How this build speaks of a marketplace.
pub(crate) fn called(kit: &Kit, name: &str) -> String {
    let entry = kit.entry(name);
    entry.map_or_else(|| format!("`{name}`"), |entry| entry.title.clone())
}

/// Those that some settings let ask and that this build cannot connect.
pub(crate) fn named_by(kit: &Kit, settings: &[u8]) -> Vec<String> {
    let entries = service::entries(settings).unwrap_or_default().into_iter();
    let asking = entries.filter(|it| !it.is_watched && !kit.has_recipe(&it.name));
    asking.map(|it| called(kit, &it.name)).collect()
}

/// Looks for one in the settings, in what the coordinator that runs says, and among the holds.
/// `is_known` says whether this build can connect a marketplace.
pub(super) fn look_for(
    look: &dyn Look,
    is_known: &dyn Fn(&str) -> bool,
    title: &dyn Fn(&str) -> String,
) -> Option<Asking> {
    let settings = match look.find(SETTINGS) {
        Ok(Found::File(file)) => Some(file.bytes),
        _ => None,
    };
    let is_there = settings.is_some();
    let settings = settings.unwrap_or_default();
    let named = service::entries(&settings).unwrap_or_default().into_iter();
    let mut named = named.filter(|it| !it.is_watched && !is_known(&it.name));
    let in_the_file = named.next().map(|it| it.name);
    let is_in_the_file = in_the_file.is_some();
    let holds = match look.find(&format!("{STATE_DIRECTORY}/{}", book::FILE)) {
        // One that cannot be read is for the step that looks at it.
        Ok(Found::File(file)) => book::read_book(&file.bytes).unwrap_or_default().holds,
        _ => Vec::new(),
    };
    let holds = holds.iter().filter(|hold| hold.kind != Kind::Rehearsal);
    let holders: Vec<&str> = holds.map(|hold| hold.marketplace.as_str()).collect();

    let mut name = in_the_file;
    if name.is_none() {
        match in_use(look, &settings, is_known) {
            Ok(one) => name = one,
            Err(()) if is_there => {}
            Err(()) if look.service(NAME).is_ok_and(|service| service.is_active) => {
                return Some(Asking::Untold(format!(
                    "{SETTINGS} is not there, and the coordinator runs and does not answer. So \
                     whether it lets the agent of another marketplace ask cannot be told, and setup \
                     would leave that one out. One that has just started may need a minute, and \
                     `hostmux status` says how it is then. If it stays so, stop it with `systemctl \
                     stop {NAME}` once nobody has a GPU"
                )));
            }
            Err(()) => {}
        }
    }
    let Some(name) = name else {
        let name = holders.into_iter().find(|name| !is_known(name))?;
        let title = title(name);
        return Some(Asking::There(format!(
            "{title} has a GPU through the coordinator, and this build of hostmux cannot connect \
             {title}. Setup would write settings without it. Put {SETTINGS} back as it was when \
             {title} got it, or wait until it has none"
        )));
    };
    let title = title(&name);
    let holds = match holders.contains(&name.as_str()) {
        true => format!(" {title} has a GPU through the coordinator now."),
        false => String::new(),
    };
    let ways = match is_in_the_file {
        true => format!(
            "{}. To go on without {title}, stop its agent, wait until it has no GPU, take {title} \
             out of the file, and have the coordinator read that",
            keep()
        ),
        false => format!(
            "The coordinator read that when it started, and {SETTINGS} is another one now or gone. \
             Put the one back that names {title}. Or, to go on without {title}, stop its agent, \
             wait until it has no GPU, and stop the coordinator with `systemctl stop {NAME}`"
        ),
    };
    Some(Asking::There(format!(
        "{}, and this build of hostmux cannot connect {title}. Setup would write settings without \
         it, and its agent could ask for nothing any more.{holds} {ways}",
        lets_ask(&title, is_in_the_file)
    )))
}

fn lets_ask(title: &str, is_in_the_file: bool) -> String {
    match is_in_the_file {
        true => format!("the coordinator lets the agent of {title} ask for GPUs"),
        false => format!("the coordinator that runs lets the agent of {title} ask for GPUs"),
    }
}

/// Why hostmux cannot go: the agent of one of them would ask and get no answer. Whether that agent
/// is still here is nothing that this build could tell. One that hostmux watches does not ask, and
/// what stays there is told apart from this.
pub(crate) fn before_an_uninstall(kit: &Kit, look: &dyn Look, record: &Record) -> Option<String> {
    let settings = match look.find(SETTINGS) {
        Ok(Found::File(file)) => Some(file.bytes),
        _ => None,
    };
    let is_there = settings.is_some();
    let settings = settings.unwrap_or_default();
    let in_the_file = named_by(kit, &settings).into_iter().next();
    let is_in_the_file = in_the_file.is_some();
    let title = in_the_file.or_else(|| {
        let last = record.last_text(SETTINGS).map_or("", |(text, _)| text);
        let texts = [settings.as_slice(), last.as_bytes()];
        let entries = texts.map(|text| service::entries(text).unwrap_or_default());
        let is_watched = |name: &str| {
            let mut entries = entries.iter().flatten();
            entries.any(|it| it.is_watched && it.name == name)
        };
        let is_known = |name: &str| kit.has_recipe(name) || is_watched(name);
        in_use(look, &settings, &is_known)
            .ok()?
            .map(|name| called(kit, &name))
    })?;
    let ways = match (is_in_the_file, is_there) {
        (true, _) => format!(
            "take {title} out of `cooperating` in {SETTINGS}, and have the coordinator read that \
             with `systemctl restart {NAME}`"
        ),
        (false, true) => format!(
            "have the coordinator read {SETTINGS}, which does not name {title}, with `systemctl \
             restart {NAME}`"
        ),
        (false, false) => {
            format!("stop the coordinator with `systemctl stop {NAME}`, because {SETTINGS} is gone")
        }
    };
    Some(format!(
        "{}, and this build of hostmux cannot connect {title}, so it cannot tell whether that agent \
         is still here. Without hostmux it would ask and get no answer. Stop the agent of {title} \
         for good first. Then {ways}, and run this again",
        lets_ask(&title, is_in_the_file)
    ))
}

/// One that the coordinator that runs goes by, whatever became of the file since it started. Fails
/// if it does not say.
fn in_use(
    look: &dyn Look,
    settings: &[u8],
    is_known: &dyn Fn(&str) -> bool,
) -> Result<Option<String>, ()> {
    let Ok((200, status)) = look.read_coordinator(&service::socket(settings), STATUS) else {
        return Err(());
    };
    let others = status["other_marketplaces"].as_array();
    let mut others = others.into_iter().flatten().filter_map(|it| it.as_str());
    Ok(others.find(|name| !is_known(name)).map(str::to_owned))
}
