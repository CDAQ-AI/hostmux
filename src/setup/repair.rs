//! `repair`: puts back the steps of setup that no longer hold.
//!
//! It believes only what root alone can write: the coordinator's settings, setup's record
//! and the machine itself. What the coordinator or anyone else says is wrong is not asked.

use std::io;

use super::one::is_not_half_gone;
use super::{
    Options, attention, connected, exit_of, failed, lock, lost, options, says_yes, show, to_change,
    usage, with_hands,
};
use crate::cli::{Exit, Session};
use crate::clock::SystemClock;
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Found, Look};
use crate::engine::record::{Record, RecordError, State};
use crate::engine::{self, Coordinator, Plan, Probe, Step, Stop};
use crate::recipe::machine::{NAME, PROGRAM};
use crate::recipe::{Kept, Kit, SETUP_AGAIN, Standing};
use crate::secret::keep_out_of_dumps;
use crate::service::{self, CheckSetting};

/// One step that was applied: what the settings say of it, and how this build looks at it.
pub(super) struct Applied {
    pub(super) setting: CheckSetting,
    /// `None` if this build does not know the step.
    pub(super) kept: Option<Kept>,
    /// The marketplace whose recipe it is.
    marketplace: Option<String>,
}

/// The coordinator's settings, if nobody but root can have written them.
///
/// # Errors
///
/// Says why they are of no use, and how the machine stands then.
pub(super) fn own_settings(look: &dyn Look) -> Result<Vec<u8>, (Standing, String)> {
    let settings = service::SETTINGS;
    let attention = |why: String| Err((Standing::NeedsAttention, why));
    match look.find(settings) {
        Ok(Found::File(file)) if file.uid == 0 && file.mode & 0o022 == 0 => Ok(file.bytes),
        Ok(Found::File(_)) => attention(format!("{settings}: others than root can change it")),
        Ok(Found::Nothing) => attention(
            "hostmux is not set up on this machine, or its settings are gone. `hostmux setup` \
             writes them"
                .to_owned(),
        ),
        Ok(_) => attention(format!("{settings}: it is no plain file")),
        Err(error) => Err((Standing::Failed, format!("{settings}: {error}"))),
    }
}

/// The steps that were applied and that can be looked at again.
///
/// # Errors
///
/// Says why they cannot be told, and how the machine stands then.
pub(super) fn applied(kit: &Kit, look: &dyn Look) -> Result<Vec<Applied>, (Standing, String)> {
    let checks = service::checks(&own_settings(look)?);
    let wrong = |why| {
        (
            Standing::NeedsAttention,
            format!("{}: {why}", service::SETTINGS),
        )
    };
    let checks = checks.map_err(wrong)?;
    let known = kit.kept();
    let applied = checks.into_iter().map(|setting| {
        let mut known = known.iter();
        let known = known.find(|(_, kept)| kept.step == setting.step);
        Applied {
            kept: known.map(|(_, kept)| *kept),
            marketplace: known.and_then(|(name, _)| name.map(str::to_owned)),
            setting,
        }
    });
    Ok(applied.collect())
}

