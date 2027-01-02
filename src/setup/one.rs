//! `list` and `add`: setup for one marketplace of a machine that is set up already.
//!
//! They are setup's own questions, plan and engine. What is different is here: who is
//! connected comes from the coordinator's settings, and only the steps of the machine and of
//! the one marketplace are looked at. So the others cannot be changed.

use std::collections::BTreeSet;
use std::io;

use serde_json::Value;

use super::answers::cannot_choose;
use super::repair::{own_settings, seen};
use super::{
    LEFT, Options, Survey, Verb, ask_one, ask_rehearsal, attention, exit_of, nobody_else, show,
    survey,
};
use crate::adapter;
use crate::cli::{Exit, Session};
use crate::engine::change::{Change, Keys};
use crate::engine::host::Look;
use crate::engine::record::{Record, State as Written};
use crate::engine::{Phase, Probe, Step};
use crate::names::MachineId;
use crate::recipe::goes_by::GoesBy;
use crate::recipe::list::{Entry, State};
use crate::recipe::machine::NAME;
use crate::recipe::{
    At, Choice, Choices, Kit, ListingChoice, Priority, REPAIR, SETTINGS_ANEW, Setting, Standing,
};
use crate::service;

/// What a run is about.
#[derive(Clone)]
pub(super) enum Task {
    /// All of setup.
    Setup,
    /// One marketplace of a machine that is set up.
    One(One),
}

/// One marketplace, and what is connected beside it.
#[derive(Clone)]
pub(super) struct One {
    verb: Verb,
    name: String,
    title: String,
    /// What the coordinator's settings name, with each entry as it is there.
    present: Choices,
}

/// Why there is nothing to do, and how the machine stands then.
pub(super) type Refusal = (Standing, String);

/// The marketplaces that the coordinator's settings name, and the priority.
///
/// # Errors
///
/// Says why they cannot be told, or that this build cannot go on with one of them.
pub(super) fn present(kit: &Kit, look: &dyn Look) -> Result<Choices, Refusal> {
    let present = connected_now(kit, look)?;
    if present.priority == Priority::OnDemandFirst && !kit.can_displace {
        let why = "the coordinator's priority is on_demand_first, and this build of hostmux has no \
                   option to displace a renter. Use the one that this machine was set up with, or \
                   go back to the default with `hostmux set priority never_displace`";
        return Err((Standing::NotInThisBuild, why.to_owned()));
    }
    Ok(present)
}

/// The same for whoever writes another priority, so the one that is there can be any.
///
/// # Errors
///
/// As [`present`].
pub(super) fn connected_now(kit: &Kit, look: &dyn Look) -> Result<Choices, Refusal> {
    let bytes = own_settings(look)?;
    let wrong = |why: String| {
        let why = format!("{}: {why}. {SETTINGS_ANEW}", service::SETTINGS);
        (Standing::NeedsAttention, why)
    };
    let settings: Value = serde_json::from_slice(&bytes)
        .map_err(|error| wrong(format!("they are damaged, at line {}", error.line())))?;
    let priority = match settings.get("priority").map(Value::as_str) {
        None | Some(Some("never_displace")) => Priority::NeverDisplace,
        Some(Some("on_demand_first")) => Priority::OnDemandFirst,
        Some(_) => return Err(wrong("`priority` is not one that hostmux knows".to_owned())),
    };
    let mut present = Choices {
        priority,
        ..Choices::default()
    };
    for it in service::entries(&bytes).map_err(wrong)? {
        if !kit.has_recipe(&it.name) {
            // Its steps would be missing from the settings that are written.
            let title = kit.entry(&it.name);
            let title = title.map_or("a marketplace", |entry| entry.title.as_str());
            let why = format!(
                "the coordinator's settings name {title}, and this build of hostmux was made \
                 without it. Use the one that this machine was set up with"
            );
            return Err((Standing::NotInThisBuild, why));
        }
        let setting = match it.is_watched {
            true => Setting::Watched(it.entry),
            false => Setting::Cooperating(it.entry),
        };
        let choice = Choice {
            setting: Some(setting),
            ..Choice::default()
        };
        present.chosen.insert(it.name, choice);
    }
    Ok(present)
}

/// The marketplace of this name, if this build can connect it. What was typed is not repeated.
pub(super) fn known<'a>(kit: &'a Kit, name: &str) -> Result<&'a Entry, (Exit, String)> {
    let Some(entry) = kit.entry(name) else {
        let why = "there is no marketplace of that name in the list. `hostmux check` shows it";
        return Err((Exit::Usage, why.to_owned()));
    };
    match entry.state {
        State::Ready if kit.has_recipe(name) => Ok(entry),
        State::Ready => {
            let why = format!("this build of hostmux cannot connect {} yet", entry.title);
            Err((Exit::NotBuilt, why))
        }
        _ if kit.left_out.contains(name) => Err((Exit::NotBuilt, cannot_choose(entry))),
        _ => Err((Exit::Attention, cannot_choose(entry))),
    }
}

