//! `set priority`: the machine's one setting of who may take a GPU from whom.
//!
//! It writes the coordinator's settings again, with every marketplace as it is, by setup's own
//! step and engine. What a priority risks is accepted here as setup has it accepted, and
//! `--yes` alone never does.

use std::io;

use serde_json::Value;

use super::one::connected_now;
use super::repair::{coordinator, has_no_yes, other_settings, own_record, seen};
use super::{
    attention, exit_of, failed, half_done, lock, options, read_answers, refused, says_yes, show,
    to_change, usage, with_hands,
};
use crate::cli::{Exit, Session};
use crate::clock::SystemClock;
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Act, Look};
use crate::engine::record::{Record, State};
use crate::engine::{self, Plan, Step, Stop};
use crate::recipe::goes_by::{GoesBy, Heard, as_planned};
use crate::recipe::list::Risk;
use crate::recipe::machine::NAME;
use crate::recipe::{At, Choices, Kit, Priority, Standing};
use crate::secret::keep_out_of_dumps;
use crate::service::SETTINGS;

/// The machine's own steps that this takes. The coordinator's start is none of them: whoever
/// stopped it did so for a reason.
pub(super) const STEPS: [&str; 3] = ["machine-program", "machine-watched", "machine-settings"];

/// What would be done.
pub(super) struct Planned {
    pub(super) record: Record,
    pub(super) steps: Vec<Step>,
    pub(super) plan: Plan,
    /// The marketplaces that are connected, as they are wanted.
    pub(super) choices: Choices,
}

/// `hostmux set priority <never_displace|on_demand_first>`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn set(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // Whether the coordinator would start again takes a look at its keys.
    keep_out_of_dumps()?;
    let (wanted, rest) = match args {
        ["priority", "never_displace", rest @ ..] => (Priority::NeverDisplace, rest),
        ["priority", "on_demand_first", rest @ ..] => (Priority::OnDemandFirst, rest),
        _ => return usage(session, "set"),
    };
    let Some(options) = options(rest, &["--answers", "--yes", "--dry-run"]) else {
        return usage(session, "set");
    };
    if wanted == Priority::OnDemandFirst && !kit.can_displace {
        let why = "this build has no option to displace a renter, so the priority can only be \
                   never_displace";
        return refused(session, Exit::NotBuilt, why);
    }
    if options.dry_run {
        let look = session.hosts.look();
        let planned = match plan(&*look, kit, wanted, session)? {
            Ok(planned) => planned,
            Err(exit) => return Ok(exit),
        };
        let risks = risks(kit, &planned.choices);
        if let Some(file) = &options.answers {
            if let Some(exit) = lacks(&*look, kit, file, &risks, session)? {
                return Ok(exit);
            }
        } else {
            for risk in &risks {
                writeln!(session.out)?;
                show::risk(session.out, risk)?;
            }
            if !risks.is_empty() {
                writeln!(session.out)?;
                let text = "Each risk needs a yes of its own.";
                show::wrapped(session.out, "", text)?;
            }
        }
        writeln!(session.out, "This was a dry run. Nothing was changed.")?;
        return Ok(Exit::Ok);
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let (act, look) = (&*act, act.as_look());
    let planned = match plan(look, kit, wanted, session)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    let risks = risks(kit, &planned.choices);
    let not_accepted = match &options.answers {
        Some(file) => lacks(look, kit, file, &risks, session)?,
        None => refuses(&risks, None, session)?,
    };
    if let Some(exit) = not_accepted {
        return Ok(exit);
    }
    if let Some(exit) = has_no_yes(&options, session)? {
        return Ok(exit);
    }

    let done = Done {
        not_done: "The priority was not changed",
        again: &format!("hostmux set priority {}", word(wanted)),
        done: &format!("The coordinator's settings say {} now.", word(wanted)),
    };
    carry_out(planned, act, kit, &done, session)
}

/// What is said of a change to the settings once it is over.
pub(super) struct Done<'a> {
    /// That it was not made, before why.
    pub(super) not_done: &'a str,
    /// The command that tries it again.
    pub(super) again: &'a str,
    /// That it was.
    pub(super) done: &'a str,
}

