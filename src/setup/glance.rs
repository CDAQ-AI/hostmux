//! `status` for the web page: the same picture, as a sentence and a grid of GPUs by marketplaces.
//!
//! [`super::status`] looks and judges. Here is only how it is put, so the page never says that
//! something is well where the command does not.

use serde_json::{Value, json};

use super::status::{
    ALERTS, Picture, as_line, cannot_be_told, in_a_word, list, look_at, needs_repair, text, time,
    title, who_has,
};
use super::upgrade::newer;
use super::verify::in_words;
use super::{can_be_set_up, can_be_uninstalled};
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::coordinator::book::{Evidence, Proof};
use crate::engine::host::{Found, Look};
use crate::recipe::machine::NAME;
use crate::recipe::{Kit, Standing};
use crate::service;

/// What one marketplace has of one GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Has {
    /// Nobody has the GPU, and it can be rented there.
    Free,
    /// A renter of this marketplace has it.
    Rented,
    /// It is kept for this marketplace, or is being taken for it.
    Kept,
    /// Somebody else has it.
    Blocked,
    /// Nobody can have it there now.
    Off,
    /// It cannot be told.
    Untold,
    /// Renters of two marketplaces are on it.
    Twice,
}

/// One cell of the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// What there is.
    pub has: Has,
    /// The same in a word or two.
    pub word: String,
    /// What else there is to say.
    pub says: String,
}

/// Who has a GPU, as far as one is to be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tenant {
    /// Nobody, and it can be taken.
    Nobody,
    /// A renter of this marketplace.
    Renter(String),
    /// It is kept for a marketplace, is being taken, or hostmux tests with it.
    Kept,
    /// That cannot be told, or there are two.
    Untold,
}

/// One GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuNow {
    /// Its id.
    pub id: String,
    /// What it is called.
    pub name: String,
    /// The model.
    pub model: String,
    /// Who has it, as `status` says it.
    pub says: String,
    /// The same without how long.
    pub who: String,
    /// The same as one of a few cases.
    pub tenant: Tenant,
    /// How long that has been so, in seconds. Nothing if it is not known.
    pub lasts_s: Option<u64>,
}

/// One marketplace, with a cell for each GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketplaceNow {
    /// Its short name.
    pub name: String,
    /// The name that people know.
    pub title: String,
    /// How it stands, as `status` says it.
    pub says: String,
    /// Something is wrong with it, or how it stands is not known.
    pub needs_look: bool,
    /// In the order of the GPUs. None if they are not known.
    pub cells: Vec<Cell>,
}

/// One hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldNow {
    /// What `release` calls it.
    pub id: String,
    /// Whose it is and since when, as `status` says it.
    pub says: String,
}

/// What on the page leads on from something that is wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// `hostmux repair`.
    Repair,
    /// `hostmux repair --lost-holds`.
    LostHolds,
    /// `hostmux verify --rehearse`.
    Rehearse,
    /// `hostmux upgrade`.
    Upgrade,
    /// `hostmux remove`.
    Remove,
    /// `hostmux uninstall`.
    Uninstall,
    /// The same while it would refuse, which says why.
    UninstallRefused,
    /// `hostmux setup`.
    Setup,
    /// The same while something is in its way, which its first page names.
    SetupRefused,
}

/// The command that a text names, and where the page has it. What contains another is before it.
const WAYS: [(&str, Way); 7] = [
    ("hostmux repair --lost-holds`", Way::LostHolds),
    ("hostmux repair`", Way::Repair),
    ("hostmux verify --rehearse`", Way::Rehearse),
    ("hostmux upgrade", Way::Upgrade),
    ("hostmux remove", Way::Remove),
    ("hostmux uninstall`", Way::Uninstall),
    ("hostmux setup`", Way::Setup),
];

/// How the machine stands at one moment.
#[derive(Clone, Debug)]
pub struct Glance {
    /// When it was looked at.
    pub at: Timestamp,
    /// Whoever looks is root. Nobody else is told who has what.
    pub is_root: bool,
    /// Setup wrote settings here.
    pub is_set_up: bool,
    /// When the coordinator had last looked at the GPUs and the marketplaces, if it says so.
    pub looked_at: Option<String>,
    /// What `status` would exit with, in a word.
    pub standing: Standing,
    /// The situation in one sentence, without a full stop.
    pub headline: String,
    /// What needs the host, each with what to do.
    pub problems: Vec<String>,
    /// What the page has for that.
    pub ways: Vec<Way>,
    /// The GPUs, or `None` if they are not known.
    pub gpus: Option<Vec<GpuNow>>,
    /// The marketplaces that are connected.
    pub marketplaces: Vec<MarketplaceNow>,
    /// Every hold. `None` if they are not known.
    pub holds: Option<Vec<HoldNow>>,
    /// The holds are those that the coordinator wrote down last, because it does not answer.
    pub is_from_the_file: bool,
    /// Whether sharing was shown to work.
    pub sharing: Option<String>,
    /// The steps that do not hold.
    pub repairs: Vec<String>,
    /// The steps that could not be looked at.
    pub unclear: Vec<String>,
    /// The last alerts.
    pub alerts: Vec<String>,
    /// Where alerts go.
    pub alerts_go: Option<String>,
    /// What is good to know and needs nobody.
    pub notes: Vec<String>,
}

