//! `repair`: puts back the steps of setup that no longer hold.
//!
//! It believes only what root alone can write: the coordinator's settings, setup's record
//! and the machine itself. The coordinator is asked only which settings it read when it
//! started. What it says is told to the host, and changes nothing of what is repaired.

use std::io;

use super::one::{connected_now, is_not_half_gone};
use super::upgrade::stopped_on_its_way;
use super::{
    Options, attention, connected, exit_of, failed, left_untold, lock, lost, options, says_yes,
    show, to_change, usage, with_hands,
};
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock};
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Act, Found, HostError, Look};
use crate::engine::record::{Record, RecordError, State, Stranger};
use crate::engine::{self, Coordinator, Plan, Probe, Step, Stop};
use crate::recipe::asking;
use crate::recipe::goes_by::GoesBy;
use crate::recipe::machine::{NAME, PROGRAM, SETTINGS_STEP};
use crate::recipe::{At, Kept, Kit, SETTINGS_ANEW, SETUP_AGAIN, Standing};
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
            format!("{}: {why}. {SETTINGS_ANEW}", service::SETTINGS),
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
                    let coordinator =
                        coordinator(kit, &*look, &planned.record, &planned.seen, session)?;
                    standing = standing.max(coordinator);
                }
                let not_repaired = not_repaired(
                    kit,
                    &*look,
                    &planned.record,
                    &planned.seen,
                    After::Repair,
                    session,
                )?;
                standing = standing.max(not_repaired);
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
        let (record, seen) = (&planned.record, &planned.seen);
        let coordinator = coordinator(kit, act.as_look(), record, seen, session)?;
        let not_repaired = not_repaired(kit, act.as_look(), record, seen, After::Repair, session)?;
        return Ok(exit_of(planned.standing.max(coordinator).max(not_repaired)));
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
    let record = match Record::read(act.as_look()) {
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
    put_right(act, clock, Planned { record, ..planned }, kit, session)
}

/// Does what is missing, and says how the machine is then. Whoever calls this keeps every other
/// run out.
pub(super) fn put_right(
    act: &dyn Act,
    clock: &dyn Clock,
    planned: Planned,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let mut record = planned.record;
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
    // Once for all that is said from here on, so that none of it contradicts the rest.
    let seen = match planned.plan.missing().any(|(_, change)| change.restarts()) {
        true => after_a_start(seen(act.as_look(), &record)),
        false => seen(act.as_look(), &record),
    };
    writeln!(session.out)?;
    if is_left {
        writeln!(session.out, "These steps still do not hold:")?;
        show::unsatisfied(session.out, &now)?;
    } else {
        let text = match is_as_written(&seen) {
            true => "Every step of setup holds again.",
            false => "What was repaired holds again.",
        };
        writeln!(session.out, "{text}")?;
    }
    let coordinator = coordinator(kit, act.as_look(), &record, &seen, session)?;
    if coordinator == Standing::Ready {
        let text = "The coordinator looks again within half a minute if it knew of this, and grants \
                    holds that depend on a step once it has seen that the step holds. `hostmux \
                    status` says what it knows.";
        show::wrapped(session.out, "", text)?;
    }
    let not_repaired = not_repaired(kit, act.as_look(), &record, &seen, planned.after, session)?;
    Ok(match stops.is_empty() {
        true => exit_of(standing(&now, false).max(coordinator).max(not_repaired)),
        false => Exit::Failed,
    })
}

/// What puts steps of setup right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum After {
    /// A repair, which says that an upgrade was stopped.
    Repair,
    /// An upgrade, whose own note is still there.
    Upgrade,
}

