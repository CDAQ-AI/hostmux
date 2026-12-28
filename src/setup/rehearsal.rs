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
use crate::local::client::{CHANGE_LIMIT, Silence};
use crate::recipe::{Kit, Offers, Recipe};
use crate::service::{self, Named};
use crate::text::printable;

/// The hold's reference, always the same. Asked for twice, it is one hold.
const REFERENCE: &str = "hostmux-rehearsal";
/// How long a GPU may take to leave a marketplace's offers after the coordinator
/// has it blocked, or to return.
const LATE: Duration = Duration::from_secs(90);
/// How long the offers have to say the same before it counts. It is longer than a
/// marketplace's lists may show what was before a change, so that one list that is older
/// than the other decides nothing.
const SURE: Duration = Duration::from_secs(15);
/// Between two looks.
const POLL: Duration = Duration::from_secs(2);
/// How often a release that fails is asked for.
const TRIES: u32 = 3;
/// How a host ends a hold that a rehearsal left.
pub(super) const WAY_OUT: &str = "Run `sudo hostmux verify --rehearse`: it ends that hold first";
/// What nobody can rent while a rehearsal has its GPU. It has no full stop.
pub(super) const MEANWHILE: &str = "Nobody can rent that GPU meanwhile. A marketplace that can \
                                    only be blocked on every free GPU at once, as Vast, rents out \
                                    none of the machine's free GPUs meanwhile";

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
    /// It did not come on the marketplace that is there in the list of the watched ones,
    /// and this is what it offered last.
    No(usize, Offers),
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
    printable(said.unwrap_or("it did not say why"))
}

/// Said when the hold could not be released.
fn still_held(why: &str) -> String {
    format!(
        "THE GPU IS STILL HELD, because the hold could not be released: {why}. {MEANWHILE}. \
         {WAY_OUT}. If the coordinator does not run, start it first, with `systemctl start \
         hostmux`"
    )
}