/// Looks at the machine as `status` does. No marketplace is asked, and nobody else.
#[must_use]
pub fn glance(look: &dyn Look, kit: &Kit, clock: Option<&dyn Clock>) -> Glance {
    let own = SystemClock::default();
    let now = clock.unwrap_or(&own).now();
    let mut it = of(&look_at(look, kit, now), kit, now);
    // The text can send the host to a command that has to wait for something else.
    for way in &mut it.ways {
        match way {
            Way::Setup if !can_be_set_up(look, kit) => *way = Way::SetupRefused,
            Way::Uninstall if !can_be_uninstalled(look, kit) => *way = Way::UninstallRefused,
            _ => {}
        }
    }
    it.is_set_up = is_set_up(look);
    if !look.is_root() {
        it.is_root = false;
        if it.standing == Standing::Failed {
            "Without root, how this machine stands cannot be told".clone_into(&mut it.headline);
        }
    }
    it
}

/// Whether there is a newer version, if the host said that GitHub may be asked for it.
#[must_use]
pub fn look_for_newer(look: &dyn Look, kit: &Kit) -> Option<String> {
    newer(look, kit)
}

/// Whether setup wrote settings for a coordinator here, or something that is no file is there.
#[must_use]
pub fn is_set_up(look: &dyn Look) -> bool {
    !matches!(look.find(service::SETTINGS), Ok(Found::Nothing))
}

fn of(picture: &Picture, kit: &Kit, now: Timestamp) -> Glance {
    let problems: Vec<String> = picture.problems.iter().map(|it| it.1.clone()).collect();
    let repairs = picture.repairs.iter();
    let repairs: Vec<String> = repairs.map(|step| needs_repair(kit, step, now)).collect();
    let mut ways = Vec::new();
    for (command, way) in WAYS {
        let mut said = problems.iter().chain(&repairs);
        if said.any(|text| text.contains(command)) {
            ways.push(way);
        }
    }
    let nothing = Value::Null;
    let report = picture.report.as_ref().unwrap_or(&nothing);
    let gpus = report["gpus"].is_array().then(|| list(&report["gpus"]));
    let mut twice = list(&report["double_bookings"]);
    twice.extend(list(&report["too_many_rented"]));
    let marketplaces = picture.marketplaces.iter().map(|it| {
        let name = text(&it["marketplace"]);
        let cells = gpus.iter().flatten();
        MarketplaceNow {
            title: title(kit, &name),
            says: in_a_word(it, picture.report.is_some()),
            needs_look: picture.report.is_none()
                || !it["problem"].is_null()
                || !list(&it["needs_repair"]).is_empty()
                || it["can_take_holds"] == json!(false),
            cells: cells
                .map(|gpu| {
                    cell(
                        kit,
                        it,
                        gpu,
                        gpus.as_deref().unwrap_or_default(),
                        &twice,
                        now,
                    )
                })
                .collect(),
            name,
        }
    });
    let holds = picture.holds.iter().flatten().map(|hold| HoldNow {
        id: text(&hold["id"]),
        says: as_line(kit, hold, now),
    });
    let holds: Vec<HoldNow> = holds.collect();
    let alerts = list(&report["alerts"]);
    let alerts = alerts.iter().rev().take(ALERTS).rev();
    let to = match &picture.alert_command {
        Some(command) => format!(" and to {command}"),
        None => String::new(),
    };
    Glance {
        at: now,
        is_root: true,
        is_set_up: true,
        looked_at: report["looked_at"]
            .is_string()
            .then(|| text(&report["looked_at"])),
        standing: picture.standing(),
        headline: headline(picture, kit, gpus.as_deref()),
        problems,
        ways,
        gpus: gpus.as_ref().map(|gpus| {
            let gpus = gpus.iter().map(|gpu| {
                let (tenant, who, since) = tenure(kit, gpu, &twice);
                GpuNow {
                    id: text(&gpu["id"]),
                    name: named(gpu),
                    model: match gpu["name"].is_string() {
                        true => text(&gpu["name"]),
                        false => text(&gpu["id"]),
                    },
                    says: who_has(kit, gpu, now),
                    who,
                    tenant,
                    // A clock that was put back says nothing of how long.
                    lasts_s: since.and_then(|it| now.unix().checked_sub(it.unix())),
                }
            });
            gpus.collect()
        }),
        marketplaces: marketplaces.collect(),
        holds: picture.holds.as_ref().map(|_| holds),
        is_from_the_file: picture.report.is_none(),
        sharing: picture.sharing.map(in_words),
        repairs,
        unclear: picture
            .unclear
            .iter()
            .map(|step| cannot_be_told(kit, step))
            .collect(),
        alerts: alerts
            .map(|it| format!("{} {}", text(&it["at"]), text(&it["message"])))
            .collect(),
        alerts_go: (!picture.marketplaces.is_empty())
            .then(|| format!("Alerts go to the service's log, `journalctl -u {NAME}`{to}.")),
        notes: picture.notes.iter().map(|it| format!("{it}.")).collect(),
    }
}