/// Says what a repair does not end, because it is no step that the settings name: what a `remove`
/// left behind, and settings that are not those that setup wrote last or that the coordinator
/// goes by.
pub(super) fn not_repaired(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    seen: &Seen,
    after: After,
    session: &mut Session<'_>,
) -> io::Result<Standing> {
    let attention = |why| (Standing::NeedsAttention, why);
    let stopped = match after {
        After::Repair => stopped_on_its_way(look),
        After::Upgrade => None,
    };
    let mut left: Vec<_> = other_settings(kit, look, record, seen)
        .into_iter()
        .chain(stopped)
        .collect();
    match connected(look) {
        Ok(Some(connected)) => {
            let is_connected = |name: &str| connected.contains(name);
            let half_done = super::half_done(kit, look, record, &is_connected);
            let kept = super::kept_for_nobody(kit, look, &is_connected, "");
            left.extend(half_done.into_iter().chain(kept).map(attention));
        }
        // They could be read a moment ago. No answer is no word that nothing is left.
        _ => left.push((Standing::Failed, left_untold())),
    }
    for (standing, why) in &left {
        match standing {
            // It is good to know, and nothing has to be done.
            Standing::Ready => show::wrapped(session.out, "", &format!("{why}."))?,
            _ => show::wrapped(session.err, "hostmux: ", &format!("{why}."))?,
        }
    }
    let standings = left.iter().map(|it| it.0);
    Ok(standings.max().unwrap_or(Standing::Ready))
}

/// How the settings on the disk differ from what setup wrote there last.
enum Other {
    /// They name this machine on this marketplace with another number.
    Machine(String),
    /// Anything else.
    Text,
}

/// How the settings on the disk stand to those that setup wrote last, and to those that the
/// coordinator goes by.
pub(super) struct Settings {
    /// `None` too if nothing says what setup wrote, or if a run was stopped while it replaced
    /// them.
    other: Option<Other>,
    pub(super) goes_by: GoesBy,
}

/// The same, with nothing if there is no file, which is told elsewhere.
pub(super) type Seen = Result<Option<Settings>, HostError>;

impl Settings {
    /// `bytes` are what is on the disk, read before the coordinator was asked what it goes by.
    pub(super) fn of(bytes: &[u8], record: &Record, goes_by: GoesBy) -> Self {
        let is_there = |text: &str| text.as_bytes() == bytes;
        let last = record.last_text(service::SETTINGS);
        let is_last = last.is_none_or(|(last, _)| is_there(last));
        let other = match is_last {
            true => None,
            false => match record.other_machine(&String::from_utf8_lossy(bytes)) {
                Some(marketplace) => Some(Other::Machine(marketplace)),
                None => {
                    let settled = record.settled_text(service::SETTINGS);
                    (!settled.is_some_and(is_there)).then_some(Other::Text)
                }
            },
        };
        Self { other, goes_by }
    }

    /// Whether nobody else put them there, as far as the record says.
    pub(super) const fn is_setups(&self) -> bool {
        self.other.is_none()
    }
}

/// Reads the settings, and asks the coordinator which ones it goes by.
///
/// # Errors
///
/// Fails if they cannot be read.
pub(super) fn seen(look: &dyn Look, record: &Record) -> Seen {
    let Found::File(file) = look.find(service::SETTINGS)? else {
        return Ok(None);
    };
    let goes_by = GoesBy::ask(look, &file.bytes);
    Ok(Some(Settings::of(&file.bytes, record, goes_by)))
}

/// Whether the settings are as setup wrote them, and a coordinator that runs says that it goes by
/// them.
fn is_as_written(seen: &Seen) -> bool {
    matches!(seen, Ok(Some(it)) if it.is_setups()
        && matches!(it.goes_by, GoesBy::These | GoesBy::Starting | GoesBy::Untold))
}

/// The same for a run that has the coordinator start again, which looks by itself whether it
/// stays up. That one answers only after its first look, and is not waited for.
pub(super) fn after_a_start(seen: Seen) -> Seen {
    seen.map(|settings| {
        settings.map(|it| Settings {
            goes_by: match it.goes_by {
                GoesBy::Silent | GoesBy::Starting => GoesBy::Untold,
                told => told,
            },
            ..it
        })
    })
}

