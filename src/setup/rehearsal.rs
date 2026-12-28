//! The rehearsal: one free GPU is taken through the local interface, seen to leave
//! the offers of each watched marketplace, given back, and seen to return.
//!
//! It runs because the host asked for it, never by itself. Its hold is the
//! coordinator's to keep, so one that is cut off stays. That is said before the hold
//! is asked for, and the next rehearsal ends what an earlier one left before it
//! begins.

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::Standing;
use crate::clock::Clock;
use crate::coordinator::book::Proof;
use crate::engine::host::{Act, Found, Look};
use crate::engine::record;
use crate::local::client::Silence;
use crate::recipe::{Kit, Offers, Recipe};
use crate::service::{self, Named};

/// The hold's reference, always the same. Asked for twice, it is one hold.
const REFERENCE: &str = "hostmux-rehearsal";
/// How long a GPU may take to leave a marketplace's offers after the coordinator
/// has it blocked, or to return.
const LATE: Duration = Duration::from_secs(90);
/// Between two looks.
const POLL: Duration = Duration::from_secs(2);
/// How often a release that fails is asked for.
const TRIES: u32 = 3;
/// How a host ends a hold that a rehearsal left.
pub(super) const WAY_OUT: &str = "Run `sudo hostmux verify --rehearse`: it ends that hold first";

/// How a rehearsal ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum End {
    /// The GPU left and came back on every marketplace that lists the machine.
    Passed,
    /// None was made, and nothing was asked for.
    Deferred,
    /// A block did not work, or did not go. The coordinator refuses holds now.
    Failed,
    /// It cannot be told.
    Unclear,
}

impl End {
    pub(super) const fn standing(self) -> Standing {
        match self {
            Self::Passed => Standing::Ready,
            Self::Deferred | Self::Failed => Standing::NeedsAttention,
            Self::Unclear => Standing::Failed,
        }
    }
}

/// What was seen on one marketplace.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Seen {
    name: String,
    title: String,
    /// `false`: there was nothing to block.
    listed: bool,
    /// After how many seconds the GPU was seen to have gone.
    gone_after_s: Option<u64>,
    /// After how many seconds it was seen to be back.
    back_after_s: Option<u64>,
}

/// A rehearsal, for the host and for a program.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Rehearsal {
    pub(super) state: End,
    pub(super) says: String,
    marketplaces: Vec<Seen>,
}

/// Why it stopped, with what is known.
type Stop = (End, String);

/// One watched marketplace that lists the machine.
struct Watched<'a> {
    recipe: &'a dyn Recipe,
    setting: &'a Value,
    title: String,
    /// Where it is in what was seen.
    at: usize,
    before: Offers,
}

/// What was found when something was waited for.
enum Waited {
    /// All of it came.
    Yes,
    /// It did not come on this marketplace.
    No(String),
    /// This marketplace could not be read.
    Unread(String),
}

struct Stage<'a> {
    act: &'a dyn Act,
    clock: &'a dyn Clock,
    socket: String,
    tell: &'a mut dyn FnMut(&str),
}

fn stop<T>(end: End, why: impl Into<String>) -> Result<T, Stop> {
    Err((end, why.into()))
}

/// Seconds, rounded up: none is shown as faster than it was.
fn seconds(time: Duration) -> u64 {
    time.as_secs() + u64::from(time.subsec_nanos() > 0)
}

fn words(answer: &Value) -> String {
    let said = answer["error"]["message"].as_str();
    said.unwrap_or("it did not say why").to_owned()
}

