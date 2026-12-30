//! `release`: ends a hold that its holder forgot, after the host's yes.
//!
//! The coordinator releases it, through its local interface, as it does for an agent. What
//! only the host can judge is whether the renter has gone. The machine is asked first, and
//! while it shows something on the GPUs, one yes is not enough.

use std::io;

use serde_json::Value;

use super::repair::does_not_run;
use super::status::{as_line, socket, text};
use super::{attention, failed, says_yes, show, to_change, usage};
use crate::cli::{Exit, Session};
use crate::clock::SystemClock;
use crate::coordinator::book::is_hold_id;
use crate::engine::host::{Act, Look};
use crate::local::client::Silence;
use crate::recipe::Kit;
use crate::recipe::machine::NAME;
use crate::text::printable;

/// `hostmux release <hold>`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn release(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    let id = match args {
        [id] if is_hold_id(id) => *id,
        _ => return usage(session, "release"),
    };
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let look = act.as_look();
    let socket = socket(look);
    let hold = match find(&*act, &socket, id) {
        Ok(Some(hold)) => hold,
        Ok(None) => {
            let why = "the coordinator has no such hold. `hostmux status` lists them all";
            return attention(session, why);
        }
        Err(why) => {
            return match look.service(NAME) {
                Ok(service) if !service.is_active => {
                    attention(session, &does_not_run(kit, look, service.is_changing))
                }
                _ => failed(
                    session,
                    &format!("{why}. {}", if_it_stays_silent(kit, look)),
                ),
            };
        }
    };
    if hold["phase"] != "granted" {
        let why = "this hold is not granted yet: the coordinator is still working on it. Look again \
                   in a moment";
        return attention(session, why);
    }

    let clock = SystemClock::default();
    let now = session.clock.unwrap_or(&clock).now();
    show::wrapped(session.out, "", &format!("{}.", as_line(kit, &hold, now)))?;
    let is_kept = hold["kind"] == "standing";
    let warning = match is_kept {
        true => {
            "It keeps these GPUs for that marketplace. Without it every marketplace can rent them \
             out, as far as nobody has them. No rental ends, and a renter who is on one stays."
        }
        false => {
            "Clearing it frees the GPUs on every marketplace, and a renter still running there would \
             then be double-booked."
        }
    };
    show::wrapped(session.out, "", warning)?;
    if !session.person.is_there() {
        return attention(session, "nobody is at a terminal to say yes to this");
    }
    if !says_yes(session, "Clear this hold?")? {
        return attention(session, "there was no yes");
    }
    // The question can stand there for a while, so this is read after the answer.
    // A renter on a GPU that is only kept has a hold of their own, or is seen by it.
    let what = if is_kept { None } else { runs_on(look, &hold) };
    if let Some(what) = what {
        let text = format!(
            "{what}. If that is a renter, somebody else can be given the same GPU while they are \
             still on it."
        );
        show::wrapped(session.out, "", &text)?;
        let question = "Clear the hold all the same, and risk a DOUBLE BOOKING?";
        if !says_yes(session, question)? {
            return attention(session, "there was no second yes");
        }
    }

    let path = format!("/v1/holds/{id}/release");
    match act.ask_coordinator(&socket, "POST", &path, None) {
        Ok((200, _)) => {
            let text = "The hold is cleared. The coordinator removes its blocks, and asks a \
                        marketplace that does not answer again until it has. If the holder's agent \
                        still counts on the hold, it asks for a new one.";
            show::wrapped(session.out, "", text)?;
            Ok(Exit::Ok)
        }
        Ok((404, _)) => attention(session, "the hold has just ended by itself"),
        Ok((_, answer)) => {
            let why = answer["error"]["message"].as_str();
            let why = printable(why.unwrap_or("it did not say why"));
            failed(session, &format!("the coordinator did not clear it: {why}"))
        }
        Err(Silence::NotAsked(why)) => failed(session, &why),
        Err(Silence::Unclear(why)) => {
            writeln!(
                session.err,
                "hostmux: {why}. Whether the hold is cleared cannot be told. `hostmux status` says \
                 it."
            )?;
            Ok(Exit::Failed)
        }
    }
}

/// How a coordinator that runs and does not answer gets to answer. A restart is no advice if it
/// would not come up again.
fn if_it_stays_silent(kit: &Kit, look: &dyn Look) -> String {
    match kit.comes_up(look, &[]) {
        Ok(()) => format!(
            "One that has just started may need a minute. If it stays so, `systemctl restart {NAME}` \
             starts it again, and keeps every hold"
        ),
        Err(why) => format!(
            "One that has just started may need a minute. If it stays so, stop it with `systemctl \
             stop {NAME}`, which ends no hold. It would not come up again before this is put right: \
             {why}"
        ),
    }
}

/// The hold of this name, as the coordinator has it.
fn find(act: &dyn Act, socket: &str, id: &str) -> Result<Option<Value>, String> {
    let report = match act.ask_coordinator(socket, "GET", "/v1/gpus", None) {
        Ok((200, answer)) if answer["gpus"].is_array() => answer,
        Ok((status, _)) => {
            return Err(format!(
                "the coordinator answered with status {status} when it was asked for its holds"
            ));
        }
        Err(Silence::NotAsked(why) | Silence::Unclear(why)) => return Err(why),
    };
    let gpus = report["gpus"].as_array().into_iter().flatten();
    let mut holds = gpus.flat_map(|gpu| gpu["holds"].as_array().into_iter().flatten());
    Ok(holds.find(|hold| hold["id"] == id).cloned())
}

/// What the machine shows on the hold's GPUs now, for the host. `None` if that is nothing.
fn runs_on(look: &dyn Look, hold: &Value) -> Option<String> {
    let (reading, containers) = match look.on_gpus() {
        Ok(found) => found,
        Err(error) => {
            return Some(format!(
                "WHETHER SOMETHING STILL RUNS ON ITS GPUS CANNOT BE TOLD: {error}"
            ));
        }
    };
    let gpus: Vec<String> = hold["gpus"].as_array()?.iter().map(text).collect();
    let mut there = Vec::new();
    for gpu in &gpus {
        for container in &containers {
            if container.gpus.iter().any(|it| it.as_str() == gpu) {
                there.push(format!(
                    "the container {} on {gpu}",
                    printable(&container.name)
                ));
            }
        }
        if reading.busy.iter().any(|it| it.as_str() == gpu) {
            there.push(format!("a process that computes on {gpu}"));
        }
    }
    (!there.is_empty()).then(|| format!("SOMETHING STILL RUNS THERE: {}", there.join(" and ")))
}