/// Who has a GPU, and since when, if that is known. It says of each GPU what [`cell`] says of it, and
/// names nobody where that says that it is not sure.
fn tenure(kit: &Kit, gpu: &Value, twice: &[Value]) -> (Tenant, String, Option<Timestamp>) {
    let since = time(&gpu["since"]);
    let holds = list(&gpu["holds"]);
    if holds.iter().any(|it| it["kind"] == "rehearsal") {
        if gpu["rented"] == true {
            let says = "Not sure: a renter came during a rehearsal";
            return (Tenant::Untold, says.to_owned(), None);
        }
        let says = match holds.iter().any(is_granted) {
            true => "Tested by hostmux",
            false => "Being taken by hostmux for a test",
        };
        return (Tenant::Kept, says.to_owned(), since);
    }
    if twice.iter().any(|it| it["gpu"] == gpu["id"]) {
        let says = "Double booking: two renters are on it";
        return (Tenant::Untold, says.to_owned(), None);
    }
    if twice.iter().any(|it| could_be(it, gpu)) {
        let says = "Not sure: this GPU or another one is taken twice";
        return (Tenant::Untold, says.to_owned(), None);
    }
    if gpu["holder"].is_null() {
        return match gpu["available"] == true {
            true => (Tenant::Nobody, "Idle".to_owned(), time(&gpu["idle_since"])),
            false => {
                let says = "In use, and nobody holds it";
                (Tenant::Untold, says.to_owned(), None)
            }
        };
    }
    let holder = text(&gpu["holder"]);
    let who = title(kit, &holder);
    match stage(gpu) {
        Stage::Rented => (Tenant::Renter(holder), format!("Rented on {who}"), since),
        Stage::Taken => (Tenant::Kept, format!("Being taken for {who}"), since),
        Stage::Kept => (Tenant::Kept, format!("Kept for {who}, no renter"), since),
    }
}

/// Whether this is a GPU that could be the one of a double booking, and nobody says which is.
fn could_be(booked: &Value, gpu: &Value) -> bool {
    list(&booked["gpus"]).contains(&gpu["id"])
}

/// How far whoever has a GPU has come with it.
enum Stage {
    /// A renter is on it.
    Rented,
    /// A hold is asked for and not granted yet, also if the GPU is kept for the same marketplace.
    Taken,
    /// It is only kept.
    Kept,
}

fn stage(gpu: &Value) -> Stage {
    let holds = list(&gpu["holds"]);
    let mut theirs = holds
        .iter()
        .filter(|it| it["marketplace"] == gpu["holder"])
        .peekable();
    // Whoever has it has a hold that was granted, or a renter whom the marketplace showed.
    if gpu["rented"] == true {
        Stage::Rented
    } else if theirs.peek().is_some() && theirs.all(is_granted) {
        Stage::Kept
    } else {
        Stage::Taken
    }
}

/// What a GPU is called.
fn named(gpu: &Value) -> String {
    match gpu["index"].as_u64() {
        Some(index) => format!("GPU {index}"),
        None => "A GPU that is gone".to_owned(),
    }
}

