//! The marketplaces whose own agent asks the coordinator for each GPU, and that this build
//! cannot connect. The host lets such an agent in by hand, or another build did. Settings that
//! this build writes would not name them.

use std::collections::BTreeSet;

use super::Kit;
use super::goes_by::STATUS;
use super::machine::NAME;
use crate::coordinator::book::{self, Book, Hold, Kind};
use crate::engine::host::{Found, Look, Service};
use crate::engine::record::Record;
use crate::service::{self, SETTINGS, STATE_DIRECTORY};

const REPORT: &str = "/v1/report";

/// What the host does to keep them. The other way is to end it.
pub(crate) fn keep(comes_up: &ComesUp) -> String {
    let leave =
        format!("Leave {SETTINGS} where it is. If something in it has to change, change it there");
    match comes_up {
        Ok(()) => format!(
            "{leave}, and `systemctl restart {NAME}` has the coordinator read it and keeps every hold"
        ),
        Err(why) => format!("{leave}. {}", would_not(why)),
    }
}

/// Whether the coordinator would come up with what is on the disk now, or what is missing.
pub(crate) type ComesUp = Result<(), String>;

/// Said instead of a restart, which would leave the machine without a coordinator.
fn would_not(why: &str) -> String {
    format!(
        "The coordinator would not come up with what is on the disk now, so do not start it again \
         before this is put right: {why}"
    )
}

/// What works whatever is missing: setup writes all of it, if the settings are gone and the
/// coordinator is stopped. `None` if it would refuse then too, or forget one that is watched.
fn anew(can_begin_anew: &dyn Fn() -> bool) -> Option<String> {
    can_begin_anew().then(|| {
        format!(
            "stop the coordinator with `systemctl stop {NAME}`, move {SETTINGS} away, and run \
             `hostmux setup`. No GPU is protected from a double booking while the coordinator is \
             stopped. Setup writes everything anew, ends no hold, and says how each one ends"
        )
    })
}

/// Said where [`anew`] is no way.
const FIRST: &str = "put that right first and run this again, which then says how to go on";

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

/// What the settings' file is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnDisk {
    Gone,
    /// It is damaged, or no settings.
    Unusable,
    Usable,
}

fn on_disk(look: &dyn Look) -> (OnDisk, Vec<u8>) {
    match look.find(SETTINGS) {
        Ok(Found::Nothing) => (OnDisk::Gone, Vec::new()),
        Ok(Found::File(file)) => match service::entries(&file.bytes) {
            Ok(_) => (OnDisk::Usable, file.bytes),
            Err(_) => (OnDisk::Unusable, file.bytes),
        },
        _ => (OnDisk::Unusable, Vec::new()),
    }
}

/// The holds of those that this build cannot connect. A rehearsal is hostmux's own.
fn holds(look: &dyn Look, is_known: &dyn Fn(&str) -> bool) -> Vec<Hold> {
    let book = match look.find(&format!("{STATE_DIRECTORY}/{}", book::FILE)) {
        // One that cannot be read is for the step that looks at it.
        Ok(Found::File(file)) => book::read_book(&file.bytes).unwrap_or_default(),
        _ => Book::default(),
    };
    let holds = book.holds.into_iter();
    let holds = holds.filter(|it| it.kind != Kind::Rehearsal && !is_known(it.marketplace.as_str()));
    holds.collect()
}

/// How the host ends these, whose agent may be gone or may not be let in.
fn release<'a>(holds: impl Iterator<Item = &'a Hold>) -> String {
    let commands = holds.map(|hold| format!("`hostmux release {}`", hold.id));
    commands.collect::<Vec<_>>().join(" and ")
}

/// Whether `uninstall` would refuse, or could not tell whether it has to: somebody has a GPU, or
/// an agent may ask.
pub(super) fn may_keep_an_uninstall(look: &dyn Look) -> bool {
    let (there, settings) = on_disk(look);
    let entries = service::entries(&settings).unwrap_or_default();
    let book = match look.find(&format!("{STATE_DIRECTORY}/{}", book::FILE)) {
        Ok(Found::Nothing) => Ok(Book::default()),
        Ok(Found::File(file)) => book::read_book(&file.bytes),
        _ => return true,
    };
    there == OnDisk::Unusable
        || entries.iter().any(|it| !it.is_watched)
        || book.map_or(true, |book| !book.holds.is_empty())
}

