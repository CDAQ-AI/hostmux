//! `status` for the web page: the same picture, as a sentence and a grid of GPUs by marketplaces.
//!
//! [`super::status`] looks and judges. Here is only how it is put, so the page never says that
//! something is well where the command does not.

use serde_json::{Value, json};

use super::status::{
    ALERTS, Picture, as_line, cannot_be_told, in_a_word, is_only_kept, list, look_at, needs_repair,
    text, time, title, who_has,
};
use super::upgrade::newer;
use super::verify::in_words;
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

/// One GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuNow {
    /// What it is called.
    pub name: String,
    /// The model.
    pub model: String,
    /// Who has it, as `status` says it.
    pub says: String,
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
    /// `hostmux setup`.
    Setup,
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
    of(&look_at(look, kit, now), kit, now)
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
    let twice = list(&report["double_bookings"]);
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
            cells: cells.map(|gpu| cell(kit, it, gpu, &twice, now)).collect(),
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
        standing: picture.standing(),
        headline: headline(picture, kit, gpus.as_deref()),
        problems,
        ways,
        gpus: gpus.as_ref().map(|gpus| {
            let gpus = gpus.iter().map(|gpu| GpuNow {
                name: named(gpu),
                model: match gpu["name"].is_string() {
                    true => text(&gpu["name"]),
                    false => text(&gpu["id"]),
                },
                says: who_has(kit, gpu, now),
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
    if !list(&report["double_bookings"]).is_empty() {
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

/// What one marketplace has of one GPU. The coordinator says who has it. Whether the machine is
/// listed there only the marketplace knows, which nobody asks for this.
fn cell(kit: &Kit, marketplace: &Value, gpu: &Value, twice: &[Value], now: Timestamp) -> Cell {
    let cell = |has, word: &str, says: String| Cell {
        has,
        word: word.to_owned(),
        says,
    };
    let name = &marketplace["marketplace"];
    let is_watched = marketplace["watched"] == true;
    // What is wrong there can be that a block could not be made.
    let is_well = marketplace["problem"].is_null();
    let is_booked =
        |it: &&Value| it["gpu"] == gpu["id"] && list(&it["marketplaces"]).contains(name);
    if twice.iter().any(|it| is_booked(&it)) {
        let says = "Renters of two marketplaces are on this GPU".to_owned();
        return cell(Has::Twice, "Double booking", says);
    }
    let holds = list(&gpu["holds"]);
    if gpu["rented"] == false && holds.iter().any(|it| it["kind"] == "rehearsal") {
        let says = "hostmux holds it, to show that sharing works".to_owned();
        return cell(Has::Off, "Rehearsal", says);
    }
    let since = super::status::ago(time(&gpu["since"]), now);
    match gpu["holder"].as_str() {
        Some(holder) if name == holder => {
            let class = text(&gpu["class"]).replace('_', "-");
            if gpu["rented"] == true {
                cell(Has::Rented, "Rented", format!("{class}, {since}"))
            } else if is_only_kept(gpu) {
                let says = format!("No renter is on it, {since}");
                cell(Has::Kept, "Kept for it", says)
            } else {
                cell(Has::Kept, "Being taken", format!("{class}, {since}"))
            }
        }
        Some(holder) => {
            let who = title(kit, &text(&json!(holder)));
            let whose = match (gpu["rented"] == true, is_only_kept(gpu)) {
                (true, _) => format!("Rented on {who}"),
                (_, true) => format!("Kept for {who}"),
                _ => format!("Being taken for {who}"),
            };
            match (is_watched, is_well) {
                (true, true) => cell(Has::Blocked, "Blocked by hostmux", whose),
                (true, false) => {
                    let says = format!("{whose}. Whether it is blocked here is not sure");
                    cell(Has::Untold, "Not sure", says)
                }
                (false, _) => {
                    let says = format!("{whose}. hostmux gives it to nobody else");
                    cell(Has::Blocked, "Not given out", says)
                }
            }
        }
        None if gpu["index"].is_null() => cell(Has::Off, "Gone", String::new()),
        None if gpu["available"] != true => {
            let says = "Nobody holds it, and something still runs on it".to_owned();
            cell(Has::Off, "In use", says)
        }
        None if is_watched && !is_well => {
            let says = "Something is wrong here, which is said above".to_owned();
            cell(Has::Untold, "Not sure", says)
        }
        None if is_watched => {
            let says = "hostmux blocks nothing here".to_owned();
            cell(Has::Free, "Free", says)
        }
        None if marketplace["can_take_holds"] == true => {
            cell(Has::Free, "Free", "Its agent can get it".to_owned())
        }
        None => cell(
            Has::Off,
            "Not given out",
            "Its agent gets none now".to_owned(),
        ),
    }
}