/// The situation in a sentence. Only a machine of which `status` has nothing to say is well, and
/// it is shared only if that was seen.
fn headline(picture: &Picture, kit: &Kit, gpus: Option<&[Value]>) -> String {
    let nothing = Value::Null;
    let report = picture.report.as_ref().unwrap_or(&nothing);
    let mut twice = ["double_bookings", "too_many_rented"].iter();
    if twice.any(|field| !list(&report[*field]).is_empty()) {
        return "DOUBLE BOOKING: two renters are on one GPU".to_owned();
    }
    let has_settings = !picture.marketplaces.is_empty() || picture.runs == Some(true);
    match (picture.standing(), picture.runs) {
        (Standing::Ready, _) => {}
        (_, Some(false)) if picture.is_changing => {
            return "The coordinator is between two starts, and no GPU is protected now".to_owned();
        }
        (_, Some(false)) if has_settings || picture.holds.is_some() => {
            return "The coordinator does not run, and no GPU is protected".to_owned();
        }
        (Standing::Failed | Standing::NotInThisBuild, _) => {
            return "How this machine stands cannot be told".to_owned();
        }
        _ => {}
    }
    let rented: Vec<&Value> = gpus.into_iter().flatten().collect();
    let all = rented.len();
    let rented: Vec<&&Value> = rented.iter().filter(|it| it["rented"] == true).collect();
    let rented = match rented.as_slice() {
        [] => None,
        [one] => {
            let on = title(kit, &text(&one["holder"]));
            Some(format!("{} is rented on {on}", named(one)))
        }
        some => Some(format!("{} of {all} GPUs are rented", some.len())),
    };
    let needy = picture.marketplaces.iter();
    let needy = needy.filter(|it| !list(&it["needs_repair"]).is_empty());
    let needy: Vec<String> = needy
        .map(|it| title(kit, &text(&it["marketplace"])))
        .collect();
    let needs = match (picture.standing(), needy.as_slice()) {
        (Standing::Ready, _) => None,
        // It stands alone, or behind who has a GPU.
        (_, []) if rented.is_none() => Some("Something needs you".to_owned()),
        (_, []) => Some("something needs you".to_owned()),
        (_, [one]) => Some(format!("{one} needs a repair")),
        (_, some) => Some(format!("{} need a repair", some.join(" and "))),
    };
    if let Some(needs) = needs {
        return match rented {
            Some(rented) => format!("{rented}, and {needs}"),
            None => needs,
        };
    }
    if let Some(rented) = rented {
        return rented;
    }
    let is_shown = picture
        .sharing
        .is_some_and(|it| it.state == Proof::Proven && it.shown_by != Some(Evidence::Hold));
    match (picture.marketplaces.len(), is_shown) {
        (0, _) => "hostmux runs, and no marketplace is connected".to_owned(),
        (1, _) => "One marketplace is connected, and nobody rents a GPU".to_owned(),
        (_, true) => "This machine is shared, and nobody rents a GPU".to_owned(),
        (_, false) => "Nobody rents a GPU, and sharing is not shown to work yet".to_owned(),
    }
}

/// What one marketplace has of one GPU. The coordinator says who has it, and what the marketplace
/// showed at the last look. Nobody asks the marketplace for this.
fn cell(
    kit: &Kit,
    marketplace: &Value,
    gpu: &Value,
    all: &[Value],
    twice: &[Value],
    now: Timestamp,
) -> Cell {
    let name = &marketplace["marketplace"];
    let is_watched = marketplace["watched"] == true;
    let is_booked =
        |it: &&Value| it["gpu"] == gpu["id"] && list(&it["marketplaces"]).contains(name);
    if twice.iter().any(|it| is_booked(&it)) {
        let says = "Renters of two marketplaces are on this GPU";
        return Cell::of(Has::Twice, "Double booking", says);
    }
    if twice
        .iter()
        .any(|it| it["marketplace"] == *name && could_be(it, gpu))
    {
        let says = "It rented out more GPUs than others have left, and does not say which";
        return Cell::of(Has::Untold, "Not sure", says);
    }
    let holds = list(&gpu["holds"]);
    let is_rented = gpu["rented"] == true;
    if holds.iter().any(|it| it["kind"] == "rehearsal") {
        return match (is_rented, holds.iter().any(is_granted)) {
            (true, _) => {
                let says = "A renter came during a rehearsal, and whose is not told here";
                Cell::of(Has::Untold, "Not sure", says)
            }
            (_, true) => {
                let says = "hostmux holds it, to show that sharing works";
                Cell::of(Has::Off, "Rehearsal", says)
            }
            (_, false) => {
                let says = "hostmux is taking it, to show that sharing works";
                Cell::of(Has::Off, "Rehearsal", says)
            }
        };
    }
    let holder = &gpu["holder"];
    let whose = (!holder.is_null()).then(|| {
        let who = title(kit, &text(holder));
        match stage(gpu) {
            Stage::Rented => format!("Rented on {who}"),
            Stage::Kept => format!("Kept for {who}"),
            Stage::Taken => format!("Being taken for {who}, not granted yet"),
        }
    });
    if gpu["index"].is_null() {
        return Cell::of(Has::Off, "Gone", whose.unwrap_or_default());
    }
    let since = super::status::ago(time(&gpu["since"]), now);
    if holder == name && is_rented {
        let class = text(&gpu["class"]).replace('_', "-");
        return Cell::of(Has::Rented, "Rented", format!("{class}, {since}"));
    }
    let is_asked_for = |it: &Value| it["marketplace"] == *name && !is_granted(it);
    if holds.iter().any(is_asked_for) {
        let says = match &whose {
            Some(whose) if holder != name => format!("Not granted yet. {whose}"),
            _ => format!("Not granted yet, {since}"),
        };
        return Cell::of(Has::Kept, "Being taken", says);
    }
    let whole = is_watched.then(|| the_whole(marketplace, all)).flatten();
    if holder == name {
        return match whole {
            Some(why) => there(marketplace, gpu, &format!("Kept for it. {why}")),
            None => Cell::of(
                Has::Kept,
                "Kept for it",
                format!("No renter is on it, {since}"),
            ),
        };
    }
    if let Some(whose) = whose {
        return match is_watched {
            true => there(marketplace, gpu, &whose),
            false => {
                let says = format!("{whose}. hostmux gives it to nobody else");
                Cell::of(Has::Blocked, "Not given out", says)
            }
        };
    }
    if gpu["available"] != true {
        let says = "Nobody holds it, and something still runs on it";
        return Cell::of(Has::Off, "In use", says);
    }
    if !is_watched {
        return match marketplace["can_take_holds"] == true {
            true => Cell::of(Has::Free, "Free", "Its agent can get it"),
            false => Cell::of(Has::Off, "Not given out", "Its agent gets none now"),
        };
    }
    if let Some(why) = whole {
        return there(marketplace, gpu, &format!("Nobody has it. {why}"));
    }
    if !marketplace["problem"].is_null() {
        let says = "Something is wrong here, which is said above";
        return Cell::of(Has::Untold, "Not sure", says);
    }
    match (
        &marketplace["off_market"],
        is_shown_as_blocked(marketplace, gpu),
    ) {
        (Value::Bool(true), _) => {
            Cell::of(Has::Off, "Not on offer", "The machine is not listed here")
        }
        (_, Some(false)) => Cell::of(Has::Free, "Free", "Nobody has it"),
        (_, Some(true)) => {
            let says = "Nobody has it. hostmux's block was still there at the last look";
            Cell::of(Has::Blocked, "Being unblocked", says)
        }
        (_, None) => {
            let says = "Nobody has it. Whether it is blocked here is not known";
            Cell::of(Has::Untold, "Not sure", says)
        }
    }
}