impl Stage<'_> {
    fn read(&self, path: &str) -> Result<Value, String> {
        match self.act.ask_coordinator(&self.socket, "GET", path, None) {
            Ok((200, answer)) => Ok(answer),
            Ok((_, answer)) => Err(words(&answer)),
            Err(Silence::NotAsked(why) | Silence::Unclear(why)) => Err(why),
        }
    }

    fn gpus(&self) -> Result<Vec<Value>, String> {
        let answer = self.read("/v1/gpus")?;
        let gpus = answer["gpus"].as_array().cloned();
        gpus.ok_or_else(|| "it did not list the GPUs".to_owned())
    }

    /// Every hold that is there now, once each.
    fn holds(&self) -> Result<Vec<Value>, String> {
        let mut holds: Vec<Value> = Vec::new();
        for gpu in self.gpus()? {
            for hold in gpu["holds"].as_array().into_iter().flatten() {
                if !holds.iter().any(|it| it["id"] == hold["id"]) {
                    holds.push(hold.clone());
                }
            }
        }
        Ok(holds)
    }

    /// Whether sharing works, as the coordinator has it.
    fn sharing(&self) -> Result<(Proof, Option<String>), String> {
        let status = self.read("/v1/status")?;
        let sharing = &status["sharing"];
        let state = serde_json::from_value(sharing["state"].clone());
        let state = state.map_err(|_| "it did not say whether sharing works".to_owned())?;
        Ok((state, sharing["since"].as_str().map(str::to_owned)))
    }

    /// Releases a hold, and asks again if that is not clear.
    fn release(&self, id: &str, outcome: Option<&str>) -> Result<(), String> {
        let path = format!("/v1/holds/{id}/release");
        let mut why = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                self.clock.sleep(POLL);
            }
            let body = json!({ "outcome": outcome });
            match self
                .act
                .ask_coordinator(&self.socket, "POST", &path, Some(&body))
            {
                // One that is not known was released by the attempt before.
                Ok((200 | 404, _)) => return Ok(()),
                Ok((_, answer)) => why = words(&answer),
                Err(Silence::NotAsked(said) | Silence::Unclear(said)) => why = said,
            }
        }
        Err(why)
    }

    /// Ends every hold that a rehearsal left. Nobody else makes one of that kind.
    fn end_left_over(&mut self) -> Result<bool, String> {
        let mut has_ended = false;
        for hold in self.holds()? {
            if hold["kind"] != "rehearsal" {
                continue;
            }
            let id = hold["id"].as_str().unwrap_or_default().to_owned();
            self.release(&id, None)?;
            has_ended = true;
        }
        Ok(has_ended)
    }

    /// Asks for the hold. What comes back is its number.
    fn take(&mut self, gpu: &str) -> Result<String, Stop> {
        let wanted = json!({
            "gpus": [gpu],
            "disk_gb": 0,
            "ref": REFERENCE,
            "class": "on_demand",
            "rehearsal": true,
        });
        let answer = self
            .act
            .ask_coordinator(&self.socket, "POST", "/v1/holds", Some(&wanted));
        let (status, answer) = match answer {
            Ok(answer) => answer,
            Err(Silence::NotAsked(why)) => return stop(End::Unclear, why),
            Err(Silence::Unclear(why)) => {
                // It may have been granted.
                return match self.end_left_over() {
                    Ok(_) => stop(End::Unclear, format!("{why}. Its hold, if any, was ended")),
                    Err(also) => stop(
                        End::Unclear,
                        format!(
                            "{why}. Whether its hold is there cannot be told either: {also}. The GPU \
                             may stay blocked. {WAY_OUT}"
                        ),
                    ),
                };
            }
        };
        let code = answer["error"]["code"].as_str().unwrap_or_default();
        match (status, answer["id"].as_str()) {
            (201, Some(id)) => Ok(id.to_owned()),
            _ if matches!(code, "gpu_held" | "gpu_busy" | "unknown_gpu") => {
                let why = format!("the GPU was not free any more: {}", words(&answer));
                stop(End::Deferred, why)
            }
            _ if code == "block_unconfirmed" => {
                let why = format!(
                    "the coordinator could not block the GPU: {}",
                    words(&answer)
                );
                // It is another GPU's block that failed if this did not count against it.
                match self.sharing() {
                    Ok((Proof::Failed, _)) => stop(End::Failed, why),
                    _ => stop(End::Unclear, why),
                }
            }
            _ => {
                let why = format!("the coordinator refused the hold: {}", words(&answer));
                stop(End::Unclear, why)
            }
        }
    }

    /// Waits until every marketplace is as wanted, and notes when each was.
    fn wait(
        &mut self,
        watched: &[Watched<'_>],
        is_as_wanted: fn(&Offers, &Offers) -> bool,
        mut note: impl FnMut(usize, u64),
    ) -> Waited {
        let begun = self.clock.elapsed();
        let mut open: Vec<&Watched<'_>> = watched.iter().collect();
        loop {
            let mut last = None;
            open.retain(|it| {
                let now = it.recipe.offers(it.setting, self.act.as_look());
                match now {
                    Some(Ok(now)) if is_as_wanted(&it.before, &now) => {
                        note(it.at, seconds(self.clock.elapsed().saturating_sub(begun)));
                        return false;
                    }
                    Some(Err(why)) => last = Some(Waited::Unread(format!("{}: {why}", it.title))),
                    // That something did not come counts for more.
                    _ => last = Some(Waited::No(it.title.clone())),
                }
                true
            });
            match last {
                None => return Waited::Yes,
                Some(last) if self.clock.elapsed() + POLL >= begun + LATE => return last,
                Some(_) => self.clock.sleep(POLL),
            }
        }
    }
}

