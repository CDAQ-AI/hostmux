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
fn cell(
    kit: &Kit,
    marketplace: &Value,
    gpu: &Value,
    all: &[Value],
    twice: &[Value],
    now: Timestamp,
) -> Cell {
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
            // The coordinator asks for the block first, and grants the hold once it is there.
            let is_there = gpu["rented"] == true || is_only_kept(gpu);
            match (is_watched, is_well) {
                (true, true) if !is_there => cell(Has::Blocked, "Being blocked", whose),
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
            // A hold of another marketplace, or a rehearsal's, on any GPU of the machine.
            let is_other = |gpu: &Value| {
                let holder = &gpu["holder"];
                let holds = list(&gpu["holds"]);
                let mut whose = holds.iter().map(|it| &it["marketplace"]).chain([holder]);
                whose.any(|it| !it.is_null() && it != name)
            };
            match (
                all.iter().find(|it| is_other(it)),
                &marketplace["blocks_whole_machine"],
            ) {
                (None, _) | (_, Value::Bool(false)) => {
                    cell(Has::Free, "Free", "Nobody has it".to_owned())
                }
                (Some(other), Value::Bool(true)) => {
                    let says = format!(
                        "Nobody has it. The whole machine is blocked here because of {}",
                        named(other)
                    );
                    cell(Has::Blocked, "Blocked by hostmux", says)
                }
                // An older coordinator does not say it.
                (Some(_), _) => {
                    let says = "Nobody has it. Whether it is blocked here because of another GPU \
                                is not known";
                    cell(Has::Untold, "Not sure", says.to_owned())
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::from_unix(1_000_000);

    /// The cell of the first GPU for a marketplace that is watched, and for one whose agent asks.
    fn cells(gpus: &Value, watched: &Value, twice: &Value) -> [Cell; 2] {
        let kit = Kit::new(Vec::new(), |_| true, Vec::new());
        let mut one = json!({ "marketplace": "one", "watched": true, "problem": null,
            "blocks_whole_machine": false, "can_take_holds": null, "needs_repair": [] });
        for (name, value) in watched.as_object().expect("an object") {
            one[name] = value.clone();
        }
        let two = json!({ "marketplace": "two", "watched": false, "problem": null,
            "can_take_holds": true, "needs_repair": [] });
        let gpus = list(gpus);
        [one, two].map(|it| cell(&kit, &it, &gpus[0], &gpus, &list(twice), NOW))
    }

    fn gpu(index: u32, more: &Value) -> Value {
        let mut gpu = json!({ "id": format!("gpu-{index}"), "index": index, "available": true,
            "holder": null, "class": null, "since": null, "rented": null, "holds": [] });
        for (name, value) in more.as_object().expect("an object") {
            gpu[name] = value.clone();
        }
        gpu
    }

    /// Each word that a cell can have, in the state that it is for.
    #[test]
    fn a_cell_says_what_is_so_and_no_more() {
        let none = json!({});
        let free = gpu(0, &none);
        let hold = |kind: &str, of: &str| json!([{ "marketplace": of, "kind": kind }]);
        let taken = |rented: bool, kind: &str| {
            json!({ "holder": "two", "class": "on_demand", "available": false,
                "rented": rented, "holds": hold(kind, "two") })
        };
        let rents = gpu(0, &taken(true, "rental"));
        let asks = gpu(0, &taken(false, "rental"));
        let kept = gpu(0, &taken(false, "standing"));
        let tests = json!({ "rented": false, "available": false,
            "holds": hold("rehearsal", "hostmux") });
        let tests = gpu(0, &tests);
        let elsewhere = gpu(1, &taken(true, "rental"));
        let whole = json!({ "blocks_whole_machine": true });
        let old = json!({ "blocks_whole_machine": null });
        let bad = json!({ "problem": { "kind": "failed", "message": "no block" } });
        let gone = gpu(0, &json!({ "index": null }));
        let busy = gpu(0, &json!({ "available": false }));
        let both = json!([{ "gpu": "gpu-0", "marketplaces": ["one", "two"] }]);
        let no = json!([]);
        for (gpus, watched, twice, words) in [
            (json!([free]), &none, &no, ["Free", "Free"]),
            (json!([rents]), &none, &no, ["Blocked by hostmux", "Rented"]),
            (json!([rents]), &bad, &no, ["Not sure", "Rented"]),
            (json!([rents]), &none, &both, ["Double booking"; 2]),
            (json!([asks]), &none, &no, ["Being blocked", "Being taken"]),
            (
                json!([kept]),
                &none,
                &no,
                ["Blocked by hostmux", "Kept for it"],
            ),
            (json!([tests]), &none, &no, ["Rehearsal"; 2]),
            (json!([gone]), &none, &no, ["Gone"; 2]),
            (json!([busy]), &none, &no, ["In use"; 2]),
            (json!([free]), &bad, &no, ["Not sure", "Free"]),
            // Another GPU is taken. A marketplace that is blocked as a whole has none left.
            (json!([free, elsewhere]), &none, &no, ["Free", "Free"]),
            (
                json!([free, elsewhere]),
                &whole,
                &no,
                ["Blocked by hostmux", "Free"],
            ),
            (json!([free, elsewhere]), &old, &no, ["Not sure", "Free"]),
        ] {
            let cells = cells(&gpus, watched, twice);
            let found = cells.each_ref().map(|it| it.word.as_str());
            assert_eq!(found, words, "{gpus} {watched}");
        }
        // A renter of its own does not block it.
        let own = gpu(
            1,
            &json!({ "holder": "one", "rented": true, "class": "on_demand" }),
        );
        let [one, _] = cells(&json!([free, own]), &whole, &no);
        assert_eq!(one.word, "Free");
    }
}