impl Cell {
    fn of(has: Has, word: &str, says: impl Into<String>) -> Self {
        Self {
            has,
            word: word.to_owned(),
            says: says.into(),
        }
    }
}

fn is_granted(hold: &Value) -> bool {
    hold["phase"] == "granted"
}

/// Whether the marketplace showed this GPU as blocked at the last look, if that is known.
fn is_shown_as_blocked(marketplace: &Value, gpu: &Value) -> Option<bool> {
    let blocked = &marketplace["blocked"];
    let is_there = || list(blocked).contains(&gpu["id"]);
    blocked.is_array().then(is_there)
}

/// Why the whole machine has to be blocked on this marketplace, if so: another one has, or is
/// getting, one of its GPUs, or a rehearsal does.
fn the_whole(marketplace: &Value, all: &[Value]) -> Option<String> {
    let name = &marketplace["marketplace"];
    let is_other = |gpu: &&Value| {
        let holds = list(&gpu["holds"]);
        let mut whose = holds.iter().map(|it| &it["marketplace"]);
        whose.any(|it| it != name) || (!gpu["holder"].is_null() && gpu["holder"] != *name)
    };
    let other = named(all.iter().find(is_other)?);
    match marketplace["blocks_whole_machine"].as_bool() {
        Some(false) => None,
        Some(true) => Some(format!(
            "The whole machine has to be blocked here because of {other}"
        )),
        // An older coordinator does not say it.
        None => Some(format!("Whether {other} blocks it here too is not known")),
    }
}