/// Who has which GPUs.
fn has(hold: &Hold, title: &dyn Fn(&str) -> String) -> String {
    let title = title(hold.marketplace.as_str());
    let gpus: Vec<&str> = hold.gpus.iter().map(|gpu| gpu.as_str()).collect();
    let gpus = gpus.join(" and ");
    match hold.kind {
        Kind::Standing => format!("{gpus} is kept for {title}, by the hold {}", hold.id),
        _ => format!("{title} has {gpus}, by the hold {}", hold.id),
    }
}

/// What the host is told before setup writes settings while the coordinator is stopped and its
/// settings are gone: whose holds stay, and how they end. Without settings no coordinator starts,
/// and only one that runs can end a hold. So setup goes on, and nothing of the holds is touched.
pub(super) fn that_stay(
    look: &dyn Look,
    is_known: &dyn Fn(&str) -> bool,
    title: &dyn Fn(&str) -> String,
) -> Option<String> {
    let is_stopped = |it: Service| !it.is_active && !it.is_changing;
    if on_disk(look).0 != OnDisk::Gone || !look.service(NAME).is_ok_and(is_stopped) {
        return None;
    }
    let holds = holds(look, is_known);
    if holds.is_empty() {
        return None;
    }
    let who: Vec<String> = holds.iter().map(|hold| has(hold, title)).collect();
    let names: BTreeSet<&str> = holds.iter().map(|it| it.marketplace.as_str()).collect();
    let names: Vec<String> = names.into_iter().map(title).collect();
    let names = names.join(" and ");
    Some(format!(
        "{}. That stays, and once the coordinator runs, no other marketplace gets the GPU. This \
         build of hostmux cannot connect {names}, so the settings do not name {names}, and an agent \
         from there can ask for no GPU any more and end no hold. {} ends it, once nobody is there",
        who.join(". "),
        release(holds.iter())
    ))
}

/// The coordinator runs and does not say by what it goes, and the settings are gone.
fn untold(what: &str) -> String {
    format!(
        "{SETTINGS} is not there, and the coordinator runs and does not answer. So whether it lets \
         the agent of another marketplace ask cannot be told, and {what}. One that has just started \
         may need a minute, and `hostmux status` says how it is then. If it stays so, stop it with \
         `systemctl stop {NAME}`, which ends no hold, and run this again"
    )
}

/// Looks for one in the settings, in what the coordinator that runs says, and among the holds.
/// `is_known` says whether this build can connect a marketplace, and `can_begin_anew` whether
/// setup could go on without the settings and forget nothing that they name.
pub(super) fn look_for(
    look: &dyn Look,
    is_known: &dyn Fn(&str) -> bool,
    title: &dyn Fn(&str) -> String,
    comes_up: &ComesUp,
    can_begin_anew: &dyn Fn() -> bool,
) -> Option<Asking> {
    let (there, settings) = on_disk(look);
    let holds = holds(look, is_known);
    let named = service::entries(&settings).unwrap_or_default().into_iter();
    let mut named = named.filter(|it| !it.is_watched && !is_known(&it.name));
    if let Some(it) = named.next() {
        let title = title(&it.name);
        let ways = match comes_up {
            Ok(()) => format!(
                "stop its agent, {}, take {title} out of the file, and have the coordinator read \
                 that with `systemctl restart {NAME}`",
                its_holds_end(&holds, &it.name)
            ),
            Err(_) => match anew(can_begin_anew) {
                Some(anew) => format!("stop its agent, {anew}"),
                None => FIRST.to_owned(),
            },
        };
        return Some(Asking::There(format!(
            "the coordinator lets the agent of {title} ask for GPUs, and this build of hostmux \
             cannot connect {title}. Setup would write settings without it, and its agent could ask \
             for nothing any more. {}. To go on without {title}, {ways}",
            keep(comes_up)
        )));
    }
    let answer = in_use(look, &settings, is_known);
    if let Ok(Some(it)) = &answer {
        let title = title(&it.name);
        let loss = match it.role {
            Role::Asks => "its agent could ask for nothing any more",
            Role::Watched => "hostmux's blocks there would stay without a word",
            Role::Unsaid => {
                "its agent, if one asks, could ask for nothing any more, and blocks that hostmux \
                 has there would stay without a word"
            }
        };
        return Some(Asking::There(format!(
            "{}, and this build of hostmux cannot connect {title}. Setup would write settings \
             without it, and {loss}. The coordinator read that when it started, and {SETTINGS} is \
             another one now or gone. Put the one back that names {title}. Or, to go on without \
             {title}, {}{}",
            it.role.says(&title),
            it.role.ends(
                &title,
                reads_again(there, comes_up),
                &its_holds_end(&holds, &it.name)
            ),
            why_no_restart(there, comes_up)
        )));
    }
    let is_answered = answer.is_ok();
    if there == OnDisk::Gone && !is_answered {
        match look.service(NAME) {
            Ok(it) if it.is_active => {
                return Some(Asking::Untold(untold("setup would leave that one out")));
            }
            Ok(it) if it.is_changing && !holds.is_empty() => {
                return Some(Asking::Untold(format!(
                    "{SETTINGS} is not there, somebody has a GPU through the coordinator, and \
                     systemd is just starting or stopping it. Look again in a moment. If it stays \
                     so, stop it with `systemctl stop {NAME}`, which ends no hold, and run this \
                     again"
                )));
            }
            // It is stopped. The plan says whose holds stay.
            Ok(_) => return None,
            Err(_) if holds.is_empty() => return None,
            Err(error) => {
                return Some(Asking::Untold(format!(
                    "{SETTINGS} is not there, somebody has a GPU through the coordinator, and \
                     whether it runs cannot be told: {error}"
                )));
            }
        }
    }
    if holds.is_empty() {
        return None;
    }
    let who: Vec<String> = holds.iter().map(|hold| has(hold, title)).collect();
    let first = match (there, is_answered) {
        (_, true) => String::new(),
        (OnDisk::Unusable, false) => format!(
            " The coordinator has to run for that, and {SETTINGS} cannot be understood. Put it \
             right, or move it away and run `hostmux setup`, which then goes on and ends no hold."
        ),
        (_, false) => match comes_up {
            Ok(()) => format!(
                " The coordinator has to run for that: `systemctl restart {NAME}` starts it, also if \
                 it does not answer, and keeps every hold."
            ),
            Err(why) => {
                let why = would_not(why);
                let way = match anew(can_begin_anew) {
                    Some(anew) => format!("Or {anew}"),
                    None => format!("So {FIRST}"),
                };
                format!(" The coordinator has to run for that. {why}. {way}.")
            }
        },
    };
    Some(Asking::There(format!(
        "{}. This build of hostmux cannot connect that marketplace, and the settings do not name \
         it. So its agent is not let in and cannot end the hold.{first} {} ends it, once nobody is \
         there",
        who.join(". "),
        release(holds.iter())
    )))
}