/// Does what a plan says that the host has agreed to.
pub(super) fn carry_out(
    planned: Planned,
    act: &dyn Act,
    kit: &Kit,
    says: &Done<'_>,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let look = act.as_look();
    // From here on the machine is changed.
    let _lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "a setup, repair or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    let mut record = match Record::read(look) {
        Ok(record) if record == planned.record => record,
        Ok(_) => {
            let why = "another run changed this machine meanwhile. Run this again to see how it is \
                       now";
            return attention(session, why);
        }
        Err(error) => return failed(session, &error.to_string()),
    };
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    let keys = Keys::new();
    writeln!(session.out)?;
    let steps = as_planned(planned.steps, &planned.plan);
    let done = with_hands(act, clock, &keys, kit, session.out, |hands| {
        engine::apply(&steps, &planned.plan, &mut record, &[], hands)
    });
    if let Err(stop) = done {
        show::stopped_at(session.err, &stop, says.not_done)?;
        writeln!(
            session.err,
            "Run `{}` again once that is put right.",
            says.again
        )?;
        return Ok(match stop {
            Stop::Changed(_) => Exit::Attention,
            _ => Exit::Failed,
        });
    }
    show::wrapped(session.out, "", says.done)?;
    let seen = seen(look, &record);
    coordinator(kit, look, &record, &seen, session).map(exit_of)
}

const fn word(priority: Priority) -> &'static str {
    match priority {
        Priority::NeverDisplace => "never_displace",
        Priority::OnDemandFirst => "on_demand_first",
    }
}

/// What the priority risks on the marketplaces that are connected. What connecting them risks
/// was accepted when they were.
fn risks<'a>(kit: &'a Kit, choices: &'a Choices) -> Vec<&'a Risk> {
    let mut risks = kit.risks(choices);
    risks.retain(|risk| risk.only_on_demand_first);
    risks
}

/// That a plan has the coordinator go by another priority than setup's record has, which somebody
/// put into the settings by hand or a run that was stopped did not replace,
/// with what it risks. Nothing if it is the one that the record has, or if the plan has no
/// settings read. `whole` is everybody who is connected after it.
pub(super) fn by_hand(kit: &Kit, record: &Record, plan: &Plan, whole: &Choices) -> Option<String> {
    let is_read = |change: &Change| matches!(change, Change::File { path, .. } if path == SETTINGS);
    if !plan.missing().any(|(_, change)| is_read(change)) {
        return None;
    }
    let (last, state) = record.last_text(SETTINGS)?;
    let last: Value = serde_json::from_str(last).ok()?;
    let last = last["priority"].as_str();
    let last = last.unwrap_or(word(Priority::NeverDisplace));
    let now = whole.priority;
    if last == word(now) {
        return None;
    }
    let risks = risks(kit, whole).into_iter().map(|risk| {
        let (id, title) = (&risk.id, &risk.marketplace);
        format!(" Risk {id} ({title}): {}", risk.says)
    });
    let why = match state {
        State::Done => "so somebody changed it by hand",
        // Whether that run came to write it, or somebody put the old one back, cannot be told.
        State::Started => "from a run that was stopped on its way",
    };
    Some(format!(
        "The priority in {SETTINGS} is {}, and in setup's record it is {last}, {why}. After this \
         the coordinator goes by {}. {}{}",
        word(now),
        word(now),
        meaning(now),
        risks.collect::<String>()
    ))
}

/// Asks for a yes to each risk, and says why nothing is done without one. `with` says it for a
/// program that takes no answers file.
pub(super) fn refuses(
    risks: &[&Risk],
    with: Option<&str>,
    session: &mut Session<'_>,
) -> io::Result<Option<Exit>> {
    for risk in risks {
        writeln!(session.out)?;
        show::risk(session.out, risk)?;
        if session.person.is_there() && !says_yes(session, "Do you accept this risk?")? {
            return attention(session, "the risk was not accepted").map(Some);
        }
    }
    if risks.is_empty() || session.person.is_there() {
        return Ok(None);
    }
    let why = "nobody is at a terminal to accept these risks, and `--yes` does not. An answers file \
               that names each in `accept_risks` does, with `--answers <file>`";
    attention(session, with.unwrap_or(why)).map(Some)
}

/// Says which risks an answers file does not accept, if there is one. Nothing else of the file
/// is used.
pub(super) fn lacks(
    look: &dyn Look,
    kit: &Kit,
    file: &str,
    risks: &[&Risk],
    session: &mut Session<'_>,
) -> io::Result<Option<Exit>> {
    let accepted = match read_answers(look, kit, file) {
        Ok(answers) => answers.accepted_risks,
        Err(why) => return failed(session, &why).map(Some),
    };
    let open = risks.iter().filter(|risk| !accepted.contains(&risk.id));
    let open: Vec<&Risk> = open.copied().collect();
    if open.is_empty() {
        return Ok(None);
    }
    show::not_accepted(session.out, &open)?;
    writeln!(session.out, "Nothing was changed.")?;
    Ok(Some(Exit::Attention))
}