/// An uninstall that was stopped has taken things out that these commands count on.
///
/// # Errors
///
/// Says so.
pub(super) fn is_not_half_gone(record: &Record) -> Result<(), String> {
    match record.elsewhere {
        None => Ok(()),
        Some(_) => Err(
            "an uninstall was stopped on its way. Run `hostmux uninstall` to its end, or `hostmux \
             setup` to set the machine up again"
                .to_owned(),
        ),
    }
}

/// The coordinator's start, for a command that never starts it: somebody may have stopped it.
pub(super) fn only_if_it_runs(step: Step) -> Step {
    guarded(step, |look, _, _| match look.service(NAME) {
        Ok(service) if service.is_active => Probe::Blocked(
            "the coordinator runs, and would not start with the machine. `systemctl enable \
             hostmux` changes that"
                .to_owned(),
        ),
        Ok(_) => Probe::Blocked(
            "the coordinator does not run, so no GPU is protected from a double booking. This \
             command does not start it. `hostmux repair` says what to do"
                .to_owned(),
        ),
        Err(error) => Probe::Unknown(format!(
            "whether the coordinator runs cannot be told: {error}"
        )),
    })
}

/// The same step, but where it has something to do, it says why that is not done here.
fn guarded(step: Step, instead: impl Fn(&dyn Look, &Record, &[Change]) -> Probe + 'static) -> Step {
    let probe = step.probe;
    Step {
        probe: Box::new(move |look, record| match probe(look, record) {
            Probe::Needed(changes) => instead(look, record, &changes),
            other => other,
        }),
        ..step
    }
}

impl Task {
    /// What a run of `verb` for this marketplace is about.
    ///
    /// # Errors
    ///
    /// Says why there is nothing to do.
    pub(super) fn one(
        verb: Verb,
        entry: &Entry,
        kit: &Kit,
        look: &dyn Look,
    ) -> Result<Self, Refusal> {
        if let Ok(record) = Record::read(look) {
            is_not_half_gone(&record).map_err(|why| (Standing::NeedsAttention, why))?;
        }
        let present = present(kit, look)?;
        if verb == Verb::List && !present.chosen.contains_key(&entry.name) {
            let why = format!(
                "{} is not connected to hostmux on this machine. `hostmux add {}` connects it",
                entry.title, entry.name
            );
            return Err((Standing::NeedsAttention, why));
        }
        Ok(Self::One(One {
            verb,
            name: entry.name.clone(),
            title: entry.title.clone(),
            present,
        }))
    }

    /// The command that goes on with it.
    pub(super) fn command(&self) -> String {
        match self {
            Self::Setup => "hostmux setup".to_owned(),
            Self::One(one) => format!("hostmux {} {}", one.verb.word(), one.name),
        }
    }

    /// Every marketplace that is connected once the run is over.
    pub(super) fn whole(&self, choices: &Choices) -> Choices {
        let Self::One(one) = self else {
            return choices.clone();
        };
        let mut whole = choices.clone();
        for (name, choice) in &one.present.chosen {
            let chosen = whole.chosen.entry(name.clone());
            chosen.or_insert_with(|| choice.clone());
        }
        whole
    }

    /// Whether the run is the part of setup that installs what is missing, and no more.
    pub(super) fn is_part(&self, kit: &Kit, choices: &Choices, at: At<'_>) -> bool {
        matches!(self, Self::Setup) && kit.part(choices, at).is_some()
    }

    /// The steps for a plan that was made. What was missing or not by then can have changed
    /// since, which the steps themselves say.
    pub(super) fn steps_again(
        &self,
        is_part: bool,
        kit: &Kit,
        choices: &Choices,
        at: At<'_>,
    ) -> Vec<Step> {
        match self {
            Self::Setup if !is_part => kit.steps(choices, at),
            _ => self.steps(kit, choices, at),
        }
    }

    /// The steps of the run. The plan is made of them and they are done with it.
    pub(super) fn steps(&self, kit: &Kit, choices: &Choices, at: At<'_>) -> Vec<Step> {
        let Self::One(one) = self else {
            let part = kit.part(choices, at);
            return part.unwrap_or_else(|| kit.steps(choices, at));
        };
        let whole = self.whole(choices);
        let steps = kit.steps(&whole, at).into_iter();
        // Those of one that is not connected look whether its software is in the way.
        let is_concerned = |step: &Step| {
            let name = step.marketplace.as_ref();
            name.is_none_or(|name| *name == one.name || !whole.chosen.contains_key(name))
        };
        steps
            .filter(is_concerned)
            .map(|step| one.held_back(step, kit))
            .collect()
    }
}