/// The GPU has gone: hostmux blocks one more, and no offer is so large that it could
/// have the GPU in it.
fn has_gone(before: &Offers, now: &Offers) -> bool {
    now.blocked > before.blocked && now.offered + now.rented + now.blocked <= now.gpus
}

/// It is back: hostmux blocks no more than before, and what is offered is as much as
/// then but for what a renter took meanwhile.
fn is_back(before: &Offers, now: &Offers) -> bool {
    now.blocked <= before.blocked && now.offered + now.rented >= before.offered + before.rented
}

/// The socket and the marketplaces of the coordinator's settings.
fn settings(look: &dyn Look) -> Result<(String, Vec<Named>), Stop> {
    let settings = match look.find(service::SETTINGS) {
        Ok(Found::File(file)) => file.bytes,
        Ok(_) => {
            let why = "no marketplace is connected. `hostmux setup` connects one";
            return stop(End::Deferred, why);
        }
        Err(error) => return stop(End::Unclear, format!("{}: {error}", service::SETTINGS)),
    };
    let entries = service::entries(&settings);
    let entries = entries.map_err(|why| (End::Unclear, format!("{}: {why}", service::SETTINGS)))?;
    let settings: Value = serde_json::from_slice(&settings).unwrap_or_default();
    let socket = settings["socket"].as_str().unwrap_or(service::SOCKET);
    Ok((socket.to_owned(), entries))
}

/// Rehearses. With `only_if_unproven`, not on a machine on which sharing was shown to
/// work: a setup that runs again blocks no GPU for it.
pub(super) fn rehearse(
    kit: &Kit,
    act: &dyn Act,
    clock: &dyn Clock,
    only_if_unproven: bool,
    tell: &mut dyn FnMut(&str),
) -> Rehearsal {
    let mut seen = Vec::new();
    let (state, says) = match run(kit, act, clock, only_if_unproven, tell, &mut seen) {
        Ok(says) => (End::Passed, says),
        Err(stopped) => stopped,
    };
    Rehearsal {
        state,
        says,
        marketplaces: seen,
    }
}

