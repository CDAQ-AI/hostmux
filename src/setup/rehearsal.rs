//! The rehearsal: one free GPU is taken through the local interface, each watched
//! marketplace is seen to offer nothing of the machine while its block is there, the GPU
//! is given back, and what was offered is seen to return.
//!
//! It tells only in a quiet moment. From before the first look to the last nobody may
//! come, go or change, or what is offered can have another reason than the block. Then
//! it is not begun, or cannot be told, and nothing is written.
//!
//! It runs because the host asked for it, never by itself. Its hold is the
//! coordinator's to keep, so one that is cut off stays. That is said before the hold
//! is asked for, and the next rehearsal ends what an earlier one left before it
//! begins.

use std::cmp::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::Standing;
use super::repair::does_not_run;
use crate::clock::{Clock, Timestamp};
use crate::coordinator::book::{Proof, Sharing};
use crate::engine::host::{Act, Found, Look};
use crate::engine::record;
use crate::local::client::{CHANGE_LIMIT, Silence};
use crate::recipe::machine::NAME;
use crate::recipe::{Kit, Offers, Recipe};
use crate::service::{self, Named};
use crate::text::printable;

/// The hold's reference, always the same. Asked for twice, it is one hold.
const REFERENCE: &str = "hostmux-rehearsal";
/// How long a GPU may take to leave a marketplace's offers after the coordinator
/// has it blocked, or to return.
const LATE: Duration = Duration::from_secs(90);
/// How long the offers have to say the same before it counts, from the end of the look
/// that showed it first to the start of the last one. It is longer than a marketplace's
/// lists may show what was before a change, so whoever came before that is seen.
const SURE: Duration = Duration::from_secs(15);
/// Between two looks.
const POLL: Duration = Duration::from_secs(2);
/// How often a release that fails is asked for.
const TRIES: u32 = 3;
/// Said when the moment was not quiet.
const CHANGED: &str = "somebody came, went or changed meanwhile";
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
    /// Every marketplace that lists the machine offered nothing of it while the GPU was
    /// held, and offered it again after that.
    Passed,
    /// None was made, and nothing was asked for.
    Deferred,
    /// A block did not work, or did not go. The coordinator refuses holds now.
    Failed,
    /// It cannot be told, and the state is what it was.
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
    name: String,
    setting: &'a Value,
    title: String,
    /// Where it is in what was seen.
    at: usize,
    /// What it offered before the GPU was taken.
    before: Offers,
    /// Nobody was seen to come, go or change there since then.
    is_quiet: bool,
    /// It counted as many GPUs as then at every look. If not, a sum of them tells nothing.
    is_whole: bool,
}

/// What a marketplace shows while the GPU is held.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    /// Nobody has every free GPU blocked there, as far as it says.
    Unblocked,
    /// All of them are blocked, and it offers nothing.
    Gone,
    /// All of them are blocked, and it offers some.
    Offered,
    /// A renter who does not make way is on a GPU that is blocked.
    Rented,
    /// Somebody came, went or changed.
    Changed,
    Unread(String),
}

impl Shown {
    fn of(now: &Offers, is_quiet: bool) -> Self {
        match (now.blocked + now.rented).cmp(&now.gpus) {
            Ordering::Greater => Self::Rented,
            _ if !is_quiet => Self::Changed,
            Ordering::Less => Self::Unblocked,
            Ordering::Equal if now.offered.is_empty() => Self::Gone,
            Ordering::Equal => Self::Offered,
        }
    }
}