/// `hostmux repair`: shows what no longer holds, and puts it back after a yes.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn repair(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It looks at the coordinator's key.
    keep_out_of_dumps()?;
    let Some(options) = options(args, &["--yes", "--dry-run", "--lost-holds"]) else {
        return usage(session, "repair");
    };
    if options.lost_holds {
        // What is lost is for a person to judge, so nothing says yes to it in advance.
        return match options.yes {
            true => usage(session, "repair"),
            false => lost::recover(options.dry_run, kit, session),
        };
    }
    if options.dry_run {
        let look = session.hosts.look();
        return Ok(match plan(&*look, kit, session)? {
            Ok(planned) => {
                let mut standing = planned.standing;
                if planned.plan.missing().next().is_none() {
                    let coordinator = coordinator(kit, &*look, &planned.record, session)?;
                    standing = standing.max(coordinator);
                }
                standing = standing.max(half_done(kit, &*look, &planned.record, session)?);
                writeln!(session.out, "This was a dry run. Nothing was changed.")?;
                exit_of(standing)
            }
            Err(exit) => exit,
        });
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let act = &*act;
    let planned = match plan(act.as_look(), kit, session)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    if planned.plan.missing().next().is_none() {
        let coordinator = coordinator(kit, act.as_look(), &planned.record, session)?;
        let half_done = half_done(kit, act.as_look(), &planned.record, session)?;
        return Ok(exit_of(planned.standing.max(coordinator).max(half_done)));
    }
    if let Some(exit) = has_no_yes(&options, session)? {
        return Ok(exit);
    }

    // From here on the machine is changed.
    let _lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "a setup, repair or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    let mut record = match Record::read(act.as_look()) {
        Ok(record) if record == planned.record => record,
        Ok(_) => {
            let why = "another run changed this machine meanwhile. Run this again to see what is \
                       missing now";
            return attention(session, why);
        }
        Err(error) => return failed(session, &error.to_string()),
    };
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    let keys = Keys::new();
    writeln!(session.out)?;
    // Each step is repaired by itself: one that fails, or that has to be done by hand, keeps
    // no other marketplace from getting its own back.
    let mut stops = Vec::new();
    for step in &planned.plan.steps {
        if !matches!(step.probe, Probe::Needed(_)) {
            continue;
        }
        let one = Plan {
            steps: vec![step.clone()],
        };
        let result = with_hands(act, clock, &keys, kit, session.out, |hands| {
            engine::apply(&planned.steps, &one, &mut record, &[], hands)
        });
        match result {
            Ok(_) => {}
            Err(stop) => {
                let is_last = matches!(
                    stop,
                    Stop::Unrecorded { .. }
                        | Stop::Failed {
                            coordinator: Coordinator::Down | Coordinator::Unseen,
                            ..
                        }
                );
                stops.push(stop);
                if is_last {
                    break;
                }
            }
        }
    }
    for stop in &stops {
        show::stopped_at(session.err, stop, "This step was not repaired")?;
    }
    let mut now = Plan::build(&planned.steps, act.as_look(), &record);
    now.hold_back(act.as_look(), &|look, changes| kit.comes_up(look, changes));
    let is_left = now.steps.iter().any(|it| it.probe != Probe::Satisfied);
    writeln!(session.out)?;
    if is_left {
        writeln!(session.out, "These steps still do not hold:")?;
        show::unsatisfied(session.out, &now)?;
    } else {
        writeln!(session.out, "Every step of setup holds again.")?;
    }
    let coordinator = coordinator(kit, act.as_look(), &record, session)?;
    if coordinator == Standing::Ready {
        let text = "The coordinator looks again within half a minute if it knew of this, and grants \
                    holds that depend on a step once it has seen that the step holds. `hostmux \
                    status` says what it knows.";
        show::wrapped(session.out, "", text)?;
    }
    let half_done = half_done(kit, act.as_look(), &record, session)?;
    Ok(match stops.is_empty() {
        true => exit_of(standing(&now, false).max(coordinator).max(half_done)),
        false => Exit::Failed,
    })
}

/// Says what a `remove` left behind. It is no step of setup, and a repair does not end it.
fn half_done(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    session: &mut Session<'_>,
) -> io::Result<Standing> {
    let Some(connected) = connected(look) else {
        return Ok(Standing::Ready);
    };
    let is_connected = |name: &str| connected.contains(name);
    let mut left = super::half_done(kit, look, record, &is_connected);
    left.extend(super::kept_for_nobody(kit, look, &is_connected, ""));
    for why in &left {
        show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
    }
    Ok(match left.is_empty() {
        true => Standing::Ready,
        false => Standing::NeedsAttention,
    })
}