fn run(
    kit: &Kit,
    act: &dyn Act,
    clock: &dyn Clock,
    only_if_unproven: bool,
    tell: &mut dyn FnMut(&str),
    seen: &mut Vec<Seen>,
) -> Result<String, Stop> {
    let (socket, entries) = settings(act.as_look())?;
    // No setup, uninstall or other rehearsal runs beside it. A machine whose settings
    // somebody else wrote has no record, and no directory to lock.
    let _lock = match act.find(record::DIRECTORY) {
        Ok(Found::Nothing) => None,
        _ => match act.lock(record::DIRECTORY) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => return stop(End::Deferred, "a setup or an uninstall is running"),
            Err(error) => return stop(End::Unclear, error.0),
        },
    };
    let mut stage = Stage {
        act,
        clock,
        socket,
        tell,
    };
    let unclear = |why: String| (End::Unclear, format!("the coordinator: {why}"));
    let left_over = stage.end_left_over();
    if left_over.map_err(|why| {
        let why = format!("whether an earlier rehearsal left a hold, and its end: {why}");
        unclear(why)
    })? {
        (stage.tell)("An earlier rehearsal was cut off. The hold that it had left was ended");
    }
    let (proof, since) = stage.sharing().map_err(unclear)?;
    let noted = since.clone();
    if only_if_unproven && proof == Proof::Proven {
        return Ok(format!(
            "Sharing was shown to work already{}, so no GPU was taken. `hostmux verify --rehearse` \
             does it again",
            since.map(|at| format!(", at {at}")).unwrap_or_default()
        ));
    }

    let mut watched = Vec::new();
    for entry in entries.iter().filter(|entry| entry.is_watched) {
        let title = kit.entry(&entry.name);
        let title = title.map_or_else(|| entry.name.clone(), |entry| entry.title.clone());
        let recipe = kit.recipe(&entry.name);
        let before = recipe.and_then(|it| Some((it, it.offers(&entry.entry, act.as_look())?)));
        let Some((recipe, before)) = before else {
            let why = format!("this build of hostmux cannot ask {title} what it offers");
            return stop(End::Unclear, why);
        };
        let before = before.map_err(|why| (End::Unclear, format!("{title}: {why}")))?;
        seen.push(Seen {
            name: entry.name.clone(),
            title: title.clone(),
            listed: before.is_listed,
            gone_after_s: None,
            back_after_s: None,
        });
        match before.is_listed {
            true => watched.push(Watched {
                recipe,
                setting: &entry.entry,
                title,
                at: seen.len() - 1,
                before,
            }),
            false => (stage.tell)(&format!(
                "{title} does not list this machine, so there is nothing to block there"
            )),
        }
    }
    // A listing that is new shows its offers a little later. Where there is no offer,
    // none can be seen to go.
    let begun = clock.elapsed();
    for it in &mut watched {
        while it.before.offered == 0 {
            if clock.elapsed() + POLL >= begun + LATE {
                let why = format!(
                    "{} lists this machine and offers none of its GPUs now, so nothing can be seen \
                     to leave its offers. Run `sudo hostmux verify --rehearse` when it does",
                    it.title
                );
                return stop(End::Deferred, why);
            }
            clock.sleep(POLL);
            match it.recipe.offers(it.setting, act.as_look()) {
                Some(Ok(now)) => it.before = now,
                Some(Err(why)) => return stop(End::Unclear, format!("{}: {why}", it.title)),
                None => break,
            }
        }
    }
    if watched.is_empty() {
        let why = "no marketplace that hostmux blocks GPUs on lists this machine, so there is \
                   nothing to show yet";
        return stop(End::Deferred, why);
    }

    // One that nobody has may still be in use for some seconds: what an earlier hold or
    // renter left on it has to end.
    let begun = clock.elapsed();
    let (gpu, gpus) = loop {
        let gpus = stage.gpus().map_err(unclear)?;
        let nobodys = |gpu: &&Value| gpu["state"] == "free";
        let free = gpus.iter().filter(nobodys);
        if let Some(gpu) = free.clone().find(|gpu| gpu["available"] == true) {
            break (gpu.clone(), gpus);
        }
        if free.count() == 0 || clock.elapsed() + POLL >= begun + LATE {
            let why = "no GPU is free now. Holds are granted all the same, and each confirms its \
                       own blocks. Run `sudo hostmux verify --rehearse` when one is free";
            return stop(End::Deferred, why);
        }
        clock.sleep(POLL);
    };
    let is_held = |gpu: &Value| gpu["state"] != "free";
    let held = gpus.iter().filter(|gpu| is_held(gpu)).count();
    let id = gpu["id"].as_str().unwrap_or_default();
    (stage.tell)(&format!(
        "Taking GPU {} ({}) for the rehearsal. Nobody can rent it until it is given back. If this \
         is cut off before then, the GPU stays blocked. {WAY_OUT}",
        gpu["index"],
        gpu["name"]
            .as_str()
            .unwrap_or("of a model that is not known")
    ));
    let begun = clock.elapsed();
    let hold = stage.take(id)?;
    let took = seconds(clock.elapsed().saturating_sub(begun));
    (stage.tell)(&format!("The coordinator holds the GPU, after {took} s"));

    let gone = stage.wait(&watched, has_gone, |at, after| {
        seen[at].gone_after_s = Some(took + after);
    });
    for it in &watched {
        if let Some(after) = seen[it.at].gone_after_s {
            (stage.tell)(&format!(
                "The GPU has left {}'s offers, after {after} s",
                it.title
            ));
        }
    }
    let (outcome, trouble) = match gone {
        Waited::Yes => (Some("passed"), None),
        Waited::No(title) => {
            let why = format!("the GPU was held, and {title} still offered it");
            (Some("failed"), Some((End::Failed, why)))
        }
        Waited::Unread(why) => {
            let why = format!("whether the GPU left the offers cannot be told: {why}");
            (None, Some((End::Unclear, why)))
        }
    };
    let begun = clock.elapsed();
    if let Err(why) = stage.release(&hold, outcome) {
        let first = trouble.map(|it| format!("{}. ", it.1)).unwrap_or_default();
        return stop(
            End::Unclear,
            format!(
                "{first}THE GPU IS STILL HELD, because the hold could not be released: {why}. Nobody \
                 can rent it until it is. {WAY_OUT}. If the coordinator does not run, start it \
                 first, with `systemctl start hostmux`"
            ),
        );
    }
    let took = seconds(clock.elapsed().saturating_sub(begun));
    if let Some(stopped) = trouble {
        (stage.tell)("The GPU was given back");
        return Err(stopped);
    }

    let back = stage.wait(&watched, is_back, |at, after| {
        seen[at].back_after_s = Some(took + after);
    });
    for it in &watched {
        if let Some(after) = seen[it.at].back_after_s {
            (stage.tell)(&format!(
                "The GPU is back in {}'s offers, after {after} s",
                it.title
            ));
        }
    }
    match back {
        Waited::Yes => {}
        Waited::Unread(why) => {
            let why =
                format!("the GPU was given back. Whether it is offered again is not known: {why}");
            return stop(End::Unclear, why);
        }
        Waited::No(title) => {
            // Someone who came meanwhile needs blocks too.
            let now = stage.gpus().map_err(unclear)?;
            if now.iter().filter(|gpu| is_held(gpu)).count() > held {
                let why = "a renter took a GPU meanwhile, so whether this one came back cannot be \
                           told. Run it again later";
                return stop(End::Unclear, why);
            }
            let why = format!("the GPU was given back, and {title} does not offer it again");
            return match stage.fail(id) {
                Ok(()) => stop(End::Failed, why),
                Err(also) => stop(
                    End::Unclear,
                    format!(
                        "{why}. The coordinator could not be told, and still grants holds: {also}"
                    ),
                ),
            };
        }
    }
    // The coordinator looked by itself too, and has the last word.
    match stage.sharing().map_err(unclear)? {
        // An earlier failure stands until the coordinator notes something newer.
        (Proof::Failed, since) if since == noted => stop(
            End::Unclear,
            "the GPU left the offers and came back, and the coordinator could not confirm it by \
             itself. Holds stay refused. Run it again later",
        ),
        (Proof::Proven, _) => Ok(
            "Sharing works: the GPU left the offers while it was held, and came back".to_owned(),
        ),
        (Proof::Failed, _) => stop(
            End::Failed,
            "the coordinator saw a block that did not work. `journalctl -u hostmux` says which",
        ),
        (Proof::NotYetProven, _) => stop(
            End::Unclear,
            "the coordinator could not confirm it by itself. Run it again later",
        ),
    }
}

impl Stage<'_> {
    /// Has the coordinator know that a GPU did not come back. It takes the word of a
    /// rehearsal alone, so it is one more, on the same GPU.
    fn fail(&mut self, gpu: &str) -> Result<(), String> {
        if self.sharing()?.0 == Proof::Failed {
            return Ok(());
        }
        match self.take(gpu) {
            Ok(hold) => self.release(&hold, Some("failed"))?,
            // A block that cannot be made is a failure too, and it is noted.
            Err((End::Failed, _)) => {}
            Err((_, why)) => return Err(why),
        }
        match self.sharing()?.0 {
            Proof::Failed => Ok(()),
            _ => Err("it did not take it down".to_owned()),
        }
    }
}