/// Reads what is set, and shows what would be. What comes back is something to do.
fn plan(
    look: &dyn Look,
    kit: &Kit,
    wanted: Priority,
    session: &mut Session<'_>,
) -> io::Result<Result<Planned, Exit>> {
    let record = match own_record(look, session)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let mut choices = match connected_now(kit, look) {
        Ok(choices) => choices,
        Err((standing, why)) => return refused(session, exit_of(standing), &why).map(Err),
    };
    let was = std::mem::replace(&mut choices.priority, wanted);
    let seen = seen(look, &record);
    let keys = Keys::new();
    let steps = kit.steps(&choices, At { look, keys: &keys }).into_iter();
    let steps: Vec<Step> = steps
        .filter(|step| step.marketplace.is_none() && STEPS.contains(&step.id.as_str()))
        .collect();
    let mut plan = Plan::build(&steps, &Heard::new(look), &record);
    if !plan.is_blocked() && !plan.is_unknown() {
        plan.hold_back(look, &|look, changes| kit.comes_up(look, changes));
    }
    let what = "The priority cannot be changed as the machine is now:";
    if let Some(exit) = show::in_the_way(session.out, &plan, what)? {
        return Ok(Err(exit));
    }
    // A key that is left of one that is not connected any more is no reason to wait.
    let is_connected = |name: &str| choices.chosen.contains_key(name);
    let half_done = half_done(kit, look, &record, &is_connected);
    if plan.missing().next().is_none() {
        // That the settings say so is no word that the coordinator does.
        let other = other_settings(kit, look, &record, &seen);
        let text = match &other {
            None => format!("The priority is {} already. Nothing to do.", word(was)),
            Some(_) => format!("The settings say {} already.", word(was)),
        };
        show::wrapped(session.out, "", &text)?;
        for note in &half_done {
            show::wrapped(session.out, "", &format!("{note}."))?;
        }
        if let Some((_, why)) = &other {
            show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
        }
        let standing = coordinator(kit, look, &record, &seen, session)?;
        let other = other.map_or(Standing::Ready, |it| it.0);
        return Ok(Err(exit_of(standing.max(other))));
    }
    let is_active = match look.service(NAME) {
        Ok(service) => service.is_active,
        Err(error) => {
            let why = format!("whether the coordinator runs cannot be told: {error}");
            return refused(session, exit_of(Standing::Failed), &why).map(Err);
        }
    };
    let out = &mut *session.out;
    writeln!(out, "The plan. Nothing has changed yet.")?;
    let last = record.last_text(SETTINGS);
    let goes_by = match &seen {
        Ok(Some(it)) => it.goes_by,
        _ => GoesBy::Untold,
    };
    let change = match (was == wanted, goes_by) {
        (true, _) if last.is_some_and(|(_, state)| state == State::Started) => format!(
            "The settings say {} already, and an earlier run was stopped before the coordinator had \
             read them",
            word(was)
        ),
        (true, GoesBy::Others) => format!(
            "The settings say {} already, and the coordinator goes by other settings: it has not \
             read these since it started",
            word(was)
        ),
        // Somebody put earlier ones back, or this hostmux writes something else of them anew.
        (true, GoesBy::These) => format!(
            "The settings say {} already, and the coordinator has read them. They are not as setup \
             wrote them last or would write them now",
            word(was)
        ),
        (true, GoesBy::Unsaid | GoesBy::Silent | GoesBy::Starting | GoesBy::Untold) => format!(
            "The settings say {} already, and are not as setup wrote them last or would write them \
             now, so the coordinator may not have read them",
            word(was)
        ),
        (false, GoesBy::Others) => format!(
            "The settings say {} now, and the coordinator goes by other settings: it has not read \
             these since it started. The priority is {} after this",
            word(was),
            word(wanted)
        ),
        (false, _) => format!(
            "The priority is {} now, and {} after this",
            word(was),
            word(wanted)
        ),
    };
    show::wrapped(out, "", &format!("{change}."))?;
    show::wrapped(out, "", meaning(wanted))?;
    show::steps(out, kit, &plan)?;
    writeln!(out)?;
    let effect = match is_active {
        true => {
            "It applies to new requests only, and ends no rental. The coordinator reads its settings \
             when it starts, so it starts again, and keeps every hold. A request that it is still \
             working on at that moment is refused."
        }
        false => {
            "It applies to new requests only, and ends no rental. The coordinator does not run, and \
             this does not start it. It reads the settings at its next start."
        }
    };
    show::wrapped(out, "", effect)?;
    for note in &half_done {
        show::wrapped(out, "", &format!("{note}."))?;
    }
    Ok(Ok(Planned {
        record,
        steps,
        plan,
        choices,
    }))
}

const fn meaning(priority: Priority) -> &'static str {
    match priority {
        Priority::NeverDisplace => {
            "A renter who is on a GPU keeps it until they finish, on every marketplace."
        }
        Priority::OnDemandFirst => {
            "An on-demand renter of one marketplace may take a GPU from an interruptible renter of \
             another one, whose own marketplace is asked to make them go. Idle GPUs are used first, \
             and an on-demand renter never has to go."
        }
    }
}
