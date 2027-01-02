//! `status`: who has each GPU, how each marketplace stands, and what has to be put right.
//!
//! The coordinator knows most of it, and is asked through its local interface. If it does
//! not answer, the machine is looked at here, so that what is wrong is still named. No
//! marketplace is asked.

use std::collections::BTreeSet;
use std::io::{self, Write};

use serde::Serialize;
use serde_json::{Value, json};

use super::repair::{
    A_MINUTE, Seen, Settings, applied, does_not_run, other_settings, troubles_of_a_running,
};
use super::upgrade::{newer, stopped_on_its_way};
use super::verify::in_words;
use super::{book_of, exit_of, half_done, kept_for_nobody, options, show, usage};
use crate::cli::{Exit, Session};
use crate::clock::{SystemClock, Timestamp};
use crate::coordinator::book::{Book, Sharing};
use crate::coordinator::view::HoldView;
use crate::engine::host::{Found, Look};
use crate::engine::record::{Listing, Record, RecordError, Row, State};
use crate::engine::{Probe, record};
use crate::local::client::Silence;
use crate::recipe::goes_by::GoesBy;
use crate::recipe::machine::NAME;
use crate::recipe::{Kit, REPAIR, SETTINGS_ANEW, Standing};
use crate::secret::keep_out_of_dumps;
use crate::service::{self, Named, alerts};
use crate::text::printable;
use crate::{CREDIT, VERSION};

/// How old the coordinator's last look may be, in seconds. A look asks every marketplace,
/// and one that is slow can take a minute or more.
const OLDEST_LOOK: u64 = 600;
/// How many of the last alerts a person is shown.
pub(super) const ALERTS: usize = 5;

/// The whole answer, for a program. What the coordinator knows is as its interface has it.
#[derive(Serialize)]
struct Document<'a> {
    format: u32,
    hostmux: &'a str,
    status: Standing,
    /// What is wrong, each in a sentence.
    problems: Vec<&'a str>,
    /// What is good to know and needs nobody.
    notes: Vec<&'a str>,
    /// Whether the coordinator runs. `null` if it cannot be told.
    coordinator_runs: Option<bool>,
    /// When it last looked at the machine and the marketplaces.
    looked_at: &'a Value,
    /// When it last looked at the steps of setup.
    checked_at: &'a Value,
    marketplaces: &'a [Value],
    /// `null` if the coordinator does not say.
    gpus: &'a Value,
    /// Every hold, with its age in seconds. While the coordinator does not run, those that
    /// it wrote down last. `null` if that cannot be told.
    holds: Option<&'a [Value]>,
    sharing: Option<Sharing>,
    /// The steps of setup that do not hold.
    repairs: &'a [Value],
    /// The steps that could not be looked at.
    unclear: &'a [Value],
    double_bookings: &'a [Value],
    /// The double bookings of which nobody knows the GPU.
    too_many_rented: &'a [Value],
    /// The last alerts.
    alerts: &'a [Value],
    /// The host's own command for alerts.
    alert_command: Option<String>,
}

/// What `status` found.
pub(super) struct Picture {
    pub(super) runs: Option<bool>,
    /// It does not run, and systemd is at work on it.
    pub(super) is_changing: bool,
    /// The coordinator's own answer.
    pub(super) report: Option<Value>,
    pub(super) marketplaces: Vec<Value>,
    pub(super) holds: Option<Vec<Value>>,
    pub(super) sharing: Option<Sharing>,
    pub(super) repairs: Vec<Value>,
    pub(super) unclear: Vec<Value>,
    pub(super) alert_command: Option<String>,
    pub(super) problems: Vec<(Standing, String)>,
    /// What is good to know and needs nobody.
    pub(super) notes: Vec<String>,
}

pub(super) fn list(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

/// An answer of the coordinator's with every text in it fit to be shown.
fn fit(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(printable(&text)),
        Value::Array(all) => all.into_iter().map(fit).collect(),
        Value::Object(all) => all.into_iter().map(|(name, it)| (name, fit(it))).collect(),
        other => other,
    }
}