impl One {
    /// A step as this command may do it.
    fn held_back(&self, step: Step, kit: &Kit) -> Step {
        let name = self.name.clone();
        let kept = kit.kept();
        let is_repaired = kept
            .iter()
            .any(|(_, kept)| kept.step == step.id && kept.fix == REPAIR);
        match (step.phase, self.verb) {
            (Phase::List, verb) => guarded_by_holds(step, verb, name, kit),
            (Phase::Start, _) => only_if_it_runs(step),
            (_, Verb::Add) => step,
            (_, Verb::List) => guarded(step, move |look, record, changes| {
                let places: Vec<String> = changes.iter().map(Change::place).collect();
                let mut rows = record.changes.iter();
                if rows.any(|row| {
                    let place = row.change.place();
                    row.state == Written::Started && places.contains(&place)
                }) {
                    return Probe::Blocked(format!(
                        "an earlier run was stopped before the coordinator had read {}. `hostmux \
                         add {name}` goes on with it, and `hostmux setup` too",
                        places.join(" and ")
                    ));
                }
                if places == [service::SETTINGS] && goes_by_others(look, record) {
                    return Probe::Blocked(format!(
                        "the coordinator goes by other settings than the ones in {}: it has not read \
                         these since it started, and `hostmux list` goes on only once it has. \
                         `hostmux add {name}` has it read them, and `hostmux setup` too",
                        service::SETTINGS
                    ));
                }
                // A repair looks at some steps only, and the settings are none of them.
                let how = match is_repaired {
                    true => format!(
                        "`hostmux repair` puts it back, or `hostmux add {name}` goes on where a run \
                         was stopped"
                    ),
                    false => {
                        format!("`hostmux add {name}` puts that right, and `hostmux setup` too")
                    }
                };
                Probe::Blocked(format!(
                    "{} is not as setup left it, and `hostmux list` goes on only on a machine \
                     that is whole. {how}",
                    places.join(" and ")
                ))
            }),
        }
    }

    /// This marketplace's part of the choices of an answers file.
    fn of_answers(
        &self,
        mut choices: Choices,
        look: &dyn Look,
        kit: &Kit,
    ) -> Result<Choices, String> {
        let name = &self.name;
        let Some(choice) = choices.chosen.remove(name) else {
            return Err(format!(
                "the answers file does not say `marketplaces.{name}`"
            ));
        };
        match (self.verb, choice.listing) {
            (Verb::List, Some(ListingChoice::Keep | ListingChoice::Later)) => {
                return Err(format!(
                    "the answers file leaves the listing on {} as it is. For this command, \
                     `marketplaces.{name}.listing` is `create` or `change`",
                    self.title
                ));
            }
            (Verb::Add, Some(ListingChoice::Change)) => {
                return Err(format!(
                    "`hostmux add` changes no listing. Answer `keep`, and run `hostmux list \
                     {name}` afterwards for new values"
                ));
            }
            _ => {}
        }
        Ok(Choices {
            rehearse: choices.rehearse.filter(|_| self.verb == Verb::Add),
            ..self.only(choice, choices, look, kit)
        })
    }

    /// Choices about this marketplace alone. Its entry stays as it is, and the priority is
    /// the one that there is.
    fn only(&self, mut choice: Choice, rest: Choices, look: &dyn Look, kit: &Kit) -> Choices {
        if let Some(there) = self.present.chosen.get(&self.name) {
            choice.setting.clone_from(&there.setting);
            let is_asked = kit
                .recipe(&self.name)
                .is_some_and(|recipe| recipe.asks_for_number(look));
            if let (true, None, Some(Setting::Watched(entry) | Setting::Cooperating(entry))) =
                (is_asked, &choice.machine, &choice.setting)
            {
                choice.machine = MachineId::of_entry(entry)
                    .filter(|it| adapter::machine_kind(&self.name).has(it));
            }
        }
        Choices {
            chosen: [(self.name.clone(), choice)].into(),
            priority: self.present.priority,
            ..rest
        }
    }

    /// What the host wants, from the file or by asking.
    pub(super) fn choices(
        &self,
        options: &Options,
        kit: &Kit,
        look: &dyn Look,
        keys: &mut Keys,
        session: &mut Session<'_>,
    ) -> io::Result<Result<Choices, Exit>> {
        if let Some(path) = &options.answers {
            let choices = super::read_answers(look, kit, path);
            let choices = choices
                .map_err(|why| (Standing::Failed, why))
                .and_then(|it| {
                    let own = self.of_answers(it, look, kit);
                    own.map_err(|why| (Standing::NeedsAttention, why))
                });
            return Ok(match choices {
                Ok(choices) => Ok(choices),
                Err((standing, why)) => Err(super::stopped(session, options.json, standing, &why)?),
            });
        }
        self.ask(kit, look, keys, session)
    }