/// A GPU that has to be blocked on a watched marketplace. Only what the marketplace showed is said
/// to be blocked.
fn there(marketplace: &Value, gpu: &Value, why: &str) -> Cell {
    if !marketplace["problem"].is_null() {
        let says = format!("{why}. Whether it is blocked here is not sure");
        return Cell::of(Has::Untold, "Not sure", says);
    }
    if marketplace["off_market"] == true {
        let says = format!("{why}. The machine is not listed here");
        return Cell::of(Has::Off, "Not on offer", says);
    }
    match is_shown_as_blocked(marketplace, gpu) {
        _ if marketplace["blocks_whole_machine"].is_null() => {
            Cell::of(Has::Untold, "Not sure", why)
        }
        Some(true) => Cell::of(Has::Blocked, "Blocked by hostmux", why),
        Some(false) => {
            let says = format!("{why}. The block was not there yet at the last look");
            Cell::of(Has::Blocked, "Being blocked", says)
        }
        None => {
            let says = format!("{why}. Whether it is blocked here is not known");
            Cell::of(Has::Untold, "Not sure", says)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::from_unix(1_000_000);
    /// The phases that a hold has. That its block is ended is seen only in what is shown.
    const PHASES: [&str; 2] = ["pending", "granted"];

    fn with(mut it: Value, more: &Value) -> Value {
        for (name, value) in more.as_object().expect("an object") {
            it[name] = value.clone();
        }
        it
    }

    /// A marketplace that is watched and shows no block.
    fn watched(more: &Value) -> Value {
        let it = json!({ "marketplace": "one", "watched": true, "problem": null,
            "blocks_whole_machine": false, "blocked": [], "off_market": false,
            "can_take_holds": null, "needs_repair": [] });
        with(it, more)
    }

    /// The cell of the first GPU for that one, and for one whose agent asks.
    fn cells(gpus: &[Value], one: &Value, twice: &Value) -> [Cell; 2] {
        let kit = Kit::new(Vec::new(), |_| true, Vec::new());
        let two = json!({ "marketplace": "two", "watched": false, "problem": null,
            "blocks_whole_machine": null, "blocked": null, "off_market": null,
            "can_take_holds": true, "needs_repair": [] });
        [one, &two].map(|it| cell(&kit, it, &gpus[0], gpus, &list(twice), NOW))
    }

    fn words(cells: &[Cell; 2]) -> [&str; 2] {
        cells.each_ref().map(|it| it.word.as_str())
    }

    fn gpu(index: u32, more: &Value) -> Value {
        let gpu = json!({ "id": format!("gpu-{index}"), "index": index, "available": true,
            "holder": null, "class": null, "since": null, "rented": false, "holds": [] });
        with(gpu, more)
    }

    fn hold(of: &str, kind: &str, phase: &str) -> Value {
        json!({ "id": format!("{of}-1"), "marketplace": of, "kind": kind, "phase": phase,
            "gpus": ["gpu-0"], "since": null, "conflict_since": null })
    }

    /// A GPU with a hold, as the coordinator tells of it: only a granted hold of a renter's is a
    /// renter.
    fn held(index: u32, of: &str, kind: &str, phase: &str) -> Value {
        let is_rented = kind == "renter" && phase == "granted";
        gpu(
            index,
            &json!({ "holder": of, "class": "on_demand", "available": false,
                "rented": is_rented, "holds": [hold(of, kind, phase)] }),
        )
    }

    /// Every kind of hold in every phase, with its block shown and not, on the GPU itself and on
    /// another one of a machine that is blocked as a whole. Nothing is said to be blocked that the
    /// marketplace does not show, and what `status` calls not granted is not granted here.
    #[test]
    fn a_cell_never_runs_ahead_of_the_hold_or_the_block() {
        let kit = Kit::new(Vec::new(), |_| true, Vec::new());
        let no = json!([]);
        let whole = json!({ "blocks_whole_machine": true });
        for (kind, of) in [
            ("renter", "two"),
            ("standing", "two"),
            ("rehearsal", "hostmux"),
        ] {
            for phase in PHASES {
                for shown in [json!([]), json!(["gpu-0"])] {
                    let case = format!("{kind} {phase} {shown}");
                    let is_shown = shown != json!([]);
                    let there = ["Being blocked", "Blocked by hostmux"][usize::from(is_shown)];
                    let one = watched(&json!({ "blocked": shown }));
                    let own = [held(0, of, kind, phase)];
                    let cells_of_it = cells(&own, &one, &no);
                    let two = match (kind, phase) {
                        ("rehearsal", _) => "Rehearsal",
                        (_, "pending") => "Being taken",
                        ("standing", _) => "Kept for it",
                        _ => "Rented",
                    };
                    let one_says = if kind == "rehearsal" {
                        "Rehearsal"
                    } else {
                        there
                    };
                    assert_eq!(words(&cells_of_it), [one_says, two], "{case}");
                    // The same in the words of `status`.
                    let line = as_line(&kit, &hold(of, kind, phase), NOW);
                    let is_pending = line.contains("not granted yet");
                    assert_eq!(is_pending, phase == "pending", "{line}");
                    if kind != "rehearsal" {
                        for cell in &cells_of_it {
                            let says = cell.says.to_lowercase();
                            assert_eq!(says.contains("not granted yet"), is_pending, "{case}");
                        }
                    }

                    // Another GPU has the hold, and the whole machine has to be blocked.
                    let one = with(one, &whole);
                    let others = [gpu(0, &json!({})), held(1, of, kind, phase)];
                    let found = cells(&others, &one, &no);
                    assert_eq!(words(&found), [there, "Free"], "{case}");
                    // Also where this one is kept for that marketplace.
                    let kept = [held(0, "one", "standing", "granted"), others[1].clone()];
                    let found = cells(&kept, &one, &no);
                    assert_eq!(words(&found), [there, "Not given out"], "{case}");
                    assert!(found[0].says.starts_with("Kept for it. "), "{case}");
                }
            }
        }
        // The hold is gone, and its block is being ended.
        let free = [gpu(0, &json!({}))];
        let ends = watched(&json!({ "blocked": ["gpu-0"] }));
        assert_eq!(
            words(&cells(&free, &ends, &no)),
            ["Being unblocked", "Free"]
        );
    }

    /// The card on the page of usage, and the grid: what one says of a GPU, the other does not deny.
    /// Here is every state that a cell tells apart, but for those that are of a marketplace alone.
    #[test]
    fn the_card_says_what_the_cells_say() {
        let kit = Kit::new(Vec::new(), |_| true, Vec::new());
        let none = json!({});
        let since = json!({ "since": "1970-01-12T13:46:30Z" });
        let two = |kind, phase| with(held(0, "two", kind, phase), &since);
        let with_holds = |holder: &str, is_rented: bool, holds: &[Value]| {
            let more = json!({ "holder": holder, "class": "on_demand", "available": false,
                "rented": is_rented, "holds": holds });
            with(gpu(0, &more), &since)
        };
        let kept = |of| hold(of, "standing", "granted");
        let asked = |of| hold(of, "renter", "pending");
        let test = |phase| hold("hostmux", "rehearsal", phase);
        let idle = json!({ "idle_since": "1970-01-12T13:46:30Z" });
        let both = json!([{ "gpu": "gpu-0", "marketplaces": ["one", "two"] }]);
        let met = json!([{ "gpu": "gpu-0", "marketplaces": ["hostmux", "two"] }]);
        let other = json!([{ "gpu": "gpu-1", "marketplaces": ["one", "two"] }]);
        let no = json!([]);
        let rented = |of: &str| Tenant::Renter(of.to_owned());
        let taken = "Being taken for two";
        let not_sure = "Not sure: a renter came during a rehearsal";
        let twice = "Double booking: two renters are on it";
        let many = json!([{ "marketplace": "one", "gpus": ["gpu-0", "gpu-1"] }]);
        let there = "Being blocked";
        for (gpu, booked, cells_say, tenant, who, is_timed) in [
            (
                gpu(0, &idle),
                &no,
                ["Free"; 2],
                Tenant::Nobody,
                "Idle",
                true,
            ),
            (
                gpu(0, &none),
                &no,
                ["Free"; 2],
                Tenant::Nobody,
                "Idle",
                false,
            ),
            (
                gpu(0, &json!({ "available": false })),
                &no,
                ["In use"; 2],
                Tenant::Untold,
                "In use, and nobody holds it",
                false,
            ),
            (
                two("renter", "granted"),
                &no,
                [there, "Rented"],
                rented("two"),
                "Rented on two",
                true,
            ),
            // Only the marketplace showed that renter.
            (
                with_holds("two", true, &[]),
                &no,
                [there, "Rented"],
                rented("two"),
                "Rented on two",
                true,
            ),
            (
                two("renter", "pending"),
                &no,
                [there, "Being taken"],
                Tenant::Kept,
                taken,
                true,
            ),
            (
                two("standing", "pending"),
                &no,
                [there, "Being taken"],
                Tenant::Kept,
                taken,
                true,
            ),
            (
                two("standing", "granted"),
                &no,
                [there, "Kept for it"],
                Tenant::Kept,
                "Kept for two, no renter",
                true,
            ),
            // It is kept for them, and now a renter of theirs comes.
            (
                with_holds("two", false, &[kept("two"), asked("two")]),
                &no,
                [there, "Being taken"],
                Tenant::Kept,
                taken,
                true,
            ),
            // The same once they are there.
            (
                with_holds(
                    "two",
                    true,
                    &[kept("two"), hold("two", "renter", "granted")],
                ),
                &no,
                [there, "Rented"],
                rented("two"),
                "Rented on two",
                true,
            ),
            // A renter is on what is kept for somebody else, and one is there for whom another
            // has to make way.
            (
                with_holds("one", true, &[kept("two")]),
                &no,
                ["Rented", "Not given out"],
                rented("one"),
                "Rented on one",
                true,
            ),
            (
                with_holds("one", true, &[asked("two")]),
                &no,
                ["Rented", "Being taken"],
                rented("one"),
                "Rented on one",
                true,
            ),
            (
                with(two("renter", "granted"), &json!({ "index": null })),
                &no,
                ["Gone"; 2],
                rented("two"),
                "Rented on two",
                true,
            ),
            (
                with_holds("hostmux", false, &[test("granted")]),
                &no,
                ["Rehearsal"; 2],
                Tenant::Kept,
                "Tested by hostmux",
                true,
            ),
            (
                with_holds("hostmux", false, &[test("pending")]),
                &no,
                ["Rehearsal"; 2],
                Tenant::Kept,
                "Being taken by hostmux for a test",
                true,
            ),
            (
                with_holds("hostmux", true, &[test("granted")]),
                &no,
                ["Not sure"; 2],
                Tenant::Untold,
                not_sure,
                false,
            ),
            (
                with_holds("hostmux", true, &[test("granted")]),
                &met,
                ["Not sure", "Double booking"],
                Tenant::Untold,
                not_sure,
                false,
            ),
            (
                two("renter", "granted"),
                &both,
                ["Double booking"; 2],
                Tenant::Untold,
                twice,
                false,
            ),
            // Or one of several.
            (
                two("renter", "granted"),
                &many,
                ["Not sure", "Rented"],
                Tenant::Untold,
                "Not sure: this GPU or another one is taken twice",
                false,
            ),
            // Another GPU has the two.
            (
                two("renter", "granted"),
                &other,
                [there, "Rented"],
                rented("two"),
                "Rented on two",
                true,
            ),
        ] {
            let found = cells(std::slice::from_ref(&gpu), &watched(&none), booked);
            assert_eq!(words(&found), cells_say, "{gpu}");
            let card = tenure(&kit, &gpu, &list(booked));
            let is_known = card.2.is_some();
            assert_eq!(
                (card.0, &*card.1, is_known),
                (tenant, who, is_timed),
                "{gpu}"
            );
            // Nor does the cell of another marketplace say that it is kept while it is taken.
            for cell in &found {
                let is_kept = cell.says.contains("Kept for two") || cell.word == "Kept for it";
                assert!(!is_kept || who.starts_with("Kept"), "{gpu}: {}", cell.says);
            }
        }
    }

    /// Each other word that a cell can have, in the state that it is for.
    #[test]
    fn a_cell_says_what_is_so_and_no_more() {
        let none = json!({});
        let free = || gpu(0, &none);
        let rents = || held(0, "two", "renter", "granted");
        let elsewhere = || held(1, "two", "renter", "granted");
        let bad = json!({ "problem": { "kind": "failed", "message": "no block" } });
        let old = json!({ "blocks_whole_machine": null, "blocked": null, "off_market": null });
        let off = json!({ "off_market": true, "blocked": ["gpu-0"] });
        let whole = json!({ "blocks_whole_machine": true, "blocked": ["gpu-0", "gpu-1"] });
        let both = json!([{ "gpu": "gpu-0", "marketplaces": ["one", "two"] }]);
        let no = json!([]);
        let busy = || gpu(0, &json!({ "available": false }));
        let gone = || with(rents(), &json!({ "index": null }));
        let met = || {
            let renter = json!({ "rented": true });
            with(held(0, "hostmux", "rehearsal", "granted"), &renter)
        };
        // Two waits for a renter of one's to make way.
        let waits = || {
            let own = json!({ "holder": "one", "class": "interruptible", "rented": true,
                "available": false, "holds": [hold("two", "renter", "pending")] });
            gpu(0, &own)
        };
        for (gpus, more, twice, expected) in [
            (vec![free()], &none, &no, ["Free", "Free"]),
            (vec![free()], &bad, &no, ["Not sure", "Free"]),
            (vec![free()], &old, &no, ["Not sure", "Free"]),
            (vec![free()], &off, &no, ["Not on offer", "Free"]),
            (vec![rents()], &bad, &no, ["Not sure", "Rented"]),
            (vec![rents()], &old, &no, ["Not sure", "Rented"]),
            (vec![rents()], &off, &no, ["Not on offer", "Rented"]),
            (vec![rents()], &none, &both, ["Double booking"; 2]),
            (vec![met()], &none, &no, ["Not sure"; 2]),
            (vec![gone()], &none, &no, ["Gone"; 2]),
            (vec![busy()], &none, &no, ["In use"; 2]),
            (vec![waits()], &none, &no, ["Rented", "Being taken"]),
            // Another GPU is taken. A marketplace that is blocked as a whole has none left.
            (vec![free(), elsewhere()], &none, &no, ["Free", "Free"]),
            (
                vec![free(), elsewhere()],
                &whole,
                &no,
                ["Blocked by hostmux", "Free"],
            ),
            (vec![free(), elsewhere()], &old, &no, ["Not sure", "Free"]),
        ] {
            let found = cells(&gpus, &watched(more), twice);
            assert_eq!(words(&found), expected, "{gpus:?} {more}");
        }
        // A renter of its own does not block it.
        let own = [free(), held(1, "one", "standing", "granted")];
        let whole = json!({ "blocks_whole_machine": true });
        assert_eq!(cells(&own, &watched(&whole), &no)[0].word, "Free");
    }
}