/// A text of the coordinator's, fit to be shown.
pub(super) fn text(value: &Value) -> String {
    printable(value.as_str().unwrap_or_default())
}

pub(super) fn names(kit: &Kit, value: &Value) -> String {
    let names = value.as_array().into_iter().flatten();
    let names: Vec<String> = names.map(|name| title(kit, &text(name))).collect();
    names.join(" and ")
}

pub(super) fn title(kit: &Kit, name: &str) -> String {
    let entry = kit.entry(name);
    entry.map_or_else(|| name.to_owned(), |entry| entry.title.clone())
}

pub(super) fn time(value: &Value) -> Option<Timestamp> {
    serde_json::from_value(value.clone()).ok()
}

/// Where the coordinator answers, by its settings, or by setup's if they cannot be read.
pub(super) fn socket(look: &dyn Look) -> String {
    match look.find(service::SETTINGS) {
        Ok(Found::File(file)) => service::socket(&file.bytes),
        _ => service::SOCKET.to_owned(),
    }
}

/// How long ago that was, for a person.
pub(super) fn ago(since: Option<Timestamp>, now: Timestamp) -> String {
    let Some(since) = since else {
        return "for a time that cannot be told".to_owned();
    };
    let seconds = now.unix().saturating_sub(since.unix());
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("for {seconds} s"),
        (0, 0, minutes) => format!("for {minutes} min"),
        (0, hours, minutes) => format!("for {hours} h {minutes} min"),
        (days, hours, _) => format!("for {days} d {hours} h"),
    }
}

/// `hostmux status`: shows how everything stands. It changes nothing.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn status(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // Without a coordinator it looks at the coordinator's key itself.
    keep_out_of_dumps()?;
    let Some(options) = options(args, &["--json", "--changes"]) else {
        return usage(session, "status");
    };
    let look = session.hosts.look();
    if options.changes {
        return changes(&*look, options.json, session.out, session.err);
    }
    let clock = SystemClock::default();
    let now = session.clock.unwrap_or(&clock).now();
    let mut picture = look_at(&*look, kit, now);
    picture.notes.extend(newer(&*look, kit));
    let standing = picture.standing();
    if options.json {
        let report = picture.report.as_ref().unwrap_or(&Value::Null);
        let document = Document {
            format: 1,
            hostmux: VERSION,
            status: standing,
            problems: picture.problems.iter().map(|it| it.1.as_str()).collect(),
            notes: picture.notes.iter().map(String::as_str).collect(),
            coordinator_runs: picture.runs,
            looked_at: &report["looked_at"],
            checked_at: &report["checked_at"],
            marketplaces: &picture.marketplaces,
            gpus: &report["gpus"],
            holds: picture.holds.as_deref(),
            sharing: picture.sharing,
            repairs: &picture.repairs,
            unclear: &picture.unclear,
            double_bookings: &list(&report["double_bookings"]),
            too_many_rented: &list(&report["too_many_rented"]),
            alerts: &list(&report["alerts"]),
            alert_command: picture.alert_command,
        };
        writeln!(session.out, "{}", serde_json::to_string(&document)?)?;
        return Ok(exit_of(standing));
    }
    write(session.out, kit, &picture, now)?;
    for (_, why) in &picture.problems {
        show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
    }
    Ok(exit_of(standing))
}