/// The same for a plan that has the coordinator start again. One that does not say which settings
/// it goes by, as an older one, is this build's after that.
fn before_a_start(seen: Seen) -> Seen {
    after_a_start(seen).map(|settings| {
        settings.map(|it| Settings {
            goes_by: match it.goes_by {
                GoesBy::Unsaid => GoesBy::Untold,
                told => told,
            },
            ..it
        })
    })
}

/// That a coordinator has not said which settings it goes by, for the host. One between two starts
/// is told as one that does not run. Nothing if it has said it, or if none is there.
pub(super) fn has_not_said(
    kit: &Kit,
    look: &dyn Look,
    goes_by: GoesBy,
) -> Option<(Standing, String)> {
    let settings = service::SETTINGS;
    match goes_by {
        GoesBy::Unsaid => {
            let why = format!(
                "the coordinator does not say which settings it goes by, as an older one that still \
                 runs, so it may not have read the ones in {settings}. {}",
                has_them_read(kit, look)
            );
            Some((Standing::NeedsAttention, why))
        }
        GoesBy::Silent => {
            let why = format!(
                "which settings the coordinator goes by cannot be told, because it did not \
                 answer that. {A_MINUTE}, and `hostmux status` says how it is then"
            );
            Some((Standing::Failed, why))
        }
        GoesBy::Starting => Some((Standing::NeedsAttention, does_not_run(kit, look, true))),
        GoesBy::These | GoesBy::Others | GoesBy::Untold => None,
    }
}

/// Said of a coordinator that does not answer.
pub(super) const A_MINUTE: &str = "One that has just started may need a minute";

/// What has the coordinator read the settings on the disk, if it would come up with them.
fn has_them_read(kit: &Kit, look: &dyn Look) -> String {
    match kit.comes_up(look, &[]) {
        Ok(()) => format!("`systemctl restart {NAME}` has it read them, and keeps every hold"),
        Err(_) => "It would not come up again with these, so do not start it again before that is \
                   put right"
            .to_owned(),
    }
}

/// Whether setup's own step would go on from the settings that are there, with everybody who is
/// in them as they are. It does from its own, and not from what somebody changed.
fn can_go_on(kit: &Kit, look: &dyn Look, record: &Record) -> bool {
    let Ok(choices) = connected_now(kit, look) else {
        return false;
    };
    let keys = Keys::new();
    let steps = kit.steps(&choices, At { look, keys: &keys });
    let mut steps = steps.iter().filter(|step| step.id == SETTINGS_STEP);
    steps.all(|step| {
        matches!(
            (step.probe)(look, record),
            Probe::Needed(_) | Probe::Satisfied
        )
    })
}