impl Watched<'_> {
    fn read(&mut self, look: &dyn Look) -> Result<Offers, String> {
        let gone = || Err("it does not say what it offers any more".to_owned());
        let now = self
            .recipe
            .offers(self.setting, look)
            .unwrap_or_else(gone)?;
        let before = &self.before;
        self.is_whole &= now.gpus == before.gpus;
        self.is_quiet &= now.who == before.who && now.is_listed == before.is_listed;
        self.is_quiet &= self.is_whole;
        Ok(now)
    }

    fn look(&mut self, look: &dyn Look) -> Shown {
        match self.read(look) {
            Ok(_) if !self.is_whole => Shown::Changed,
            Ok(now) => Shown::of(&now, self.is_quiet),
            Err(why) => Shown::Unread(why),
        }
    }

    /// Why nothing could be told here now, and whether that passes by itself in a moment.
    fn obstacle(&self, gpus: &[Value]) -> Option<(String, bool)> {
        let (title, before) = (&self.title, &self.before);
        let is_other = |who: &Value| who.as_str().is_some_and(|who| who != self.name);
        let has_other = |gpu: &Value| {
            let mut holds = gpu["holds"].as_array().into_iter().flatten();
            is_other(&gpu["holder"]) || holds.any(|hold| is_other(&hold["marketplace"]))
        };
        let mut holds = gpus
            .iter()
            .flat_map(|gpu| gpu["holds"].as_array().into_iter().flatten());
        let kept = holds.find(|it| it["kind"] == "standing" && is_other(&it["marketplace"]));
        Some(if let Some(kept) = kept {
            let name = kept["marketplace"].as_str().unwrap_or_default();
            let why = format!(
                "GPUs of this machine are kept for {name}, so {title} has its free ones blocked \
                 already. `hostmux reserve {name} 0` ends that"
            );
            (why, false)
        } else if gpus.iter().any(has_other) {
            let why = "has a GPU or asks for one, so the free ones are blocked already";
            (format!("another marketplace than {title} {why}"), false)
        } else if before.gpus != gpus.len() {
            let why = format!(
                "{title} counts {} GPUs on this machine, and the driver here {}",
                before.gpus,
                gpus.len()
            );
            (why, false)
        } else if before.blocked > 0 {
            let why = format!("blocks that hostmux made on {title} are not gone yet");
            (why, true)
        } else if before.displaceable > 0 {
            let why = format!(
                "interruptible renters have {} of the GPUs on {title}, which goes on offering those",
                before.displaceable
            );
            (why, false)
        } else if before.own > 0 {
            let why = "is on this machine, and nothing can be blocked beside it";
            (format!("an instance of your own on {title} {why}"), false)
        } else if before.offered.is_empty() {
            let why = format!("{title} lists this machine and offers nothing of it now");
            (why, true)
        } else if !before.offered.contains(&1) {
            let why = format!(
                "{title} offers no single GPU, and would not show one that a block leaves open"
            );
            (why, false)
        } else if let Some(short) = &before.short_of {
            let why = format!(
                "a block could take from {title}'s offers what a search asks for, and they would \
                 go for that reason: {short}"
            );
            (why, false)
        } else {
            return None;
        })
    }
}

struct Stage<'a> {
    kit: &'a Kit,
    act: &'a dyn Act,
    clock: &'a dyn Clock,
    socket: String,
    tell: &'a mut dyn FnMut(&str),
    /// When the state was written that was there before.
    noted: Option<Timestamp>,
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

/// Said when the coordinator does not say what a rehearsal has to know. One that systemd is
/// starting again is not the host's to start.
fn ask_again(kit: &Kit, look: &dyn Look) -> String {
    let again = "run `sudo hostmux verify --rehearse`";
    match look.service(NAME) {
        Ok(service) if !service.is_active => {
            let how = does_not_run(kit, look, service.is_changing);
            format!("{how}. Then {again}")
        }
        Ok(_) => format!(
            "The coordinator runs. Run `sudo hostmux verify --rehearse` again in a moment. If it \
             stays so, `journalctl -u {NAME}` says why"
        ),
        Err(error) => format!(
            "Whether the coordinator runs cannot be told: {error}. `systemctl status {NAME}` says \
             how it is, and `systemctl start {NAME}` starts it if it is stopped. Then {again}"
        ),
    }
}