/// Reads everything.
pub(super) fn look_at(look: &dyn Look, kit: &Kit, now: Timestamp) -> Picture {
    let service = look.service(NAME).ok();
    let mut picture = Picture {
        runs: service.map(|service| service.is_active),
        is_changing: service.is_some_and(|service| service.is_changing),
        report: None,
        marketplaces: Vec::new(),
        holds: None,
        sharing: None,
        repairs: Vec::new(),
        unclear: Vec::new(),
        alert_command: None,
        problems: Vec::new(),
        notes: Vec::new(),
    };
    let settings = service::SETTINGS;
    let hint = match look.is_root() {
        true => "",
        false => ". Run this with `sudo`",
    };
    let problem = match look.find(settings) {
        Ok(Found::File(file)) => match service::entries(&file.bytes) {
            Ok(entries) => {
                picture.see(look, kit, now, &file.bytes, &entries);
                None
            }
            Err(why) => {
                let why = format!("{settings}: {why}. {SETTINGS_ANEW}");
                Some((Standing::NeedsAttention, why))
            }
        },
        Ok(Found::Nothing) => {
            let is_lost = Record::read(look).is_ok_and(|it| it.last_text(settings).is_some());
            // Setup writes other settings, and ends no hold.
            if let (true, true, Ok(book)) = (is_lost, look.is_root(), book_of(look)) {
                picture.holds = Some(written_down(&book, now));
            }
            let why = match is_lost {
                true => format!(
                    "{settings} is not there, and the coordinator does not start without it. \
                     `hostmux setup` writes it again"
                ),
                false
                    if Record::read(look)
                        .is_ok_and(|it| it.changes.iter().any(Row::is_install)) =>
                {
                    "hostmux is not set up on this machine yet. Setup has installed what was \
                     missing, or a part of it. If that was NVIDIA's driver, start the machine \
                     again first. `hostmux setup` goes on with it"
                        .to_owned()
                }
                false => {
                    "hostmux is not set up on this machine. `hostmux setup` does it".to_owned()
                }
            };
            Some((Standing::NeedsAttention, why))
        }
        Ok(_) => {
            let why = format!("{settings} is no plain file");
            Some((Standing::NeedsAttention, why))
        }
        Err(error) => Some((Standing::Failed, format!("{settings}: {error}{hint}"))),
    };
    picture.problems.extend(problem);
    if look.is_root() {
        picture.problems.extend(stopped_on_its_way(look));
    }
    picture
}

impl Picture {
    /// What `status` exits with, in a word.
    pub(super) fn standing(&self) -> Standing {
        let worst = self.problems.iter().map(|it| it.0).max();
        worst.unwrap_or(Standing::Ready)
    }

    fn note(&mut self, standing: Standing, why: impl Into<String>) {
        self.problems.push((standing, why.into()));
    }

