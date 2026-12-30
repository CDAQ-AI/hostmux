//! `usage earnings`: whether the coordinator asks a marketplace what the host earned there.
//!
//! It is off until the host turns it on, by a plan that says which permission it takes. It
//! writes the coordinator's settings again, with every marketplace as it is, by setup's own step
//! and engine, as `set priority` does.

use std::io;

use serde_json::{Value, json};

use super::one::{known, present};
use super::priority::{Done, Planned, STEPS, carry_out};
use super::repair::{coordinator, has_no_yes, other_settings, own_record, seen};
use super::{exit_of, options, refused, show, to_change, usage};
use crate::cli::{Exit, Session};
use crate::engine::change::Keys;
use crate::engine::host::Look;
use crate::engine::{Plan, Step};
use crate::recipe::goes_by::Heard;
use crate::recipe::{At, Kit, Setting, Standing};
use crate::secret::keep_out_of_dumps;

/// `hostmux usage earnings <on|off> <marketplace>`.
pub(super) fn set(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // Whether the coordinator would start again takes a look at its keys.
    keep_out_of_dumps()?;
    let (is_on, name, rest) = match args {
        ["on", name, rest @ ..] => (true, *name, rest),
        ["off", name, rest @ ..] => (false, *name, rest),
        _ => return usage(session, "usage"),
    };
    let Some(options) = options(rest, &["--yes", "--dry-run"]) else {
        return usage(session, "usage");
    };
    let name = match known(kit, name) {
        Ok(entry) => entry.name.clone(),
        Err((exit, why)) => return refused(session, exit, &why),
    };
    if options.dry_run {
        let look = session.hosts.look();
        if let Err(exit) = plan(&*look, kit, &name, is_on, session)? {
            return Ok(exit);
        }
        writeln!(session.out, "This was a dry run. Nothing was changed.")?;
        return Ok(Exit::Ok);
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let planned = match plan(act.as_look(), kit, &name, is_on, session)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    if let Some(exit) = has_no_yes(&options, session)? {
        return Ok(exit);
    }
    let word = if is_on { "on" } else { "off" };
    let done = Done {
        not_done: "Nothing about the earnings was changed",
        again: &format!("hostmux usage earnings {word} {name}"),
        done: &match is_on {
            true => format!(
                "The coordinator reads what was earned on {} from now on. `hostmux usage` shows it.",
                title(kit, &name)
            ),
            false => format!(
                "The coordinator does not ask {} for earnings any more. What it said before is still \
                 on this machine until `hostmux usage clear`.",
                title(kit, &name)
            ),
        },
    };
    carry_out(planned, &*act, kit, &done, session)
}

fn title<'a>(kit: &'a Kit, name: &'a str) -> &'a str {
    kit.entry(name).map_or(name, |entry| entry.title.as_str())
}

/// Reads what is set, and shows what would be. What comes back is something to do.
fn plan(
    look: &dyn Look,
    kit: &Kit,
    name: &str,
    is_on: bool,
    session: &mut Session<'_>,
) -> io::Result<Result<Planned, Exit>> {
    let title = title(kit, name);
    let Some(offer) = kit.recipe(name).and_then(|recipe| recipe.earnings()) else {
        let why = format!("this build of hostmux cannot read what was earned on {title}");
        return refused(session, Exit::NotBuilt, &why).map(Err);
    };
    let record = match own_record(look, session)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let mut choices = match present(kit, look) {
        Ok(choices) => choices,
        Err((standing, why)) => return refused(session, exit_of(standing), &why).map(Err),
    };
    let choice = choices.chosen.get_mut(name);
    let Some(Setting::Watched(entry)) = choice.and_then(|it| it.setting.as_mut()) else {
        let why = format!("{title} is not connected on this machine");
        return refused(session, Exit::Attention, &why).map(Err);
    };
    let was_on = entry["earnings"] == json!(true);
    if let Value::Object(fields) = entry {
        match is_on {
            true => fields.insert("earnings".to_owned(), json!(true)),
            false => fields.remove("earnings"),
        };
    }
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
    let what = "This cannot be changed as the machine is now:";
    if let Some(exit) = show::in_the_way(session.out, &plan, what)? {
        return Ok(Err(exit));
    }
    let word = |is_on| if is_on { "read" } else { "not read" };
    if plan.missing().next().is_none() {
        let says = format!(
            "What was earned on {title} is {} already. Nothing to do.",
            word(was_on)
        );
        show::wrapped(session.out, "", &says)?;
        if is_on {
            show::wrapped(session.out, "", offer.key)?;
        }
        let other = other_settings(kit, look, &record, &seen);
        if let Some((_, why)) = &other {
            show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
        }
        let standing = coordinator(kit, look, &record, &seen, session)?;
        let other = other.map_or(Standing::Ready, |it| it.0);
        return Ok(Err(exit_of(standing.max(other))));
    }
    let out = &mut *session.out;
    writeln!(out, "The plan. Nothing has changed yet.")?;
    let says = format!(
        "What was earned on {title} is {} now, and {} after this.",
        word(was_on),
        word(is_on)
    );
    show::wrapped(out, "", &says)?;
    if is_on {
        show::wrapped(out, "", offer.says)?;
        show::wrapped(out, "", offer.key)?;
    }
    show::steps(out, kit, &plan)?;
    writeln!(out)?;
    let effect = "It ends no rental. The coordinator reads its settings when it starts, so one that \
                  runs starts again, and keeps every hold. A request that it is still working on at \
                  that moment is refused. One that is stopped is not started.";
    show::wrapped(out, "", effect)?;
    Ok(Ok(Planned {
        record,
        steps,
        plan,
        choices,
    }))
}