/// Said when the hold could not be released. The way out needs a coordinator that runs.
fn still_held(kit: &Kit, look: &dyn Look, why: &str) -> String {
    let down = match look.service(NAME) {
        Ok(service) if !service.is_active => {
            format!(
                ". Before that: {}",
                does_not_run(kit, look, service.is_changing)
            )
        }
        Ok(_) => String::new(),
        Err(error) => format!(
            ". Whether the coordinator runs cannot be told: {error}. It may be down, and then no GPU \
             is protected from a double booking, and the rehearsal cannot end the hold. `systemctl \
             status {NAME}` says how it is, and `systemctl start {NAME}` starts it if it is stopped"
        ),
    };
    format!(
        "THE GPU IS STILL HELD, because the hold could not be released: {why}. {MEANWHILE}. \
         {WAY_OUT}{down}"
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
    fn sharing(&self) -> Result<Sharing, String> {
        let status = self.read("/v1/status")?;
        let sharing = serde_json::from_value(status["sharing"].clone());
        sharing.map_err(|_| "it did not say whether sharing works".to_owned())
    }

    /// Whether the coordinator wrote down a failure since this began.
    fn has_failed(&self) -> bool {
        let sharing = self.sharing();
        sharing.is_ok_and(|now| now.state == Proof::Failed && now.since != self.noted)
    }

    /// How it ends if the offers did not tell. The coordinator can have seen by itself what
    /// they did not show.
    fn untold(&self, why: String) -> Stop {
        if self.has_failed() {
            let saw = "the coordinator saw a block that did not work or did not come off";
            let which = "`journalctl -u hostmux` says which";
            return (End::Failed, format!("{saw}. {which}. Besides, {why}"));
        }
        (End::Unclear, why)
    }

    /// Releases a hold, or says what the last one showed, and asks again if that is not
    /// clear.
    fn release(&mut self, id: &str, outcome: Option<&str>) -> Result<(), String> {
        let path = format!("/v1/holds/{id}/release");
        let mut why = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                // One try can take as long as the coordinator may take for a change.
                (self.tell)(&format!(
                    "The coordinator did not confirm it yet: {why}. Asking again, as try {} of \
                     {TRIES}. The answer can take {} minutes",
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
            if self.noted.is_none() {
                // Its end can show the coordinator that a block did not work.
                self.noted = self.sharing()?.since;
            }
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
            Err(Silence::NotAsked(why)) => {
                let again = ask_again(self.kit, self.act.as_look());
                return stop(End::Unclear, format!("{why}. {again}"));
            }
            Err(Silence::Unclear(why)) => {
                // It may have been granted.
                (self.tell)(&format!(
                    "Whether the GPU was taken is not clear: {why}. Ending the hold, if it is there"
                ));
                return match self.end_left_over() {
                    Ok(_) => Err(self.untold(format!("{why}. Its hold, if any, was ended"))),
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
                // Somebody may have taken it at that moment, and be shown a little later. So
                // it says nothing of what a block does, here and in the coordinator.
                let why = format!(
                    "the coordinator could not block the GPU: {}. A renter may have come at that \
                     moment. Run it again later. If it stays so, no marketplace's agent gets a \
                     GPU, because each hold needs its blocks, and `journalctl -u hostmux` says \
                     what is wrong",
                    words(&answer)
                );
                stop(End::Unclear, why)
            }
            _ => {
                let why = format!("the coordinator refused the hold: {}", words(&answer));
                stop(End::Unclear, why)
            }
        }
    }

    /// Looks at each marketplace until it shows the same for long enough, and notes since
    /// when it offers nothing. `None`: it did not.
    fn see_leave(
        &mut self,
        watched: &mut [Watched<'_>],
        mut note: impl FnMut(usize, u64),
    ) -> Vec<Option<Shown>> {
        let begun = self.clock.elapsed();
        // What each shows, and when the look ended that showed it first.
        let mut shown = vec![(Shown::Unblocked, begun); watched.len()];
        // When the last look began. What it showed is no older than that.
        let mut last = begun;
        loop {
            // What is offered may still leave until then.
            let is_late = last >= begun + LATE;
            let is_sure = |since: Duration| last >= since + SURE;
            let is_settled = |(what, since): &(Shown, Duration)| {
                is_sure(*since) && (is_late || matches!(what, Shown::Gone | Shown::Changed))
            };
            if shown.iter().all(is_settled) || last >= begun + LATE + SURE + SURE {
                for (it, (what, since)) in watched.iter().zip(&shown) {
                    if *what == Shown::Gone && is_sure(*since) {
                        note(it.at, seconds(*since - begun));
                    }
                }
                let shown = shown.into_iter();
                return shown
                    .map(|(what, since)| is_sure(since).then_some(what))
                    .collect();
            }
            self.clock.sleep(POLL);
            last = self.clock.elapsed();
            for (it, known) in watched.iter_mut().zip(&mut shown) {
                let now = it.look(self.act.as_look());
                if known.0 != now {
                    *known = (now, self.clock.elapsed());
                }
            }
        }
    }

    /// Waits until each marketplace shows just what it did before, and notes when. The
    /// error says why that cannot be told.
    fn see_return(
        &mut self,
        watched: &mut [Watched<'_>],
        mut note: impl FnMut(usize, u64),
    ) -> Result<(), String> {
        let begun = self.clock.elapsed();
        for it in watched {
            loop {
                let now = it.read(self.act.as_look());
                if now.as_ref() == Ok(&it.before) {
                    note(it.at, seconds(self.clock.elapsed() - begun));
                    break;
                }
                let title = &it.title;
                if !it.is_quiet {
                    return Err(format!(
                        "{CHANGED}, so nothing of what {title} offers tells"
                    ));
                }
                if self.clock.elapsed() + POLL >= begun + LATE {
                    return Err(match now {
                        Ok(_) => format!(
                            "the GPU was given back, and {title} does not offer it again as before"
                        ),
                        Err(why) => format!(
                            "the GPU was given back. Whether it is offered again is not known: \
                             {title}: {why}"
                        ),
                    });
                }
                self.clock.sleep(POLL);
            }
        }
        Ok(())
    }

    /// Whether somebody came or went since `had` was read, but for this hold.
    fn is_disturbed(&self, had: &[Value], but: Option<&str>) -> Option<String> {
        match self.gpus() {
            Ok(gpus) if holders(&gpus, but) == had => None,
            Ok(_) => Some(CHANGED.to_owned()),
            Err(why) => Some(format!("who has a GPU now cannot be told: {why}")),
        }
    }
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

/// Rehearses. With `only_if_none_passed`, not on a machine on which one has passed: a setup
/// that runs again blocks no GPU for it. A hold that ended well is no rehearsal, because
/// nobody looked at what was offered meanwhile.
pub(super) fn rehearse(
    kit: &Kit,
    act: &dyn Act,
    clock: &dyn Clock,
    only_if_none_passed: bool,
    tell: &mut dyn FnMut(&str),
) -> Rehearsal {
    let mut seen = Vec::new();
    let (state, says) = match run(kit, act, clock, only_if_none_passed, tell, &mut seen) {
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
    only_if_none_passed: bool,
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
        kit,
        act,
        clock,
        socket,
        tell,
        noted: None,
    };
    let unclear = |why: String| {
        let again = ask_again(kit, act.as_look());
        let why = format!("the coordinator: {why}. {again}");
        (End::Unclear, why)
    };
    let left_over = stage.end_left_over();
    if left_over.map_err(|why| {
        let why = format!("whether an earlier rehearsal left a hold, and its end: {why}");
        unclear(why)
    })? {
        (stage.tell)("An earlier rehearsal was cut off. The hold that it had left was ended");
        if stage.has_failed() {
            (stage.tell)(
                "At its end the coordinator saw that a block had not worked or did not come off. So \
                 sharing counts as failed, and holds are refused until a rehearsal passes",
            );
        }
    }
    let sharing = stage.sharing().map_err(unclear)?;
    let proof = sharing.state;
    stage.noted = sharing.since;
    if only_if_none_passed && sharing.is_rehearsed() {
        return Ok(format!(
            "A rehearsal has passed already{}, so no GPU was taken. `hostmux verify --rehearse` does \
             it again",
            sharing
                .since
                .map(|at| format!(", at {at}"))
                .unwrap_or_default()
        ));
    }

    // Who has a GPU is read before what is offered, so whoever comes or goes after that is
    // seen.
    let mut gpus = stage.gpus().map_err(unclear)?;
    let is_free = |gpu: &Value| gpu["state"] == "free";
    let none_free = || {
        let holds = match proof {
            Proof::Failed => "Holds stay refused until a rehearsal passes",
            _ => "Holds are granted all the same, and each confirms its own blocks",
        };
        let why = format!(
            "no GPU is free now. {holds}. Run `sudo hostmux verify --rehearse` when one is free"
        );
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
                name: entry.name.clone(),
                setting: &entry.entry,
                title,
                at: seen.len() - 1,
                before,
                is_quiet: true,
                is_whole: true,
            }),
            false => (stage.tell)(&format!(
                "{title} does not list this machine, so there is nothing to block there"
            )),
        }
    }
    if watched.is_empty() {
        let why = "no marketplace that hostmux blocks GPUs on lists this machine, so there is \
                   nothing to show yet";
        return stop(End::Deferred, why);
    }
    // A listing that is new shows its offers a little later, a block goes a little later
    // than its hold, and a GPU that nobody has may still be in use for some seconds.
    let begun = clock.elapsed();
    let gpu = loop {
        let obstacle = watched.iter().find_map(|it| it.obstacle(&gpus));
        let gpu = gpus.iter().find(|gpu| gpu["available"] == true);
        let is_late = clock.elapsed() + POLL >= begun + LATE;
        match (obstacle, gpu) {
            (None, Some(gpu)) => break gpu.clone(),
            (Some((why, passes)), _) if is_late || !passes => {
                let why = format!(
                    "{why}. So it could not be told what a block does. Run `sudo hostmux verify \
                     --rehearse` when that is over"
                );
                return stop(End::Deferred, why);
            }
            (None, None) if is_late => return none_free(),
            _ => clock.sleep(POLL),
        }
        gpus = stage.gpus().map_err(unclear)?;
        if !gpus.iter().any(is_free) {
            return none_free();
        }
        for it in &mut watched {
            let now = it.read(act.as_look());
            it.before = now.map_err(|why| (End::Unclear, format!("{}: {why}", it.title)))?;
            (it.is_quiet, it.is_whole) = (true, true);
            if !it.before.is_listed {
                let why = format!(
                    "{} does not list this machine any more. Run `sudo hostmux verify --rehearse` \
                     when it is listed again",
                    it.title
                );
                return stop(End::Deferred, why);
            }
        }
    };
    let had = holders(&gpus, None);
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

    let shown = stage.see_leave(&mut watched, |at, after| {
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
    let disturbed = stage.is_disturbed(&had, Some(&hold));
    let of = |what: fn(&Shown) -> bool| {
        let mut all = watched.iter().zip(&shown);
        all.find(|(_, shown)| shown.as_ref().is_some_and(what))
    };
    // What does not work on one of them counts for more than what cannot be told.
    let failed = if let Some((it, _)) = of(|shown| *shown == Shown::Rented) {
        Some(format!(
            "the GPUs were blocked, and {} has a renter on one of them",
            it.title
        ))
    } else {
        let offered = of(|shown| *shown == Shown::Offered).filter(|_| disturbed.is_none());
        offered.map(|(it, _)| format!("the GPU was held, and {} still offered it", it.title))
    };
    let mut all = watched.iter().zip(&shown);
    let open = all.find(|(_, shown)| **shown != Some(Shown::Gone));
    let open = open.map(|(it, shown)| {
        let why = match shown {
            Some(Shown::Unread(why)) => format!("{}: {why}", it.title),
            Some(Shown::Unblocked) => format!("{} did not show all of the block", it.title),
            Some(_) => CHANGED.to_owned(),
            None => format!("what {} shows did not stay the same for long", it.title),
        };
        format!("whether the block did anything cannot be told: {why}. Run it again later")
    });
    let disturbed = disturbed.map(|why| format!("{why}. Run it again later"));
    // That it passed is said once the GPU is back.
    let outcome = failed.as_ref().map(|_| "failed");
    let trouble = failed.clone().or(disturbed).or(open);
    let begun = clock.elapsed();
    if let Err(why) = stage.release(&hold, outcome) {
        let first = trouble.map(|it| format!("{it}. ")).unwrap_or_default();
        return stop(
            End::Unclear,
            format!("{first}{}", still_held(kit, act.as_look(), &why)),
        );
    }
    let took = seconds(clock.elapsed().saturating_sub(begun));
    if let Some(why) = failed {
        (stage.tell)("The GPU was given back");
        // If someone else ended the hold first, the coordinator learned nothing of this.
        return match stage.sharing() {
            Ok(now) if now.state == Proof::Failed => stop(End::Failed, why),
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
    if let Some(why) = trouble {
        (stage.tell)("The GPU was given back");
        return Err(stage.untold(why));
    }

    let back = stage.see_return(&mut watched, |at, after| {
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
    if let Err(why) = back {
        return Err(stage.untold(format!("{why}. Run it again later")));
    }
    if let Some(why) = stage.is_disturbed(&had, None) {
        return Err(stage.untold(format!("{why}. Run it again later")));
    }
    // The coordinator looked by itself too, and has the last word.
    let told = stage.release(&hold, Some("passed"));
    match (told, stage.sharing().map_err(unclear)?) {
        (_, now) if now.is_rehearsed() && now.since != stage.noted => Ok(
            "Sharing works: nothing of the machine was offered while the GPU was held, and it \
             came back"
                .to_owned(),
        ),
        _ => {
            let why = "all of it was seen, and the coordinator did not confirm it. Run it again \
                       later";
            Err(stage.untold(why.to_owned()))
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

    /// That nothing is offered says something of a block only where all of it is shown.
    #[test]
    fn a_block_counts_only_if_all_of_it_is_shown() {
        let shown = |blocked, rented, offered: &[usize], is_quiet| {
            let now = Offers {
                is_listed: true,
                gpus: 4,
                offered: offered.iter().copied().collect(),
                rented,
                displaceable: 0,
                blocked,
                blocks: blocked,
                own: 0,
                renters: rented,
                short_of: None,
                who: Vec::new(),
            };
            Shown::of(&now, is_quiet)
        };
        assert_eq!(shown(3, 1, &[], true), Shown::Gone);
        assert_eq!(shown(3, 1, &[1], true), Shown::Offered);
        assert_eq!(shown(2, 1, &[], true), Shown::Unblocked);
        assert_eq!(shown(2, 1, &[1], true), Shown::Unblocked);
        for offered in [&[][..], &[1]] {
            assert_eq!(shown(3, 1, offered, false), Shown::Changed);
            assert_eq!(shown(2, 1, offered, false), Shown::Changed);
            assert_eq!(shown(4, 1, offered, false), Shown::Rented);
        }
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