    /// Everything about a machine that is set up with these settings, which were read before the
    /// coordinator is asked by which ones it goes.
    fn see(
        &mut self,
        look: &dyn Look,
        kit: &Kit,
        now: Timestamp,
        settings: &[u8],
        entries: &[Named],
    ) {
        let attention = Standing::NeedsAttention;
        // One that does not answer is told as that.
        let mut goes_by = GoesBy::Untold;
        match look.read_coordinator(&service::socket(settings), "/v1/report") {
            Ok((200, report)) if report["marketplaces"].is_array() => {
                goes_by = GoesBy::told(&report["status"], settings);
                self.take(kit, now, fit(report), entries);
                self.look_at_the_next_start(look, kit, settings, goes_by);
            }
            Ok((403, _)) => self.note(
                Standing::Failed,
                "the coordinator tells this to root alone. Run this with `sudo`",
            ),
            Ok((status, _)) => {
                let advice = match kit.comes_up(look, &[]) {
                    Ok(()) => format!(
                        "`systemctl restart {NAME}` starts the one that is installed, and keeps \
                         every hold"
                    ),
                    Err(why) => format!("do not start it again before this is put right: {why}"),
                };
                self.note(
                    Standing::Failed,
                    format!(
                        "the coordinator answered with status {status}. It may be of another \
                         version of hostmux: {advice}"
                    ),
                );
            }
            Err(Silence::NotAsked(why) | Silence::Unclear(why)) => {
                match self.runs {
                    Some(false) => self.note(attention, does_not_run(kit, look, self.is_changing)),
                    _ if !look.is_root() => {
                        self.note(Standing::Failed, format!("{why}. Run this with `sudo`"));
                    }
                    _ => {
                        let again = match kit.comes_up(look, &[]) {
                            Ok(()) => format!(
                                ". If it stays so, `systemctl restart {NAME}` starts it again, and \
                                 keeps every hold"
                            ),
                            Err(_) => String::new(),
                        };
                        self.note(Standing::Failed, format!("{why}. {A_MINUTE}{again}"));
                    }
                }
                self.look_without_it(look, kit, now, entries);
            }
        }
        if look.is_root() {
            let record = match Record::read(look) {
                Ok(record) => record,
                Err(error) => {
                    // Without it nobody can tell whether the settings are setup's last.
                    self.note(Standing::Failed, error.to_string());
                    Record::default()
                }
            };
            let seen: Seen = Ok(Some(Settings::of(settings, &record, goes_by)));
            match other_settings(kit, look, &record, &seen) {
                Some((Standing::Ready, why)) => self.notes.push(why),
                Some((standing, why)) => self.note(standing, why),
                None => {}
            }
            let is_connected = |name: &str| entries.iter().any(|it| it.name == name);
            let kept = kept_for_nobody(kit, look, &is_connected, "");
            let left = half_done(kit, look, &record, &is_connected);
            for why in left.into_iter().chain(kept) {
                self.note(attention, why);
            }
        }
        match alerts::command(look, &format!("/etc/{NAME}/{}", alerts::FILE)) {
            Ok(command) => {
                self.alert_command = command.map(|it| it.to_string_lossy().into_owned());
            }
            Err(why) => self.note(attention, format!("no command is given the alerts: {why}")),
        }
        if !self.repairs.is_empty() {
            let steps: Vec<String> = self.repairs.iter().map(|it| text(&it["step"])).collect();
            let why = format!(
                "what setup did does not hold any more, at {}. New holds that need it are refused",
                steps.join(" and ")
            );
            self.note(attention, why);
        }
        if !self.unclear.is_empty() {
            let steps: Vec<String> = self.unclear.iter().map(|it| text(&it["step"])).collect();
            let why = format!(
                "whether what setup did still holds cannot be told, at {}",
                steps.join(" and ")
            );
            self.note(attention, why);
        }
    }

    /// What the coordinator cannot say of itself: whether it would come up again. Only root can
    /// read all that a start needs.
    fn look_at_the_next_start(
        &mut self,
        look: &dyn Look,
        kit: &Kit,
        settings: &[u8],
        goes_by: GoesBy,
    ) {
        if look.is_root() {
            let record = Record::read(look).unwrap_or_default();
            let seen: Seen = Ok(Some(Settings::of(settings, &record, goes_by)));
            for why in troubles_of_a_running(kit, look, &record, &seen) {
                self.note(Standing::NeedsAttention, why);
            }
        }
    }