/// Says that the settings on the disk are not those that setup wrote last, or not those that the
/// coordinator goes by, and what goes on from there. It reads them only when it starts. That it
/// has read what somebody else wrote is a fact and no trouble.
pub(super) fn other_settings(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    seen: &Seen,
) -> Option<(Standing, String)> {
    let settings = service::SETTINGS;
    let Settings { other, goes_by } = match seen {
        Ok(seen) => seen.as_ref()?,
        Err(error) => {
            let why = format!(
                "whether the coordinator goes by what setup wrote last cannot be told. {settings}: \
                 {error}"
            );
            return Some((Standing::Failed, why));
        }
    };
    let Some(other) = other else {
        // One that was only begun to be written is named as that, with what goes on with it.
        let last = record.last_text(settings);
        let is_begun = last.is_some_and(|(_, state)| state == State::Started);
        return match goes_by {
            GoesBy::Others | GoesBy::Unsaid if is_begun => None,
            GoesBy::Others => {
                let why = format!(
                    "the coordinator goes by other settings than the ones in {settings}: it has not \
                     read these since it started. {}",
                    has_them_read(kit, look)
                );
                Some((Standing::NeedsAttention, why))
            }
            // It reads them when it starts. That it does not run is told by itself.
            GoesBy::Starting => None,
            _ => has_not_said(kit, look, *goes_by),
        };
    };
    let is_stopped = look
        .service(NAME)
        .is_ok_and(|service| !service.is_active && !service.is_changing);
    let read = match goes_by {
        GoesBy::These => "The coordinator has read it, and goes by it",
        GoesBy::Others => "The coordinator has not read it, and goes by other settings",
        GoesBy::Untold if is_stopped => "The coordinator reads it when it starts",
        GoesBy::Unsaid | GoesBy::Starting | GoesBy::Untold => {
            "The coordinator reads it only when it starts, so one that runs may still go by another \
             one"
        }
        GoesBy::Silent => {
            "Which one the coordinator goes by cannot be told, because it did not answer that. \
             One that has just started may need a minute, and `hostmux status` says how it is then"
        }
    };
    // Whoever wants the file as it is has only to have it read.
    let keep = match goes_by {
        // One that has just started would begin its first look anew.
        GoesBy::These | GoesBy::Silent => String::new(),
        GoesBy::Others | GoesBy::Unsaid | GoesBy::Starting | GoesBy::Untold => {
            match !is_stopped && kit.comes_up(look, &[]).is_ok() {
                true => format!(
                    ". If it is meant to be as it is, `systemctl restart {NAME}` has the coordinator \
                 read it, and keeps every hold"
                ),
                false => String::new(),
            }
        }
    };
    let bytes = match look.find(settings) {
        Ok(Found::File(file)) => file.bytes,
        _ => Vec::new(),
    };
    let asking = asking::named_by(kit, &bytes);
    let stranger = match record.not_from_setup(&String::from_utf8_lossy(&bytes), "") {
        Some(Stranger::Marketplace(name)) => Some(name),
        Some(Stranger::Machine(_)) | None => None,
    };
    let why = match other {
        Other::Machine(marketplace) => {
            let title = kit.entry(marketplace);
            let title = title.map_or(marketplace.as_str(), |entry| &entry.title);
            format!(
                "{settings} names this machine on {title} with another number than setup did last, \
                 and hostmux may have left blocks on that one. {read}. Run `hostmux uninstall` \
                 first, which looks at both, and then `hostmux setup`"
            )
        }
        Other::Text if can_go_on(kit, look, record) => {
            // An `add` starts no coordinator that is stopped.
            let add = connected(look).ok().flatten().filter(|_| !is_stopped);
            let add = add.and_then(|names| names.into_iter().find(|name| kit.has_recipe(name)));
            let add = add.map_or_else(String::new, |name| {
                format!(", and `hostmux add {name}` with what is in the file")
            });
            let keep = match goes_by {
                GoesBy::Others => keep.as_str(),
                _ => "",
            };
            format!(
                "{settings} is not as setup wrote it last: another one was put there. {read}. \
                 `hostmux setup` goes on from there with your answers{add}{keep}"
            )
        }
        Other::Text if !asking.is_empty() => {
            let titles = asking.join(" and ");
            format!(
                "{settings} is not as setup wrote it last: it was changed since, or an old one was \
                 put back. {read}. It lets the agent of {titles} ask, and this build of hostmux \
                 cannot connect {titles}, so setup and the commands for one marketplace do not go \
                 on from it. {}",
                asking::keep(&kit.comes_up_by_hand(look))
            )
        }
        Other::Text if stranger.is_some() => {
            let title = stranger.map_or_else(String::new, |name| asking::called(kit, &name));
            format!(
                "{settings} is not as setup wrote it last: it has the coordinator watch {title}, \
                 which setup did not write there. {read}. Setup would forget {title}, and hostmux \
                 may have blocks there. To have the file as setup writes it, run `hostmux \
                 uninstall` first, which looks there too, and then `hostmux setup`{keep}"
            )
        }
        Other::Text => format!(
            "{settings} is not as setup wrote it last: it was changed since, or an old one was put \
             back. {read}. Setup and the commands for one marketplace can refuse to go on from it. \
             To have it as setup writes it, move the file away and run `hostmux setup`{keep}"
        ),
    };
    let standing = match (other, goes_by) {
        (Other::Text, GoesBy::These) => Standing::Ready,
        (_, GoesBy::Silent) => Standing::Failed,
        _ => Standing::NeedsAttention,
    };
    Some((standing, why))
}