    fn ask(
        &self,
        kit: &Kit,
        look: &dyn Look,
        keys: &mut Keys,
        session: &mut Session<'_>,
    ) -> io::Result<Result<Choices, Exit>> {
        let task = Task::One(self.clone());
        let mut choices = self.only(Choice::default(), Choices::default(), look, kit);
        let mut start = survey(look, kit, &task, choices.clone(), keys, false);
        let is_connected = self.present.chosen.contains_key(&self.name);
        if !is_connected {
            // What is in the way on the marketplace is told once its key is there.
            start.plan.steps.retain(|step| step.marketplace.is_none());
        }
        show::machine(session.out, &start)?;
        if start.standing() != Standing::Ready {
            show::plan(session.out, kit, &start)?;
            return Ok(Err(exit_of(start.standing())));
        }
        if self.verb == Verb::Add && is_connected && !start.has_work(kit) {
            let Some(standing) = start.unread else {
                self.is_whole(kit, session)?;
                return Ok(Err(Exit::Ok));
            };
            show::plan(session.out, kit, &start)?;
            return Ok(Err(exit_of(standing)));
        }
        let (Some(entry), Some(recipe)) = (kit.entry(&self.name), kit.recipe(&self.name)) else {
            return Ok(Err(Exit::NotBuilt));
        };
        let gpus = start.gpus.unwrap_or_default();
        let verb = Some(self.verb);
        let asked = ask_one(
            kit,
            entry,
            recipe,
            verb,
            &mut choices,
            &gpus,
            look,
            keys,
            session,
        )?;
        if let Err(why) = asked {
            return Ok(Err(attention(session, &why)?));
        }
        let listing = choices.chosen[&self.name].listing;
        if self.verb == Verb::List && !listing.is_some_and(ListingChoice::has_values) {
            writeln!(session.out, "Nothing was changed.")?;
            return Ok(Err(Exit::Ok));
        }
        let left = |session: &mut Session<'_>| attention(session, LEFT).map(Err);
        if self.verb == Verb::Add {
            let whole = task.whole(&choices);
            if !ask_rehearsal(kit, &whole, &mut choices, look, keys, session)? {
                return left(session);
            }
        }
        Ok(Ok(choices))
    }

    /// Says that there is nothing to add.
    fn is_whole(&self, kit: &Kit, session: &mut Session<'_>) -> io::Result<()> {
        let lists = match kit.recipe(&self.name).is_some_and(|it| it.can_list()) {
            true => "makes or changes the listing there",
            false => "shows what to enter to make or change the listing there",
        };
        let text = format!(
            "{} is connected already, and nothing of it is missing. `hostmux list {}` {lists}. \
             Nothing was changed.",
            self.title, self.name
        );
        show::wrapped(session.out, "", &text)
    }
}

/// Whether the settings are as setup wrote them, and the coordinator says that it goes by others.
fn goes_by_others(look: &dyn Look, record: &Record) -> bool {
    match seen(look, record) {
        Ok(Some(it)) => it.is_setups() && it.goes_by == GoesBy::Others,
        _ => false,
    }
}

/// A listing of a marketplace that the coordinator blocks waits until nobody has a GPU. That
/// is looked at once more right before it is sent.
fn guarded_by_holds(step: Step, verb: Verb, name: String, kit: &Kit) -> Step {
    let probe = step.probe;
    let names = kit.marketplaces.iter().map(|entry| entry.name.clone());
    let known: BTreeSet<String> = names.filter(|name| kit.has_recipe(name)).collect();
    Step {
        probe: Box::new(move |look, record| {
            let found = probe(look, record);
            let (Probe::Needed(_), Err(why)) = (
                &found,
                nobody_else(&name, &|name| known.contains(name), look),
            ) else {
                return found;
            };
            let how = match verb {
                Verb::List => "Run this again once the GPUs are free".to_owned(),
                Verb::Add => format!(
                    "Answer `later` to connect it now, and run `hostmux list {name}` once the GPUs \
                     are free"
                ),
            };
            Probe::Blocked(format!(
                "this could offer a GPU that someone has, so it waits. {why} {how}"
            ))
        }),
        ..step
    }
}

impl Survey {
    /// The headline of a plan that cannot be done.
    pub(super) const fn why_not(&self) -> &'static str {
        match self.task {
            Task::Setup => "This machine cannot be set up as it is:",
            Task::One(_) => "This cannot be done as the machine is now:",
        }
    }
}