    /// Takes in what the coordinator says.
    fn take(&mut self, kit: &Kit, now: Timestamp, mut report: Value, entries: &[Named]) {
        let attention = Standing::NeedsAttention;
        let usage = report["usage"].take();
        for gpu in report["gpus"].as_array_mut().into_iter().flatten() {
            let since = &usage["idle_since"][text(&gpu["id"])];
            if gpu["holder"].is_null() && since.is_string() {
                gpu["idle_since"] = since.clone();
            }
        }
        if usage["record_error"].is_string() {
            let why = format!(
                "the rental record cannot be written, so `hostmux usage` does not show all that \
                 happens now. Holds go on as before: {}",
                text(&usage["record_error"])
            );
            self.note(attention, why);
        }
        self.runs = Some(true);
        self.marketplaces = list(&report["marketplaces"]);
        self.repairs = list(&report["repairs"]);
        self.unclear = list(&report["unclear"]);
        self.sharing = serde_json::from_value(report["status"]["sharing"].clone()).ok();
        let mut known = BTreeSet::new();
        let holds = list(&report["gpus"]);
        let holds = holds.iter().flat_map(|gpu| list(&gpu["holds"]));
        let holds = holds.filter(|hold| known.insert(hold["id"].to_string()));
        self.holds = report["gpus"]
            .is_array()
            .then(|| holds.map(|hold| with_age(hold, now)).collect());
        for booked in list(&report["double_bookings"]) {
            let who = names(kit, &booked["marketplaces"]);
            let gpu = text(&booked["gpu"]);
            let why = format!("DOUBLE BOOKING: {gpu} has a renter of {who}");
            self.note(attention, why);
        }
        for many in list(&report["too_many_rented"]) {
            let who = title(kit, &text(&many["marketplace"]));
            let gpus: Vec<String> = list(&many["gpus"]).iter().map(text).collect();
            let why = format!(
                "DOUBLE BOOKING: {who} rented out more GPUs than others have left, and does not \
                 say which. So at least one of these is taken twice: {}",
                gpus.join(", ")
            );
            self.note(attention, why);
        }
        for (field, what) in [
            ("machine_error", "the GPUs cannot be read"),
            (
                "storage_error",
                "the coordinator cannot write to its directory",
            ),
        ] {
            if report[field].is_string() {
                let why = format!("{what}, so no hold is granted: {}", text(&report[field]));
                self.note(attention, why);
            }
        }
        for marketplace in self.marketplaces.clone() {
            let problem = &marketplace["problem"];
            if problem.is_null() {
                continue;
            }
            let name = text(&marketplace["marketplace"]);
            let what_to_do = match problem["kind"].as_str() {
                Some("key_refused") => {
                    let mut entries = entries.iter();
                    let entry = entries.find(|entry| entry.name == name);
                    let file = entry.and_then(|entry| entry.entry["key_file"].as_str());
                    let file = file.unwrap_or("its key file");
                    format!(". Make a new key there, remove {file}, and run `hostmux setup` again")
                }
                _ => String::new(),
            };
            let (name, message) = (title(kit, &name), text(&problem["message"]));
            let why = match problem["stops_holds"] == json!(false) {
                true => format!(
                    "a hold was refused because of {name}, and others are still granted: {message}"
                ),
                false => format!("no hold is granted because of {name}: {message}"),
            };
            self.note(attention, why + &what_to_do);
        }
        if self
            .sharing
            .is_some_and(|it| it.state == crate::coordinator::book::Proof::Failed)
        {
            self.note(
                attention,
                "a rehearsal failed, so no hold is granted until one passes: `hostmux verify \
                 --rehearse`",
            );
        }
        let looked_at = time(&report["looked_at"]);
        match looked_at {
            None => self.note(
                attention,
                "the coordinator has not finished a first look at the marketplaces yet. Ask again \
                 in a minute",
            ),
            Some(at) if now.unix() > at.unix() + OLDEST_LOOK => self.note(
                attention,
                format!(
                    "the coordinator has not finished a look at the marketplaces {}. What is shown \
                     is as old as that",
                    ago(looked_at, now)
                ),
            ),
            Some(_) => {}
        }
        self.report = Some(report);
    }

