//! What setup prints. Nothing here is given a key.

use std::collections::BTreeSet;
use std::io::{self, Write};

use serde::Serialize;

use super::{Standing, Survey, answers, is_installed, needs_own_yes};
use crate::VERSION;
use crate::cli::Exit;
use crate::digest::sha256;
use crate::engine::change::Change;
use crate::engine::host::Look;
use crate::engine::packages::What;
use crate::engine::record::{self, Listing, Record, RecordError, Row};
use crate::engine::{Coordinator, Phase, Plan, Planned, Probe, Stop};
use crate::recipe::list::{Commitment, Named, Risk, State};
use crate::recipe::{Advanced, ByHand, Choices, KeySource, Kit};

/// How wide a line of text is.
pub(super) const WIDTH: usize = 80;

/// Writes a text in lines. The ones after the first start under its text.
pub(super) fn wrapped(out: &mut dyn Write, start: &str, text: &str) -> io::Result<()> {
    let mut line = start.to_owned();
    let indent = " ".repeat(start.chars().count());
    let mut is_fresh = true;
    for word in text.split_whitespace() {
        let length = line.chars().count() + word.chars().count() + 1;
        if !is_fresh && length > WIDTH {
            writeln!(out, "{line}")?;
            line.clone_from(&indent);
            is_fresh = true;
        }
        if !is_fresh {
            line.push(' ');
        }
        line.push_str(word);
        is_fresh = false;
    }
    writeln!(out, "{line}")
}

pub(super) fn machine(out: &mut dyn Write, survey: &Survey) -> io::Result<()> {
    writeln!(out)?;
    match &survey.gpus {
        // Without a driver nobody says which ones they are.
        Err(_) if survey.on_the_bus.is_some_and(|count| count > 0) => {
            let count = survey.on_the_bus.unwrap_or_default();
            let text = format!(
                "This machine: {count} of NVIDIA's GPUs on its PCI bus. No driver says more of them \
                 yet"
            );
            wrapped(out, "", &text)
        }
        Err(error) => wrapped(out, "", &format!("The GPUs cannot be read: {error}")),
        Ok(gpus) => {
            let models = answers::models(gpus);
            let models = models
                .iter()
                .map(|(model, count)| format!("{count} x {model}"));
            let models: Vec<String> = models.collect();
            writeln!(out, "This machine: {}", models.join(", "))
        }
    }
}