/// Whether the coordinator runs, has read what setup wrote and would come up again. A repair
/// does not start it: somebody may have stopped it on purpose.
pub(super) fn coordinator(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    session: &mut Session<'_>,
) -> io::Result<Standing> {
    let (standing, text) = match look.service(NAME) {
        Ok(service) if service.is_active => {
            let troubles = troubles_of_a_running(kit, look, record);
            for why in &troubles {
                show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
            }
            return Ok(match troubles.is_empty() {
                true => Standing::Ready,
                false => Standing::NeedsAttention,
            });
        }
        Ok(_) => (Standing::NeedsAttention, does_not_run(kit, look)),
        Err(error) => (
            Standing::Failed,
            format!("whether the coordinator runs cannot be told: {error}"),
        ),
    };
    show::wrapped(session.err, "hostmux: ", &format!("{text}."))?;
    Ok(standing)
}

/// What is wrong with a coordinator that runs and that it cannot say itself: it would not come
/// up again, or it has not read what an earlier run wrote.
pub(super) fn troubles_of_a_running(kit: &Kit, look: &dyn Look, record: &Record) -> Vec<String> {
    let mut troubles = Vec::new();
    if let Ok(false) = look.is_this_program(PROGRAM) {
        troubles.push(format!(
            "the coordinator runs, and this copy of hostmux cannot tell whether it would come up \
             again, because {PROGRAM} is another build of hostmux. Run that one instead"
        ));
    } else if let Err(why) = kit.comes_up(look, &[]) {
        troubles.push(format!(
            "the coordinator runs, and would not come up again, after a restart of the machine for \
             example. Do not start it again before this is put right: {why}"
        ));
    }
    let places = unread(look, record);
    if !places.is_empty() {
        troubles.push(format!(
            "an earlier run was stopped before the coordinator had read {}. `{SETUP_AGAIN}` goes on \
             with it",
            places.join(" and ")
        ));
    }
    troubles
}