    /// What can be told while the coordinator does not answer.
    fn look_without_it(&mut self, look: &dyn Look, kit: &Kit, now: Timestamp, entries: &[Named]) {
        match book_of(look) {
            Ok(book) => {
                self.sharing = Some(book.sharing);
                self.holds = Some(written_down(&book, now));
            }
            Err((standing, why)) => self.note(standing, why),
        }
        let record = Record::read(look).unwrap_or_default();
        let applied = match applied(kit, look) {
            Ok(applied) => applied,
            Err((standing, why)) => return self.note(standing, why),
        };
        let everyone: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
        for step in applied {
            let serves = match step.setting.marketplaces.is_empty() {
                true => everyone.clone(),
                false => step.setting.marketplaces,
            };
            let (does, fix, probe) = match step.kept {
                Some(kept) => (kept.says, kept.fix, (kept.probe)(look, &record)),
                None => {
                    let why = "this build of hostmux does not know the step".to_owned();
                    ("", REPAIR, Probe::Unknown(why))
                }
            };
            let view = |why: String, command: Option<&str>| {
                json!({
                    "step": step.setting.step,
                    "does": does,
                    "marketplaces": serves,
                    "since": Value::Null,
                    "why": why,
                    "command": command,
                })
            };
            match probe {
                Probe::Satisfied => {}
                Probe::Needed(changes) => {
                    let places: Vec<String> = changes.iter().map(|it| it.place()).collect();
                    let why = format!("{} is not as setup left it", places.join(" and "));
                    self.repairs.push(view(why, Some(fix)));
                }
                Probe::Blocked(why) => self.repairs.push(view(why, Some(fix))),
                Probe::Unknown(why) => self.unclear.push(view(why, None)),
            }
        }
        let marketplaces = entries.iter().map(|entry| {
            let needs = |step: &&Value| list(&step["marketplaces"]).contains(&json!(entry.name));
            let steps = self.repairs.iter().filter(needs);
            json!({
                "marketplace": entry.name,
                "watched": entry.is_watched,
                "can_take_holds": (!entry.is_watched).then_some(false),
                "problem": Value::Null,
                "needs_repair": steps.map(|step| &step["step"]).collect::<Vec<_>>(),
            })
        });
        self.marketplaces = marketplaces.collect();
    }
}

/// The holds that the coordinator wrote down last.
fn written_down(book: &Book, now: Timestamp) -> Vec<Value> {
    let holds = book.holds.iter().map(|hold| {
        let hold = serde_json::to_value(HoldView::of_the_book(hold));
        with_age(fit(hold.unwrap_or_default()), now)
    });
    holds.collect()
}

fn with_age(mut hold: Value, now: Timestamp) -> Value {
    let age = time(&hold["since"]).map(|since| now.unix().saturating_sub(since.unix()));
    hold["age_s"] = json!(age);
    hold
}

fn write(out: &mut dyn Write, kit: &Kit, picture: &Picture, now: Timestamp) -> io::Result<()> {
    writeln!(out, "hostmux {VERSION}")?;
    writeln!(out, "{CREDIT}")?;
    if !picture.marketplaces.is_empty() {
        writeln!(out, "\nMarketplaces:")?;
    }
    for marketplace in &picture.marketplaces {
        let name = title(kit, &text(&marketplace["marketplace"]));
        let how = in_a_word(marketplace, picture.report.is_some());
        show::wrapped(out, "  ", &format!("{name}: {how}."))?;
    }
    if let Some(report) = &picture.report {
        write_gpus(out, kit, report, now)?;
    }
    if let Some(holds) = &picture.holds {
        match (holds.is_empty(), picture.report.is_some()) {
            (true, true) => writeln!(out, "\nHolds: none.")?,
            (true, false) => writeln!(out, "\nHolds that the coordinator wrote down last: none.")?,
            (false, true) => writeln!(out, "\nHolds:")?,
            (false, false) => writeln!(out, "\nHolds that the coordinator wrote down last:")?,
        }
        for hold in holds {
            show::wrapped(out, "  - ", &as_line(kit, hold, now))?;
        }
    }
    if let Some(sharing) = picture.sharing {
        writeln!(out)?;
        show::wrapped(out, "", &in_words(sharing))?;
    }
    if !picture.repairs.is_empty() {
        writeln!(out, "\nNeeds repair:")?;
    }
    for step in &picture.repairs {
        let text = needs_repair(kit, step, now);
        show::wrapped(out, "  - ", &text)?;
    }
    if !picture.unclear.is_empty() {
        writeln!(out, "\nCannot be told:")?;
    }
    for step in &picture.unclear {
        let text = cannot_be_told(kit, step);
        show::wrapped(out, "  - ", &text)?;
    }
    if let Some(report) = &picture.report {
        let alerts = list(&report["alerts"]);
        if !alerts.is_empty() {
            writeln!(out, "\nThe last alerts since the coordinator started:")?;
        }
        for alert in alerts.iter().rev().take(ALERTS).rev() {
            let text = format!("{} {}", text(&alert["at"]), text(&alert["message"]));
            show::wrapped(out, "  - ", &text)?;
        }
    }
    for note in &picture.notes {
        writeln!(out)?;
        show::wrapped(out, "", &format!("{note}."))?;
    }
    let to = match &picture.alert_command {
        Some(command) => format!(" and to {command}"),
        None => String::new(),
    };
    if !picture.marketplaces.is_empty() {
        writeln!(out)?;
        let text = format!("Alerts go to the service's log, `journalctl -u {NAME}`{to}.");
        show::wrapped(out, "", &text)?;
    }
    Ok(())
}