pub(super) fn marketplaces(
    out: &mut dyn Write,
    look: &dyn Look,
    kit: &Kit,
    choices: &Choices,
) -> io::Result<()> {
    writeln!(out, "\nMarketplaces:")?;
    for (entry, number) in kit.marketplaces.iter().zip(1..) {
        let mark = if choices.chosen.contains_key(&entry.name) {
            "x"
        } else {
            " "
        };
        let mut text = entry.title.clone();
        if let Some(label) = &entry.label {
            text = format!("{text}, {label}");
        }
        if is_installed(look, entry) == Some(true) {
            text.push_str(" (its software is on this machine)");
        }
        match entry.state {
            State::Ready if kit.has_recipe(&entry.name) => {}
            State::Ready => text.push_str(". This build cannot connect it yet"),
            State::ComingSoon | State::CannotShare => {
                text = format!("{text}. {}", answers::cannot_choose(entry));
            }
        }
        wrapped(out, &format!("  {number}. [{mark}] "), &text)?;
        if entry.state == State::Ready {
            for risk in &entry.risks {
                let when = match risk.only_on_demand_first {
                    true => " (only with the priority on_demand_first)",
                    false => "",
                };
                wrapped(
                    out,
                    "         ",
                    &format!("risk {}{when}: {}", risk.id, risk.says),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn plan(out: &mut dyn Write, kit: &Kit, survey: &Survey) -> io::Result<()> {
    writeln!(out)?;
    let only_root = "Only root can read all of it. Run this with `sudo`.";
    if let Err(error) = &survey.record {
        wrapped(out, "", &error.to_string())?;
        return match (error, survey.is_root) {
            (RecordError::Unknown(_), false) => writeln!(out, "{only_root}"),
            _ => Ok(()),
        };
    }
    let plan = &survey.plan;
    let stands_in_the_way = plan.is_blocked() || plan.is_unknown();
    if stands_in_the_way {
        writeln!(out, "{}", survey.why_not())?;
        troubles(out, plan.steps.iter())?;
        if plan.is_unknown() && !survey.is_root {
            writeln!(out, "{only_root}")?;
        }
        return match survey.has_changed {
            true => Ok(()),
            false => writeln!(out, "Nothing was changed."),
        };
    }
    if let Ok(record) = &survey.record {
        if survey.goes_on(record) {
            wrapped(
                out,
                "",
                "An earlier run was stopped before its end. This plan goes on from there.",
            )?;
        }
    }
    if !survey.has_changed {
        writeln!(out, "The plan. Nothing has changed yet.")?;
    }
    let nothing = match survey.unread {
        // The note at the end says why.
        Some(_) => UNREAD,
        None => NOTHING,
    };
    steps_or(out, kit, plan, nothing)?;
    // One that is made is a step of its own.
    let listings = survey.listings(kit).into_iter();
    let nothing = Record::default();
    let record = survey.record.as_ref().unwrap_or(&nothing);
    for listing in listings.filter(|listing| !listing.created) {
        self::listing(out, &listing, record)?;
    }
    by_hand(out, &survey.by_hand)?;
    for note in &survey.notes {
        writeln!(out)?;
        wrapped(out, "  ", &format!("{note}."))?;
    }
    if survey.rehearses() {
        writeln!(out)?;
        wrapped(out, "  ", &rehearsal())?;
    }
    if survey.is_untold && !survey.has_changed {
        writeln!(out, "\nNothing was changed.")?;
    }
    writeln!(out)
}

/// What the plan says of the rehearsal at its end.
pub(super) fn rehearsal() -> String {
    format!(
        "At the end, a rehearsal: hostmux takes one free GPU, looks that each marketplace that it \
         watches offers nothing of the machine meanwhile, gives it back, and looks that all is \
         offered again. {}. If it is cut off, all of that stays so until `sudo hostmux verify \
         --rehearse` ends it. If one has passed already, no GPU is free, or it could \
         not be told now, none is taken.",
        super::rehearsal::MEANWHILE
    )
}

/// What is in the way of these steps. What is in the way of several is said once.
pub(super) fn troubles<'a>(
    out: &mut dyn Write,
    steps: impl Iterator<Item = &'a Planned>,
) -> io::Result<()> {
    let mut said = BTreeSet::new();
    for step in steps {
        match &step.probe {
            Probe::Blocked(why) | Probe::Unknown(why) if !said.insert(why) => {}
            Probe::Blocked(why) => wrapped(out, "  - ", &format!("{}: {why}", step.id))?,
            Probe::Unknown(why) => {
                let text = format!("{}: this cannot be told: {why}", step.id);
                wrapped(out, "  - ", &text)?;
            }
            Probe::Satisfied | Probe::Needed(_) => {}
        }
    }
    Ok(())
}

/// The steps that do not hold, each with why.
pub(super) fn unsatisfied(out: &mut dyn Write, plan: &Plan) -> io::Result<()> {
    for step in &plan.steps {
        if let Probe::Needed(changes) = &step.probe {
            let places: Vec<String> = changes.iter().map(Change::place).collect();
            let text = format!(
                "{}: {} is not as setup left it",
                step.id,
                places.join(" and ")
            );
            wrapped(out, "  - ", &text)?;
        }
    }
    troubles(out, plan.steps.iter())
}

/// The values that this build does not send, and where the host enters them.
pub(super) fn by_hand(out: &mut dyn Write, listings: &[ByHand]) -> io::Result<()> {
    for listing in listings {
        let text = format!(
            "This build makes no listing on {}. Enter these values yourself, in {}:",
            listing.marketplace, listing.place
        );
        writeln!(out)?;
        wrapped(out, "  ", &text)?;
        for term in &listing.terms {
            let line = format!(
                "{} = {}: {}. From: {}",
                term.field, term.value, term.says, term.from
            );
            wrapped(out, "       - ", &line)?;
        }
    }
    Ok(())
}

pub(super) const NOTHING: &str = "Nothing is missing.";

/// Said in place of that if the coordinator has not said what it goes by.
pub(super) const UNREAD: &str =
    "Every step is as setup left it, and the coordinator may not have read all of it.";

pub(super) fn steps(out: &mut dyn Write, kit: &Kit, plan: &Plan) -> io::Result<()> {
    steps_or(out, kit, plan, NOTHING)
}

/// The steps with something to do, or `nothing` if there is none.
fn steps_or(out: &mut dyn Write, kit: &Kit, plan: &Plan, nothing: &str) -> io::Result<()> {
    let mut number = 0;
    let mut under = None;
    let mut satisfied = 0;
    let mut nothing_sent = Vec::new();
    for step in &plan.steps {
        let Probe::Needed(changes) = &step.probe else {
            satisfied += usize::from(step.phase != Phase::PreFlight);
            if step.phase == Phase::List && step.cannot_be_undone.is_some() {
                // It was not compared with everything that the host asked for.
                nothing_sent.push(&step.says);
            }
            continue;
        };
        if under != Some(&step.marketplace) {
            let name = step.marketplace.as_deref().and_then(|name| kit.entry(name));
            let name = name.map_or("This machine", |entry| entry.title.as_str());
            writeln!(out, "\n  {name}")?;
            under = Some(&step.marketplace);
        }
        number += 1;
        wrapped(out, &format!("  {number:>3}. "), &format!("{}.", step.says))?;
        for change in changes {
            wrapped(out, "       - ", &change.says())?;
            if let Change::Listing(offer) = change {
                for line in offer.lines() {
                    wrapped(out, "           ", &line)?;
                }
            }
        }
        if let Some(why) = &step.cannot_be_undone {
            wrapped(out, "       ", &format!("This cannot be undone: {why}."))?;
        }
        if !step.risks.is_empty() {
            wrapped(
                out,
                "       ",
                &format!("Risks: {}.", step.risks.join(", ")),
            )?;
        }
    }
    if number == 0 {
        writeln!(out)?;
        wrapped(out, "  ", nothing)?;
    } else if satisfied > 0 {
        writeln!(out, "\n  {satisfied} other steps are done already.")?;
    }
    for says in nothing_sent {
        wrapped(out, "  ", &format!("Nothing is sent for this one: {says}."))?;
    }
    Ok(())
}

pub(super) fn listing(out: &mut dyn Write, listing: &Listing, record: &Record) -> io::Result<()> {
    wrapped(out, "  - ", &left_as_it_is(listing, record))
}

/// Says that a listing stays as it is, and where the host ends it.
pub(super) fn left_as_it_is(listing: &Listing, record: &Record) -> String {
    let how = match listing.created {
        true => "hostmux gave it its values",
        false if record.has_sent_listing(&listing.marketplace) => {
            "a run of setup sent one or was about to, and this may be it"
        }
        false => "it was there already",
    };
    format!(
        "Your listing on {} is left as it is ({how}). You end it in {}.",
        listing.marketplace, listing.ends_at
    )
}

pub(super) fn risk(out: &mut dyn Write, risk: &Risk) -> io::Result<()> {
    wrapped(out, "", &format!("Risk {} ({})", risk.id, risk.marketplace))?;
    wrapped(out, "  ", &risk.says)?;
    match &risk.source {
        Some(source) => writeln!(out, "  {source}"),
        None => Ok(()),
    }
}

pub(super) fn open_risks(out: &mut dyn Write, kit: &Kit, survey: &Survey) -> io::Result<()> {
    let mut risks = survey.risks(kit);
    risks.retain(|it| survey.open_risks.contains(&it.id));
    if !risks.is_empty() {
        not_accepted(out, &risks)?;
    }
    if survey.open_installs.is_empty() {
        return Ok(());
    }
    writeln!(out, "The answers file does not say yes to these steps:")?;
    let steps = survey.plan.steps.iter();
    for step in steps.filter(|it| survey.open_installs.contains(&it.id)) {
        writeln!(out)?;
        install(out, step)?;
    }
    writeln!(out)?;
    wrapped(
        out,
        "",
        "If you want them done, add each name to `accept_installs` in the file and run this again.",
    )
}

/// A step that installs software, before its own yes.
pub(super) fn install(out: &mut dyn Write, step: &Planned) -> io::Result<()> {
    writeln!(out, "Step {}", step.id)?;
    wrapped(out, "  ", &format!("{}.", step.says))?;
    match &step.cannot_be_undone {
        Some(why) => wrapped(out, "  ", &format!("This cannot be undone: {why}.")),
        None => Ok(()),
    }
}

/// What the host does after a run that installed what was missing.
pub(super) fn of_installed(survey: &Survey) -> String {
    let mut changes = survey.plan.missing().map(|(_, change)| change);
    let is_driver =
        |change: &Change| matches!(change, Change::Packages(it) if it.what == What::Driver);
    match changes.any(is_driver) {
        true => {
            "The first part of setup is done. START THIS MACHINE AGAIN now, for example with `sudo \
             reboot`: the driver is in use only after that, and hostmux never does it itself. Then \
             run `hostmux setup` again, with the same answers. Nothing is shared yet."
        }
        false => {
            "This part of setup is done. Run `hostmux setup` again, with the same answers, for \
             what comes next. Nothing more is shared yet than before."
        }
    }
    .to_owned()
}

/// The same with where it is written down.
pub(super) fn installed(out: &mut dyn Write, survey: &Survey, record: &Record) -> io::Result<()> {
    writeln!(out)?;
    wrapped(out, "", &of_installed(survey))?;
    wrapped(out, "", &of_done(record))
}

/// Shows the risks that an answers file leaves out.
pub(super) fn not_accepted(out: &mut dyn Write, risks: &[&Risk]) -> io::Result<()> {
    writeln!(out, "The answers file does not accept these risks:")?;
    for risk in risks {
        writeln!(out)?;
        self::risk(out, risk)?;
    }
    writeln!(out)?;
    wrapped(
        out,
        "",
        "If you accept them, add each id to `accept_risks` in the file and run this again.",
    )
}

/// Shows what is in the way of a plan that cannot be done, and how the command ends then.
pub(super) fn in_the_way(out: &mut dyn Write, plan: &Plan, what: &str) -> io::Result<Option<Exit>> {
    if !plan.is_blocked() && !plan.is_unknown() {
        return Ok(None);
    }
    wrapped(out, "", what)?;
    troubles(out, plan.steps.iter())?;
    writeln!(out, "Nothing was changed.")?;
    Ok(Some(match plan.is_blocked() {
        true => Exit::Attention,
        false => Exit::Failed,
    }))
}

/// Says for which chosen marketplaces nothing was done.
pub(super) fn unconnected(out: &mut dyn Write, kit: &Kit, choices: &Choices) -> io::Result<()> {
    let mut said = of_unconnected(kit, choices).into_iter();
    said.try_for_each(|text| wrapped(out, "", &text))
}

/// The same as sentences.
pub(super) fn of_unconnected(kit: &Kit, choices: &Choices) -> Vec<String> {
    let mut said = Vec::new();
    let entries = kit.marketplaces.iter();
    let names: Vec<&str> = entries
        .filter(|it| choices.chosen.contains_key(&it.name) && !kit.has_recipe(&it.name))
        .map(|entry| entry.title.as_str())
        .collect();
    let is_shared = choices.chosen.keys().any(|name| kit.has_recipe(name));
    if !names.is_empty() {
        said.push(format!(
            "This build of hostmux cannot connect {} yet. Nothing was done there, and no key was \
             asked for.",
            names.join(" and ")
        ));
    }
    if !is_shared {
        let text = "No marketplace is connected, so no GPU is shared and none is protected from a \
                    double booking.";
        said.push(text.to_owned());
    }
    said
}

pub(super) fn done(out: &mut dyn Write, record: &Record) -> io::Result<()> {
    writeln!(out)?;
    wrapped(out, "", &of_done(record))?;
    for listing in &record.listings {
        self::listing(out, listing, record)?;
    }
    Ok(())
}

/// How many changes are written down, and what undoes them.
pub(super) fn of_done(record: &Record) -> String {
    let mine = record.changes.iter();
    let mine = mine.filter(|row| !row.is_listing() && !row.is_install());
    let count = mine.count();
    let has_installed = record.changes.iter().any(Row::is_install);
    let file = record::FILE;
    match (count, has_installed) {
        (0, true) => format!(
            "What was installed is written down in {file}. `hostmux uninstall` does not remove it, \
             and says how you do."
        ),
        (_, true) => format!(
            "Done. {count} changes of this machine are in {file}. `hostmux uninstall` undoes them. \
             It does not remove what setup installed, and says how you do."
        ),
        (_, false) => format!(
            "Done. {count} changes of this machine are in {file}. `hostmux uninstall` undoes them."
        ),
    }
}

/// Says where a run stopped, and what is left of that step. `how` is what became of the run
/// if the machine was not as planned.
pub(super) fn stopped_at(err: &mut dyn Write, stop: &Stop, how: &str) -> io::Result<()> {
    match stop {
        Stop::Changed(step) => {
            writeln!(
                err,
                "hostmux: the machine is not as the plan had it, at {step}. {how}."
            )?;
        }
        Stop::Failed {
            step,
            why,
            left,
            coordinator,
        } => {
            writeln!(err, "hostmux: {step} failed: {why}.")?;
            if left.is_empty() {
                writeln!(err, "What it had done of that step was undone.")?;
            } else {
                writeln!(err, "This of it is still there:")?;
                for left in left {
                    writeln!(err, "  - {}.", left.trim_end_matches('.'))?;
                }
            }
            match coordinator {
                Coordinator::AsBefore => {}
                Coordinator::Down => {
                    let files = match left.is_empty() {
                        true => {
                            " The files are as they were before, and it does not run with them \
                             either."
                        }
                        false => "",
                    };
                    writeln!(
                        err,
                        "The coordinator was seen to run before this, and is not seen to stay up \
                         now.{files} \
                         Until it runs again, no marketplace's agent gets a GPU and no new rental \
                         is blocked elsewhere. `journalctl -u hostmux` says why it ends."
                    )?;
                }
                Coordinator::Unseen => {
                    let so = match left.is_empty() {
                        true => "",
                        false => ", so it was left as it is",
                    };
                    writeln!(
                        err,
                        "Whether the coordinator runs now cannot be told{so}. `systemctl status \
                         hostmux` says it, once systemd answers."
                    )?;
                }
            }
        }
        Stop::Unrecorded { why, made } => {
            writeln!(err, "hostmux: what was done cannot be written down: {why}.")?;
            match made {
                Some(step) => writeln!(err, "This was done, and the next run goes on: {step}.")?,
                None => writeln!(err, "So the next change was not made.")?,
            }
        }
    }
    Ok(())
}

pub(super) fn stop(
    err: &mut dyn Write,
    stop: &Stop,
    record: &Record,
    command: &str,
) -> io::Result<()> {
    stopped_at(err, stop, "Setup stopped before that step")?;
    let mut steps: Vec<&str> = record.changes.iter().map(|row| row.step.as_str()).collect();
    steps.dedup();
    if steps.is_empty() {
        return writeln!(err, "Nothing is left changed on this machine.");
    }
    writeln!(
        err,
        "On this machine and in the record: {}.",
        steps.join(", ")
    )?;
    let installed = record.changes.iter().filter(|row| row.is_install()).count();
    let then = match installed {
        0 => ", or `hostmux uninstall` to undo it all.",
        all if all == record.changes.len() => {
            ". `hostmux uninstall` does not remove what was installed: it stays, and that command \
             forgets it and says how you remove it."
        }
        _ => {
            ". `hostmux uninstall` undoes hostmux's own changes. What was installed stays, and it \
             says how you remove that."
        }
    };
    writeln!(err, "Run `{command}` again to go on{then}")
}

/// Says what an uninstall left, whoever put it there.
pub(super) fn left(
    out: &mut dyn Write,
    left: &[String],
    traces: &[String],
    before: &Record,
    elsewhere: &[String],
) -> io::Result<()> {
    let listings = &before.listings;
    let is_all = left.is_empty() && traces.is_empty() && elsewhere.is_empty();
    if is_all && listings.is_empty() {
        return writeln!(out, "Nothing of hostmux is left but this program.");
    }
    writeln!(out, "This is left:")?;
    for text in elsewhere.iter().chain(left).chain(traces) {
        wrapped(out, "  - ", text)?;
    }
    for listing in listings {
        self::listing(out, listing, before)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct Document<'a> {
    format: u32,
    hostmux: &'a str,
    status: Standing,
    /// Why there is no plan, if there is none.
    problem: Option<String>,
    gpus: Vec<Gpu<'a>>,
    marketplaces: Vec<Marketplace<'a>>,
    #[serde(flatten)]
    plan: &'a Plan,
    risks: Vec<Accepted<'a>>,
    /// The steps that install software and need a yes of their own.
    installs: Vec<Accepted<'a>>,
    listings: Vec<Listing>,
    /// The values of the listings that the host makes, because this build does not.
    by_hand: &'a [ByHand],
    /// What a `remove` left on a marketplace that is not connected, and that this is a part of
    /// setup, if it is one.
    notes: &'a [String],
    /// What `--plan` takes. Only for a plan from a file of answers.
    digest: Option<&'a str>,
}

#[derive(Serialize)]
struct Gpu<'a> {
    index: u32,
    model: &'a str,
}

#[derive(Serialize)]
struct Marketplace<'a> {
    name: &'a str,
    title: &'a str,
    label: Option<&'a str>,
    state: State,
    reason: Option<&'a str>,
    /// `null` if it cannot be told.
    installed: Option<bool>,
    chosen: bool,
    /// Whether this build can connect it.
    connects: bool,
    /// Whether this build can make a listing there. Otherwise it shows the values.
    lists: bool,
    keys: &'a [Named],
    commitments: &'a [Commitment],
    /// The values of a listing that have a usual one, if this build knows them.
    advanced: &'static [Advanced],
    risks: &'a [Risk],
}

#[derive(Serialize)]
struct Accepted<'a> {
    id: &'a str,
    accepted: bool,
}

pub(super) fn json(
    out: &mut dyn Write,
    look: &dyn Look,
    kit: &Kit,
    survey: &Survey,
    standing: Standing,
) -> io::Result<()> {
    let gpus = survey.gpus.as_deref().unwrap_or_default().iter();
    let marketplaces = kit.marketplaces.iter().map(|entry| Marketplace {
        name: &entry.name,
        title: &entry.title,
        label: entry.label.as_deref(),
        state: entry.state,
        reason: entry.reason.as_deref(),
        installed: is_installed(look, entry),
        chosen: survey.choices.chosen.contains_key(&entry.name),
        connects: kit.has_recipe(&entry.name),
        lists: kit.recipe(&entry.name).is_some_and(|it| it.can_list()),
        keys: &entry.keys,
        commitments: &entry.commitments,
        advanced: kit.recipe(&entry.name).map_or(&[], |it| it.advanced()),
        risks: &entry.risks,
    });
    let risks = survey.risks(kit).into_iter().map(|risk| Accepted {
        id: &risk.id,
        accepted: !survey.open_risks.contains(&risk.id),
    });
    let installs = survey.plan.steps.iter().filter(|it| needs_own_yes(it));
    let installs = installs.map(|step| Accepted {
        id: &step.id,
        accepted: !survey.open_installs.contains(&step.id),
    });
    let document = Document {
        format: 1,
        hostmux: VERSION,
        status: standing,
        problem: survey.record.as_ref().err().map(ToString::to_string),
        gpus: gpus
            .map(|gpu| Gpu {
                index: gpu.index,
                model: &gpu.name,
            })
            .collect(),
        marketplaces: marketplaces.collect(),
        plan: &survey.plan,
        risks: risks.collect(),
        installs: installs.collect(),
        listings: survey.listings(kit),
        by_hand: &survey.by_hand,
        notes: &survey.notes,
        digest: survey.digest.as_deref(),
    };
    writeln!(out, "{}", serde_json::to_string(&document)?)
}

/// The document of a run that stopped before there was a plan. It has every field
/// that the other one has.
pub(super) fn json_problem(out: &mut dyn Write, standing: Standing, why: &str) -> io::Result<()> {
    let document = Document {
        format: 1,
        hostmux: VERSION,
        status: standing,
        problem: Some(why.to_owned()),
        gpus: Vec::new(),
        marketplaces: Vec::new(),
        plan: &Plan { steps: Vec::new() },
        risks: Vec::new(),
        installs: Vec::new(),
        listings: Vec::new(),
        by_hand: &[],
        notes: &[],
        digest: None,
    };
    writeln!(out, "{}", serde_json::to_string(&document)?)
}

/// The digest of everything that a host is shown and agrees to: the machine, the
/// steps with their changes, the risks with their texts, and the answers. Which
/// risks and installations are accepted is not in it, so that it stays the same when they are.
pub(super) fn digest(kit: &Kit, survey: &Survey) -> io::Result<String> {
    let mut shown = Vec::new();
    writeln!(shown, "hostmux {VERSION}")?;
    writeln!(shown, "{}", survey.task.command())?;
    machine(&mut shown, survey)?;
    plan(&mut shown, kit, survey)?;
    for risk in survey.risks(kit) {
        self::risk(&mut shown, risk)?;
    }
    serde_json::to_writer(&mut shown, &survey.plan)?;
    // Where each key is read from, as a digest of its own: it may be a key in the
    // wrong place.
    for (name, choice) in &survey.choices.chosen {
        for (key, source) in &choice.keys {
            let source = match source {
                KeySource::File(path) => format!("file {path}"),
                KeySource::Variable(variable) => format!("variable {variable}"),
            };
            writeln!(shown, "{name} {key} {}", sha256(source.as_bytes()))?;
        }
    }
    let answers = Choices {
        accepted_risks: BTreeSet::new(),
        accepted_installs: BTreeSet::new(),
        ..survey.choices.clone()
    };
    write!(shown, "{answers:?}")?;
    Ok(sha256(&shown))
}