/// What becomes of this one's holds before the host goes on without it.
fn its_holds_end(holds: &[Hold], name: &str) -> String {
    let mut its = holds.iter().filter(|it| it.marketplace.as_str() == name);
    match its.clone().next() {
        None => "wait until it has no GPU".to_owned(),
        Some(_) => format!(
            "end what it has through the coordinator with {} once nobody is there",
            release(its.by_ref())
        ),
    }
}

/// Whether a restart has the coordinator read what is there now. One that would not come up again
/// is stopped instead.
fn reads_again(there: OnDisk, comes_up: &ComesUp) -> bool {
    there == OnDisk::Usable && comes_up.is_ok()
}

/// What is missing, if that is why no restart is named. That settings are gone is said already.
fn why_no_restart(there: OnDisk, comes_up: &ComesUp) -> String {
    match comes_up {
        Err(why) if there == OnDisk::Usable => format!(". {}", would_not(why)),
        _ => String::new(),
    }
}

/// What the coordinator that runs has to do with a marketplace.
#[derive(Clone, Copy)]
enum Role {
    /// Its agent asks for each GPU.
    Asks,
    /// hostmux looks at it, and blocks GPUs there.
    Watched,
    /// The coordinator did not say which.
    Unsaid,
}

impl Role {
    fn says(self, title: &str) -> String {
        match self {
            Self::Asks => {
                format!("the coordinator that runs lets the agent of {title} ask for GPUs")
            }
            Self::Watched => {
                format!("the coordinator that runs watches {title} and blocks GPUs there")
            }
            Self::Unsaid => format!(
                "the coordinator that runs knows {title}, and did not say whether it lets an agent \
                 ask or blocks GPUs there"
            ),
        }
    }