/// A step that does not hold any more, with what puts it right.
pub(super) fn needs_repair(kit: &Kit, step: &Value, now: Timestamp) -> String {
    let since = time(&step["since"]).map(|since| format!(" {}", ago(Some(since), now)));
    format!(
        "{}, which {} needs, does not hold{}: {}. {}",
        text(&step["step"]),
        names(kit, &step["marketplaces"]),
        since.unwrap_or_default(),
        text(&step["why"]),
        format_args!("To put it right: `sudo {}`", text(&step["command"])),
    )
}

/// A step that could not be looked at.
pub(super) fn cannot_be_told(kit: &Kit, step: &Value) -> String {
    format!(
        "whether {} still holds, which {} needs: {}",
        text(&step["step"]),
        names(kit, &step["marketplaces"]),
        text(&step["why"]),
    )
}

/// How a marketplace stands.
pub(super) fn in_a_word(marketplace: &Value, is_known: bool) -> String {
    let steps: Vec<String> = list(&marketplace["needs_repair"])
        .iter()
        .map(text)
        .collect();
    let is_watched = marketplace["watched"] == json!(true);
    let mut how = Vec::new();
    if !steps.is_empty() {
        how.push(format!("needs repair, at {}", steps.join(" and ")));
    }
    if !marketplace["problem"].is_null() {
        how.push(text(&marketplace["problem"]["message"]));
    }
    if !is_known {
        how.push("not known, because the coordinator does not answer".to_owned());
    } else if is_watched && how.is_empty() {
        how.push("works. hostmux watches it and blocks there what others have".to_owned());
    } else if !is_watched {
        how.push(match marketplace["can_take_holds"] == json!(true) {
            // The coordinator hears of an agent only when that asks.
            true => "connected. hostmux answers its agent when it asks. Whether the agent runs is \
                     not known here"
                .to_owned(),
            false => "its agent asks hostmux for each GPU, and gets none now".to_owned(),
        });
    }
    how.join("; ")
}

fn write_gpus(out: &mut dyn Write, kit: &Kit, report: &Value, now: Timestamp) -> io::Result<()> {
    if !report["gpus"].is_array() {
        return writeln!(out, "\nGPUs: they cannot be read.");
    }
    writeln!(out, "\nGPUs:")?;
    for gpu in list(&report["gpus"]) {
        let index = match gpu["index"].as_u64() {
            Some(index) => index.to_string(),
            None => "gone".to_owned(),
        };
        let what = match gpu["name"].is_string() {
            true => format!("{} ({})", text(&gpu["name"]), text(&gpu["id"])),
            false => text(&gpu["id"]),
        };
        let who = who_has(kit, &gpu, now);
        show::wrapped(out, &format!("  {index}: "), &format!("{what}: {who}"))?;
    }
    Ok(())
}

/// Who has a GPU, and since when.
pub(super) fn who_has(kit: &Kit, gpu: &Value, now: Timestamp) -> String {
    match gpu["holder"].as_str() {
        Some(holder) if is_only_kept(gpu) => format!(
            "kept for {}, which has no renter on it, {}",
            title(kit, &printable(holder)),
            ago(time(&gpu["since"]), now)
        ),
        Some(holder) => format!(
            "{}, {}, {}",
            title(kit, &printable(holder)),
            text(&gpu["class"]).replace('_', "-"),
            ago(time(&gpu["since"]), now)
        ),
        // Only a coordinator with a rental record knows since when.
        None if gpu["available"] == json!(true) => match time(&gpu["idle_since"]) {
            Some(since) => format!("free, {}", ago(Some(since), now)),
            None => "free".to_owned(),
        },
        None => "nobody holds it, and something still runs on it".to_owned(),
    }
}