/// What an earlier run wrote for a coordinator that may not have read it yet.
fn unread(look: &dyn Look, record: &Record) -> Vec<String> {
    let settings = match look.find(service::SETTINGS) {
        Ok(Found::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        _ => String::new(),
    };
    let is_read = |change: &Change| match change {
        Change::File { .. } => change.restarts(),
        // One that no settings name is of no use to it.
        Change::Key { path, .. } => settings.contains(path.as_str()),
        // The user's own step is looked at with the others.
        _ => false,
    };
    let rows = record.changes.iter();
    let rows = rows.filter(|row| row.state == State::Started && is_read(&row.change));
    rows.map(|row| row.change.place()).collect()
}

/// That the coordinator does not run, and what to do about it. Starting it is no advice if
/// it would not come up.
pub(super) fn does_not_run(kit: &Kit, look: &dyn Look) -> String {
    let what = "the coordinator does not run, so no GPU is protected from a double booking";
    if let Ok(false) = look.is_this_program(PROGRAM) {
        let holds = Change::Holds.place();
        let lost = match look.about(&holds) {
            Ok(None) => format!(" {holds}, which has every hold, is not there, so it was lost."),
            _ => String::new(),
        };
        return format!(
            "{what}.{lost} This copy of hostmux cannot tell whether it would come up, because \
             {PROGRAM} is another build of hostmux. Run that one instead"
        );
    }
    match kit.comes_up(look, &[]) {
        Ok(()) => format!(
            "{what}. `systemctl start {NAME}` starts it, and `journalctl -u {NAME}` says why \
             it ended"
        ),
        Err(why) => format!("{what}. It cannot be started before this is put right: {why}"),
    }
}

/// Why nothing is done, if nobody says yes.
pub(super) fn has_no_yes(options: &Options, session: &mut Session<'_>) -> io::Result<Option<Exit>> {
    if options.yes {
        return Ok(None);
    }
    if !session.person.is_there() {
        let why = "nobody is at a terminal to say yes to the plan. `--yes` says it";
        return attention(session, why).map(Some);
    }
    writeln!(session.out)?;
    if !says_yes(session, "Do what this plan says?")? {
        return attention(session, "there was no yes to the plan").map(Some);
    }
    Ok(None)
}

struct Planned {
    record: Record,
    steps: Vec<Step>,
    plan: Plan,
    standing: Standing,
}

/// How the machine stands. With `can_repair`, what is only missing is no trouble yet.
fn standing(plan: &Plan, can_repair: bool) -> Standing {
    let steps = plan.steps.iter().map(|step| match step.probe {
        Probe::Satisfied => Standing::Ready,
        Probe::Needed(_) if can_repair => Standing::Ready,
        Probe::Needed(_) | Probe::Blocked(_) => Standing::NeedsAttention,
        Probe::Unknown(_) => Standing::Failed,
    });
    steps.max().unwrap_or(Standing::Ready)
}

/// Setup's record, for what goes on with it. No uninstall was stopped on its way.
pub(super) fn own_record(
    look: &dyn Look,
    session: &mut Session<'_>,
) -> io::Result<Result<Record, Exit>> {
    let record = match Record::read(look) {
        Ok(record) => record,
        Err(error @ RecordError::Unknown(_)) => {
            let hint = match look.is_root() {
                true => "",
                false => ". Run this with `sudo`",
            };
            return failed(session, &format!("{error}{hint}")).map(Err);
        }
        Err(error @ RecordError::Unusable(_)) => {
            writeln!(session.err, "hostmux: {error}.")?;
            return Ok(Err(Exit::Attention));
        }
    };
    match is_not_half_gone(&record) {
        Ok(()) => Ok(Ok(record)),
        Err(why) => attention(session, &why).map(Err),
    }
}

/// Reads what no longer holds, and shows what would be done about it.
fn plan(
    look: &dyn Look,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Result<Planned, Exit>> {
    let record = match own_record(look, session)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let applied = match applied(kit, look) {
        Ok(applied) => applied,
        Err((standing, why)) => {
            writeln!(session.err, "hostmux: {why}. Nothing was changed.")?;
            return Ok(Err(exit_of(standing)));
        }
    };
    let steps: Vec<Step> = applied
        .iter()
        .filter_map(|it| Some(it.kept.as_ref()?.as_step(it.marketplace.as_deref())))
        .collect();
    let mut plan = Plan::build(&steps, look, &record);
    plan.hold_back(look, &|look, changes| kit.comes_up(look, changes));
    let unknown = applied.iter().filter(|it| it.kept.is_none()).count();
    let mut standing = standing(&plan, true);
    let is_whole = plan.steps.iter().all(|it| it.probe == Probe::Satisfied);
    if applied.is_empty() {
        let text = "The coordinator's settings name no step of setup, so there is nothing to \
                    repair. `hostmux setup` writes them.";
        show::wrapped(session.out, "", text)?;
    } else if is_whole && !unread(look, &record).is_empty() {
        let text = "Every file of setup is as it was written, and the coordinator may not have read \
                    all of it. A repair does not change that.";
        show::wrapped(session.out, "", text)?;
    } else if is_whole {
        writeln!(session.out, "Every step of setup holds.")?;
    }
    if plan.missing().next().is_some() {
        let missing = plan.steps.iter();
        let missing = missing.filter(|it| matches!(it.probe, Probe::Needed(_)));
        let missing: Vec<&str> = missing.map(|it| it.id.as_str()).collect();
        let text = format!("No longer as setup left it: {}.", missing.join(", "));
        show::wrapped(session.out, "", &text)?;
        writeln!(session.out, "The plan. Nothing has changed yet.")?;
        show::steps(session.out, kit, &plan)?;
    }
    let is_blocked =
        |it: &engine::Planned| matches!(it.probe, Probe::Blocked(_) | Probe::Unknown(_));
    if plan.steps.iter().any(is_blocked) {
        writeln!(session.out, "\nThis is not put right by a repair:")?;
        show::troubles(session.out, plan.steps.iter())?;
    }
    if unknown > 0 {
        standing = standing.max(Standing::NeedsAttention);
        let text = format!(
            "hostmux: the settings name {unknown} steps that this build does not know. `hostmux \
             setup` writes them anew."
        );
        show::wrapped(session.err, "", &text)?;
    }
    Ok(Ok(Planned {
        record,
        steps,
        plan,
        standing,
    }))
}