/// Whether the coordinator runs, has read what setup wrote and would come up again. A repair
/// does not start it: somebody may have stopped it on purpose.
pub(super) fn coordinator(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    seen: &Seen,
    session: &mut Session<'_>,
) -> io::Result<Standing> {
    // One that was between two starts when it was asked can run by now. What was seen counts.
    let was_down = matches!(seen, Ok(Some(it)) if it.goes_by == GoesBy::Starting);
    let (standing, text) = match look.service(NAME) {
        Ok(service) if service.is_active && !was_down => {
            let troubles = troubles_of_a_running(kit, look, record, seen);
            for why in &troubles {
                show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
            }
            return Ok(match troubles.is_empty() {
                true => Standing::Ready,
                false => Standing::NeedsAttention,
            });
        }
        Ok(service) => {
            // One that runs again by now was started by systemd. One that somebody stopped
            // since is not.
            let is_changing = service.is_active || service.is_changing;
            (
                Standing::NeedsAttention,
                does_not_run(kit, look, is_changing),
            )
        }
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
pub(super) fn troubles_of_a_running(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    seen: &Seen,
) -> Vec<String> {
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
    let places = unread(look, record, seen);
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
fn unread(look: &dyn Look, record: &Record, seen: &Seen) -> Vec<String> {
    let settings = match look.find(service::SETTINGS) {
        Ok(Found::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        _ => String::new(),
    };
    // What is there is not what that run wrote, so nothing goes on with it.
    let is_other = matches!(seen, Ok(Some(it)) if !it.is_setups());
    let is_read = |change: &Change| match change {
        Change::File { path, .. } if path == service::SETTINGS && is_other => false,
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
/// it would not come up, and none if systemd does it, for which `is_changing` stands: see
/// [`Service`](crate::engine::host::Service). What keeps it from coming up is said first, because
/// systemd starts such a one again and again.
pub(super) fn does_not_run(kit: &Kit, look: &dyn Look, is_changing: bool) -> String {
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
        Ok(()) if is_changing => format!(
            "{what}. That is so now: systemd is starting it again by itself, unless somebody is \
             just stopping it. Look again in a moment, with `hostmux status`. If it stays so, \
             `journalctl -u {NAME}` says why it ends"
        ),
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

/// What is missing, and how it is put right.
pub(super) struct Planned {
    pub(super) record: Record,
    steps: Vec<Step>,
    pub(super) plan: Plan,
    standing: Standing,
    seen: Seen,
    after: After,
}

impl Planned {
    /// Steps that an upgrade looked at.
    pub(super) fn new(record: Record, steps: Vec<Step>, plan: Plan) -> Self {
        Self {
            record,
            steps,
            plan,
            standing: Standing::Ready,
            seen: Ok(None),
            after: After::Upgrade,
        }
    }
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
    let seen = match plan.missing().any(|(_, change)| change.restarts()) {
        true => before_a_start(seen(look, &record)),
        false => seen(look, &record),
    };
    if applied.is_empty() {
        let text = "The coordinator's settings name no step of setup, so there is nothing to \
                    repair. `hostmux setup` writes them.";
        show::wrapped(session.out, "", text)?;
    } else if is_whole && !unread(look, &record, &seen).is_empty() {
        let text = "Every file of setup is as it was written, and the coordinator may not have read \
                    all of it. A repair does not change that.";
        show::wrapped(session.out, "", text)?;
    } else if is_whole && !is_as_written(&seen) {
        let text = match &seen {
            Ok(Some(it)) if matches!(it.goes_by, GoesBy::These | GoesBy::Others) => "",
            _ => ", and whether it goes by what setup wrote last cannot be told",
        };
        let text = format!(
            "Every step that a repair puts back holds. The coordinator's settings are none of \
             them{text}."
        );
        show::wrapped(session.out, "", &text)?;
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
        seen,
        after: After::Repair,
    }))
}