/// Whether it is kept for a marketplace, and nobody uses it.
fn is_only_kept(gpu: &Value) -> bool {
    let holds = list(&gpu["holds"]);
    gpu["rented"] == false && !holds.is_empty() && holds.iter().all(|it| it["kind"] == "standing")
}

/// A hold on one line: whose it is, since when and on which GPUs.
pub(super) fn as_line(kit: &Kit, hold: &Value, now: Timestamp) -> String {
    let gpus: Vec<String> = list(&hold["gpus"]).iter().map(text).collect();
    let what = match hold["kind"].as_str() {
        Some("rehearsal") => "a rehearsal of hostmux's".to_owned(),
        Some("standing") => format!("kept for {}", title(kit, &text(&hold["marketplace"]))),
        _ => format!("a renter of {}", title(kit, &text(&hold["marketplace"]))),
    };
    let phase = match hold["phase"].as_str() {
        Some("granted") => "",
        _ => ", not granted yet",
    };
    let conflict = match time(&hold["conflict_since"]) {
        Some(since) => format!(
            ". Another marketplace's renter was seen on it {}",
            ago(Some(since), now).replacen("for ", "since ", 1) + " ago"
        ),
        None => String::new(),
    };
    format!(
        "{}: {what}{phase}, {}, on {}{conflict}",
        text(&hold["id"]),
        ago(time(&hold["since"]), now),
        gpus.join(" and ")
    )
}

/// One change, for a program.
#[derive(Serialize)]
struct Changed<'a> {
    step: &'a str,
    /// What was changed.
    place: String,
    at: Timestamp,
    state: State,
    cannot_be_undone: Option<&'a str>,
}

#[derive(Serialize)]
struct Changes<'a> {
    format: u32,
    hostmux: &'a str,
    changes: Vec<Changed<'a>>,
    listings: &'a [Listing],
}

/// `hostmux status --changes`: what setup changed, from its record.
pub(super) fn changes(
    look: &dyn Look,
    is_json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<Exit> {
    let record = match Record::read(look) {
        Ok(record) => record,
        Err(error @ RecordError::Unknown(_)) => {
            let hint = match look.is_root() {
                true => "",
                false => ". Run this with `sudo`",
            };
            writeln!(err, "hostmux: {error}{hint}. Nothing was changed.")?;
            return Ok(Exit::Failed);
        }
        Err(error @ RecordError::Unusable(_)) => {
            writeln!(err, "hostmux: {error}.")?;
            return Ok(Exit::Attention);
        }
    };
    let changes = record.changes.iter().map(|row| Changed {
        step: &row.step,
        place: row.change.place(),
        at: row.at,
        state: row.state,
        cannot_be_undone: row.cannot_be_undone.as_deref(),
    });
    let document = Changes {
        format: 1,
        hostmux: VERSION,
        changes: changes.collect(),
        listings: &record.listings,
    };
    if is_json {
        writeln!(out, "{}", serde_json::to_string(&document)?)?;
        return Ok(Exit::Ok);
    }
    if record.is_empty() {
        writeln!(out, "Setup has changed nothing on this machine.")?;
        return Ok(Exit::Ok);
    }
    writeln!(out, "What setup changed, from {}:", record::FILE)?;
    for change in &document.changes {
        let how = match change.state {
            State::Done => "",
            State::Started => ". It was stopped on the way, so it may be there in part",
        };
        let text = format!("{} {}: {}{how}", change.at, change.step, change.place);
        show::wrapped(out, "  - ", &text)?;
    }
    for listing in &record.listings {
        show::listing(out, listing, &record)?;
    }
    writeln!(out, "`hostmux uninstall` undoes it.")?;
    Ok(Exit::Ok)
}