    /// How the host goes on without it.
    fn ends(self, title: &str, reads_again: bool, holds: &str) -> String {
        let blocks = format!(
            "end what {NAME} has blocked there yourself, in {title}'s console, because {NAME} does \
             not find it any more"
        );
        match self {
            // What is there does not name it, so to have it read is enough.
            Self::Asks if reads_again => format!(
                "stop the agent of {title} for good, {holds}, and have the coordinator read what is \
                 there now with `systemctl restart {NAME}`"
            ),
            Self::Asks => format!(
                "stop the agent of {title} for good, {holds}, and stop the coordinator with \
                 `systemctl stop {NAME}`"
            ),
            Self::Watched => {
                format!("stop the coordinator with `systemctl stop {NAME}`, and {blocks}")
            }
            Self::Unsaid => format!(
                "stop the agent of {title} for good if there is one, {holds}, stop the coordinator \
                 with `systemctl stop {NAME}`, and {blocks}"
            ),
        }
    }
}

/// Why hostmux cannot go: the agent of one of them would ask and get no answer. Whether that agent
/// is still here is nothing that this build could tell. One that hostmux watches does not ask. What
/// stays there is told apart from this if the settings or the record name it.
pub(crate) fn before_an_uninstall(kit: &Kit, look: &dyn Look, record: &Record) -> Option<String> {
    let (there, settings) = on_disk(look);
    let comes_up = kit.comes_up_by_hand(look);
    if let Some(title) = named_by(kit, &settings).into_iter().next() {
        let then = match comes_up {
            Ok(()) => format!(
                "have the coordinator read that with `systemctl restart {NAME}`, and run this again"
            ),
            Err(why) => format!(
                "stop the coordinator with `systemctl stop {NAME}`, and run this again. {}",
                would_not(&why)
            ),
        };
        return Some(format!(
            "the coordinator lets the agent of {title} ask for GPUs, and this build of hostmux \
             cannot connect {title}, so it cannot tell whether that agent is still here. Without \
             hostmux it would ask and get no answer. Stop the agent of {title} for good first. Then \
             take {title} out of `cooperating` in {SETTINGS}, and {then}"
        ));
    }
    let last = record.last_text(SETTINGS).map_or("", |(text, _)| text);
    let texts = [settings.as_slice(), last.as_bytes()];
    let entries = texts.map(|text| service::entries(text).unwrap_or_default());
    let is_watched = |name: &str| {
        let mut entries = entries.iter().flatten();
        entries.any(|it| it.is_watched && it.name == name)
    };
    let is_known = |name: &str| kit.has_recipe(name) || is_watched(name);
    let Ok(one) = in_use(look, &settings, &is_known) else {
        let runs = look.service(NAME).is_ok_and(|service| service.is_active);
        return (there == OnDisk::Gone && runs)
            .then(|| untold("without hostmux it would ask and get no answer"));
    };
    let one = one?;
    let title = called(kit, &one.name);
    let loss = match one.role {
        Role::Asks => "Without hostmux its agent would ask and get no answer",
        Role::Watched => "hostmux's blocks there would stay",
        Role::Unsaid => {
            "Without hostmux its agent, if there is one, would get no answer, and blocks that \
             hostmux has there would stay"
        }
    };
    Some(format!(
        "{}, and this build of hostmux cannot connect {title}. {loss}. {SETTINGS} is another one \
         now or gone. To go on, {}. Then run this again{}",
        one.role.says(&title),
        one.role.ends(
            &title,
            reads_again(there, &comes_up),
            "wait until it has no GPU"
        ),
        why_no_restart(there, &comes_up)
    ))
}

/// One that the coordinator that runs goes by.
struct InUse {
    name: String,
    role: Role,
}

/// The first one that the coordinator that runs goes by and that is not known, whatever became of
/// the file since it started. Fails if it does not say.
fn in_use(
    look: &dyn Look,
    settings: &[u8],
    is_known: &dyn Fn(&str) -> bool,
) -> Result<Option<InUse>, ()> {
    let socket = service::socket(settings);
    let Ok((200, status)) = look.read_coordinator(&socket, STATUS) else {
        return Err(());
    };
    let others = status["other_marketplaces"].as_array();
    let mut others = others.into_iter().flatten().filter_map(|it| it.as_str());
    let Some(name) = others.find(|name| !is_known(name)) else {
        return Ok(None);
    };
    // Its status does not tell the two kinds apart. The host's report does.
    let role = match look.read_coordinator(&socket, REPORT) {
        Ok((200, report)) => {
            let states = report["marketplaces"].as_array();
            let mut states = states.into_iter().flatten();
            let state = states.find(|it| it["marketplace"] == name);
            match state.and_then(|it| it["watched"].as_bool()) {
                Some(true) => Role::Watched,
                Some(false) => Role::Asks,
                None => Role::Unsaid,
            }
        }
        _ => Role::Unsaid,
    };
    let name = name.to_owned();
    Ok(Some(InUse { name, role }))
}