/// Who has each GPU, but for this hold: what the marketplaces offer changes with it.
/// Someone who came in the place of another one is not the same, and neither is a renter
/// who became one of another kind.
fn holders(gpus: &[Value], but: Option<&str>) -> Vec<Value> {
    let gpus = gpus.iter().map(|gpu| {
        let holds = gpu["holds"].as_array().into_iter().flatten();
        let holds: Vec<&Value> = holds.map(|hold| &hold["id"]).collect();
        match but {
            Some(but) if holds == [but] => json!([gpu["id"], [], null, null, null]),
            _ => json!([gpu["id"], holds, gpu["holder"], gpu["class"], gpu["since"]]),
        }
    });
    gpus.collect()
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
    fn release(&mut self, id: &str, outcome: Option<&str>) -> Result<(), String> {
        let path = format!("/v1/holds/{id}/release");
        let mut why = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                // One try can take as long as the coordinator may take for a change.
                (self.tell)(&format!(
                    "The hold is not released yet: {why}. Asking again, as try {} of {TRIES}. The \
                     answer can take {} minutes",
                    attempt + 1,
                    CHANGE_LIMIT.as_secs() / 60
                ));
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
                (self.tell)(&format!(
                    "Whether the GPU was taken is not clear: {why}. Ending the hold, if it is there"
                ));
                return match self.end_left_over() {
                    Ok(_) => stop(End::Unclear, format!("{why}. Its hold, if any, was ended")),
                    Err(also) => stop(
                        End::Unclear,
                        format!(
                            "{why}. Whether its hold is there cannot be told either: {also}. The GPU \
                             may stay blocked. {MEANWHILE}. {WAY_OUT}"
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

    /// Looks at each marketplace until its offers show for a while whether the block does
    /// something there, and notes since when. `None`: they do not show it.
    fn see_leave(
        &mut self,
        watched: &[Watched<'_>],
        mut note: impl FnMut(usize, u64),
    ) -> Vec<Result<Option<Block>, String>> {
        let begun = self.clock.elapsed();
        // What each shows, and since when.
        let mut shown = vec![(Ok(None), begun); watched.len()];
        loop {
            let now = self.clock.elapsed();
            let is_sure = |since: Duration| now >= since + SURE;
            let is_done = |it: &(Result<Option<Block>, String>, Duration)| {
                it.0 == Ok(Some(Block::Works)) && is_sure(it.1)
            };
            // One that is offered may still leave. After that time, what began to show
            // late gets as long as anything else.
            let is_late = now + POLL >= begun + LATE;
            let is_over = now + POLL >= begun + LATE + SURE + SURE;
            let is_settled = |it: &(Result<Option<Block>, String>, Duration)| {
                is_done(it) || is_late && (is_sure(it.1) || is_over)
            };
            if shown.iter().all(is_settled) {
                for (it, (what, since)) in watched.iter().zip(&mut shown) {
                    match what {
                        Ok(Some(_)) if !is_sure(*since) => *what = Ok(None),
                        Ok(Some(Block::Works)) => note(it.at, seconds(*since - begun)),
                        _ => {}
                    }
                }
                return shown.into_iter().map(|it| it.0).collect();
            }
            self.clock.sleep(POLL);
            for (it, known) in watched.iter().zip(&mut shown) {
                let looked = self.clock.elapsed();
                let now = match it.recipe.offers(it.setting, self.act.as_look()) {
                    Some(Ok(now)) => Ok(block(&it.before, &now)),
                    Some(Err(why)) => Err(why),
                    None => Err("it does not say what it offers any more".to_owned()),
                };
                if known.0 != now {
                    *known = (now, looked);
                }
            }
        }
    }

    /// Waits until the GPU is back on every marketplace, and notes when it was.
    fn see_return(&mut self, watched: &[Watched<'_>], mut note: impl FnMut(usize, u64)) -> Waited {
        let begun = self.clock.elapsed();
        let mut open: Vec<(usize, &Watched<'_>)> = watched.iter().enumerate().collect();
        loop {
            let mut last = None;
            open.retain(|(index, it)| {
                let now = it.recipe.offers(it.setting, self.act.as_look());
                match now {
                    Some(Ok(now)) if is_back(&it.before, &now) => {
                        note(it.at, seconds(self.clock.elapsed().saturating_sub(begun)));
                        return false;
                    }
                    Some(Err(why)) => last = Some(Waited::Unread(format!("{}: {why}", it.title))),
                    // That something did not come counts for more.
                    Some(Ok(now)) => last = Some(Waited::No(*index, now)),
                    None => last = Some(Waited::Unread(it.title.clone())),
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

/// What the offers show of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    /// What is blocked cannot be rented.
    Works,
    /// It can.
    DoesNothing,
}

/// Whether the largest offer has a free GPU in it, which can then be seen to leave. One
/// that is no larger than what the renters have who would make way can be theirs alone,
/// and stays as it is whether a block works or not.
const fn can_leave(now: &Offers) -> bool {
    now.offered > now.displaceable
}

/// Whether more GPUs are offered, rented for good and blocked than the machine has. Then
/// one that is blocked is offered or rented, or one list is older than another.
const fn is_too_much(now: &Offers) -> bool {
    now.offered + now.rented + now.blocked > now.gpus
}

/// Whether more can be told apart from this look than from none: what it says of the
/// host's own instances, too, fits beside the rest. An offer that is older than them is
/// larger than what a renter could get, and would become smaller by itself.
const fn is_sound(before: &Offers) -> bool {
    let sum = before.offered + before.rented + before.blocked;
    sum.saturating_add(before.own) <= before.gpus
}

/// What the offers show of the block that was made after `before`.
///
/// The largest offer depends on one number alone: how many GPUs an on-demand renter could
/// get. How it is cut is the marketplace's to say. If the block does nothing, that number
/// is less than before only if somebody has more GPUs whom that renter cannot displace.
/// So an offer that is smaller, without anybody who has more, is the block's work. An
/// offer that has not become smaller shows nothing by itself: it can be the GPUs of
/// renters who would make way. All else is left open, because a pass that is wrong lets
/// two renters have one GPU.
const fn block(before: &Offers, now: &Offers) -> Option<Block> {
    if is_too_much(now) {
        return Some(Block::DoesNothing);
    }
    let is_blocked = now.is_listed && now.blocked > before.blocked;
    let is_smaller = now.offered < before.offered && is_sound(before);
    let has_nobody_more = now.rented <= before.rented && now.own <= before.own;
    if is_blocked && is_smaller && has_nobody_more {
        return Some(Block::Works);
    }
    None
}

/// Whether what a marketplace offers has another reason to be less than before.
const fn has_changed(before: &Offers, now: &Offers) -> bool {
    !now.is_listed
        || !is_sound(before)
        || now.rented != before.rented
        || now.displaceable != before.displaceable
        || now.own != before.own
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

    // Who has a GPU is read before what is offered. Whoever comes or goes after that is
    // seen, and is not taken for a block that does not work.
    let mut gpus = stage.gpus().map_err(unclear)?;
    let is_free = |gpu: &Value| gpu["state"] == "free";
    let none_free = || {
        let why = "no GPU is free now. Holds are granted all the same, and each confirms its own \
                   blocks. Run `sudo hostmux verify --rehearse` when one is free";
        stop(End::Deferred, why)
    };
    if !gpus.iter().any(is_free) {
        return none_free();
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
    while let Some(it) = watched.iter().find(|it| !can_leave(&it.before)) {
        if clock.elapsed() + POLL >= begun + LATE {
            let why = format!(
                "{0} lists this machine, and what it offers now does not show a free GPU: it offers \
                 {1}, and {2} of the machine's GPUs have interruptible renters, who would make way. So \
                 nothing could be seen to leave its offers. Run `sudo hostmux verify --rehearse` when \
                 that is different",
                it.title, it.before.offered, it.before.displaceable
            );
            return stop(End::Deferred, why);
        }
        clock.sleep(POLL);
        gpus = stage.gpus().map_err(unclear)?;
        if !gpus.iter().any(is_free) {
            return none_free();
        }
        for it in &mut watched {
            match it.recipe.offers(it.setting, act.as_look()) {
                Some(Ok(now)) => it.before = now,
                Some(Err(why)) => return stop(End::Unclear, format!("{}: {why}", it.title)),
                None => {
                    let why = format!("{} does not say what it offers any more", it.title);
                    return stop(End::Unclear, why);
                }
            }
        }
    }
    let had = holders(&gpus, None);
    if watched.is_empty() {
        let why = "no marketplace that hostmux blocks GPUs on lists this machine, so there is \
                   nothing to show yet";
        return stop(End::Deferred, why);
    }

    // One that nobody has may still be in use for some seconds: what an earlier hold or
    // renter left on it has to end.
    let begun = clock.elapsed();
    let gpu = loop {
        let gpus = stage.gpus().map_err(unclear)?;
        let mut free = gpus.iter().filter(|gpu| is_free(gpu));
        if let Some(gpu) = free.clone().find(|gpu| gpu["available"] == true) {
            break gpu.clone();
        }
        if free.next().is_none() || clock.elapsed() + POLL >= begun + LATE {
            return none_free();
        }
        clock.sleep(POLL);
    };
    let id = gpu["id"].as_str().unwrap_or_default();
    (stage.tell)(&format!(
        "Taking GPU {} ({}) for the rehearsal. {MEANWHILE}. If this is cut off before the GPU is \
         given back, all of that stays so. {WAY_OUT}",
        gpu["index"],
        printable(
            gpu["name"]
                .as_str()
                .unwrap_or("of a model that is not known")
        )
    ));
    let begun = clock.elapsed();
    let hold = stage.take(id)?;
    let took = seconds(clock.elapsed().saturating_sub(begun));
    (stage.tell)(&format!("The coordinator holds the GPU, after {took} s"));

    let gone = stage.see_leave(&watched, |at, after| {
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
    // Somebody who came or went since the first look changes what is offered.
    let who_changed = |stage: &Stage<'_>, but| match stage.gpus() {
        Ok(gpus) if holders(&gpus, but) == had => None,
        Ok(_) => Some("a renter came, went or changed meanwhile".to_owned()),
        Err(why) => Some(format!("who has a GPU now cannot be told: {why}")),
    };
    // One block that does nothing counts for more than one of which nothing is known.
    let titled = |what: fn(&Result<Option<Block>, String>) -> bool| {
        let mut all = watched.iter().zip(&gone);
        all.find(|(_, shown)| what(shown))
    };
    let offered = titled(|shown| *shown == Ok(Some(Block::DoesNothing)));
    let unread = titled(Result::is_err);
    let open = titled(|shown| *shown == Ok(None));
    let (outcome, trouble) = match (offered, unread, open) {
        (Some((it, _)), _, _) => {
            let why = format!("the GPU was held, and {} still offered it", it.title);
            (Some("failed"), Some((End::Failed, why)))
        }
        (_, Some((it, shown)), _) => {
            let said = shown.as_ref().err().cloned().unwrap_or_default();
            let why = format!(
                "whether the GPU left the offers cannot be told: {}: {said}",
                it.title
            );
            (None, Some((End::Unclear, why)))
        }
        (_, _, Some((it, _))) => {
            let changed = who_changed(&stage, Some(&hold));
            let why = format!(
                "{}, so whether the GPU left {}'s offers cannot be told. Run it again later",
                changed.unwrap_or_else(|| "what is offered fits a block that works and one that \
                                           does not"
                    .to_owned()),
                it.title
            );
            (None, Some((End::Unclear, why)))
        }
        (None, None, None) => (Some("passed"), None),
    };
    let begun = clock.elapsed();
    if let Err(why) = stage.release(&hold, outcome) {
        let first = trouble.map(|it| format!("{}. ", it.1)).unwrap_or_default();
        return stop(End::Unclear, format!("{first}{}", still_held(&why)));
    }
    let took = seconds(clock.elapsed().saturating_sub(begun));
    if let Some(stopped) = trouble {
        (stage.tell)("The GPU was given back");
        let (End::Failed, why) = stopped else {
            // The coordinator can have seen by itself what the offers did not show.
            return match stage.sharing() {
                Ok((Proof::Failed, since)) if since != noted => stop(
                    End::Failed,
                    "the coordinator saw a block that did not work. `journalctl -u hostmux` says \
                     which",
                ),
                _ => Err(stopped),
            };
        };
        // If someone else ended the hold first, the coordinator learned nothing of this.
        return match stage.sharing() {
            Ok((Proof::Failed, _)) => stop(End::Failed, why),
            Ok(_) => stop(
                End::Unclear,
                format!(
                    "{why}. The coordinator did not take that down, and goes on granting holds"
                ),
            ),
            Err(also) => stop(
                End::Unclear,
                format!("{why}. Whether the coordinator took that down cannot be told: {also}"),
            ),
        };
    }

    let back = stage.see_return(&watched, |at, after| {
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
        Waited::No(index, now) => {
            let it = &watched[index];
            let title = &it.title;
            let changed = has_changed(&it.before, &now)
                .then(|| "a renter came, went or changed meanwhile".to_owned());
            if let Some(changed) = changed.or_else(|| who_changed(&stage, None)) {
                let why = format!(
                    "{changed}, so whether the GPU came back to {title}'s offers cannot be told. Run \
                     it again later"
                );
                return stop(End::Unclear, why);
            }
            let why = format!("the GPU was given back, and {title} does not offer it again");
            return match stage.fail(id) {
                Ok(()) => stop(End::Failed, why),
                Err(also) => stop(End::Unclear, format!("{why}. {also}")),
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
    /// rehearsal alone, so it is one more, on the same GPU. The error is a sentence of its
    /// own.
    fn fail(&mut self, gpu: &str) -> Result<(), String> {
        let untold =
            |why| format!("The coordinator could not be told, and may go on granting holds: {why}");
        if self.sharing().map_err(untold)?.0 == Proof::Failed {
            return Ok(());
        }
        (self.tell)("The GPU did not come back. Taking it once more, to have that written down");
        match self.take(gpu) {
            Ok(hold) => self
                .release(&hold, Some("failed"))
                .map_err(|why| still_held(&why))?,
            // A block that cannot be made is a failure too, and it is noted.
            Err((End::Failed, _)) => {}
            Err((_, why)) => return Err(untold(why)),
        }
        match self.sharing().map_err(untold)?.0 {
            Proof::Failed => Ok(()),
            _ => Err(untold("it did not take it down".to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_coordinator_says_is_made_fit_to_be_shown() {
        let answer = json!({ "error": { "message": "held\u{1b}[2J\u{202e}by\u{61c}it" } });
        assert_eq!(words(&answer), "held [2J by it");
    }

    #[test]
    fn one_who_comes_in_the_place_of_another_is_a_change() {
        let gpu = |id: &str, holder: Value, since: &str, holds: &[&str]| {
            let holds: Vec<Value> = holds.iter().map(|id| json!({ "id": id })).collect();
            json!({ "id": id, "holder": holder, "since": since, "holds": holds })
        };
        let free = json!({ "id": "A", "holder": null, "since": null, "holds": [] });
        let beside = |hold| gpu("B", json!("one"), "2030-01-01T00:00:00Z", &[hold]);
        let renter = |since| gpu("B", json!("one"), since, &[]);
        let before = holders(&[free.clone(), beside("h1")], None);
        // Its own hold is no change while it is there.
        let own = gpu("A", json!("hostmux"), "2030-01-01T00:01:00Z", &["own"]);
        let now = [own, beside("h1")];
        assert_eq!(holders(&now, Some("own")), before);
        assert_ne!(holders(&now, None), before);
        assert_ne!(holders(&[free.clone(), beside("h2")], None), before);
        let before = holders(&[free.clone(), renter("2030-01-01T00:00:00Z")], None);
        let now = [free, renter("2030-01-01T00:02:00Z")];
        assert_ne!(holders(&now, None), before);
    }
}
