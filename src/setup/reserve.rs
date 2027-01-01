//! `reserve`: keeps a number of the machine's GPUs for one marketplace, until the host says
//! otherwise. That is how a fixed split is made.
//!
//! What is kept is the coordinator's to remember, as a standing hold for each GPU, made and
//! released through its local interface. Nothing of it is in setup's record, so there is one
//! place that says what is kept. The number is how many are to be kept and not how many more,
//! so the same command can be given again wherever it was stopped.

use std::io;

use serde_json::{Value, json};

use super::repair::{does_not_run, has_no_yes, own_settings};
use super::status::{ago, list, socket, text, time, title};
use super::{attention, exit_of, failed, options, refused, show, to_change, usage};
use crate::cli::{Exit, Session};
use crate::clock::{SystemClock, Timestamp};
use crate::engine::host::{Act, Found, Look};
use crate::engine::record;
use crate::local::client::Silence;
use crate::recipe::Kit;
use crate::recipe::machine::NAME;
use crate::service;
use crate::text::printable;

/// Why there is nothing to do, or nothing that can be done.
type Refusal = (Exit, String);

/// A standing hold that is there, or that is to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    /// `None` for one that is to be made.
    id: Option<String>,
    /// The GPUs' own names.
    gpus: Vec<String>,
    /// The highest number that one of them has now. `None` if all have gone.
    index: Option<u64>,
    /// The marketplace whose renter has one of them, the keeper before any other.
    renter: Option<String>,
}

/// What is kept for the marketplace, and what is to be ended and made.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Split {
    /// What stays as it is.
    stays: Vec<Kept>,
    ends: Vec<Kept>,
    makes: Vec<Kept>,
}

/// What the plan is about.
struct Asked<'a> {
    kit: &'a Kit,
    name: &'a str,
    title: &'a str,
    count: usize,
}

/// `hostmux reserve <marketplace> <number>`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn reserve(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    let [name, number, rest @ ..] = args else {
        return usage(session, "reserve");
    };
    let is_number = !number.is_empty() && number.bytes().all(|it| it.is_ascii_digit());
    let count = number.parse::<usize>().ok().filter(|_| is_number);
    let (Some(count), Some(options)) = (count, options(rest, &["--yes", "--dry-run"])) else {
        return usage(session, "reserve");
    };
    // What was typed is not repeated.
    let entry = match (kit.entry(name), count) {
        // What is kept can be ended whatever became of the marketplace.
        (Some(entry), 0) => entry,
        _ => match super::one::known(kit, name) {
            Ok(entry) => entry,
            Err((exit, why)) => return refused(session, exit, &why),
        },
    };
    let asked = Asked {
        kit,
        name,
        title: &entry.title,
        count,
    };
    let clock = SystemClock::default();
    let now = session.clock.unwrap_or(&clock).now();
    if options.dry_run {
        let look = session.hosts.look();
        return Ok(match plan(&*look, &asked, now, session)? {
            Ok(_) => {
                writeln!(session.out, "\nThis was a dry run. Nothing was changed.")?;
                Exit::Ok
            }
            Err(exit) => exit,
        });
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let (act, look) = (&*act, act.as_look());
    let split = match plan(look, &asked, now, session)? {
        Ok(split) => split,
        Err(exit) => return Ok(exit),
    };
    if let Some(exit) = has_no_yes(&options, session)? {
        return Ok(exit);
    }

    // From here on something is changed. No setup, remove or rehearsal runs beside it. A
    // machine whose settings somebody else wrote has no record, and no directory to lock.
    let _lock = match act.find(record::DIRECTORY) {
        Ok(Found::Nothing) => None,
        _ => match act.lock(record::DIRECTORY) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                return attention(session, "a setup, repair or uninstall is running");
            }
            Err(error) => return failed(session, &error.0),
        },
    };
    match asked.look_at(look).and_then(|report| asked.split(&report)) {
        Ok(fresh) if fresh == split => {}
        Ok(_) | Err((Exit::Attention, _)) => {
            let why = "somebody came or went on these GPUs meanwhile. Run this again to see how it \
                       is now";
            return attention(session, why);
        }
        Err((exit, why)) => return refused(session, exit, &why),
    }
    writeln!(session.out)?;
    asked.carry_out(act, split, session)
}

/// The marketplace whose renter has this GPU now. It need not be the one that it is kept for.
fn renter_on(gpu: &Value) -> Option<String> {
    let is_rented = gpu["rented"] == true;
    is_rented.then(|| gpu["holder"].as_str().map(str::to_owned))?
}

impl Kept {
    /// Its GPUs with their numbers, for a person.
    fn words(&self) -> String {
        let gpus = self.gpus.join(" and ");
        match self.index {
            Some(index) if self.gpus.len() == 1 => format!("GPU {index} ({gpus})"),
            _ => gpus,
        }
    }

    /// Those of its GPUs that are still in the machine.
    fn present(&self, gpus: &[Value]) -> usize {
        let is_there = |id: &&String| {
            let mut gpus = gpus.iter();
            gpus.any(|gpu| gpu["index"].is_u64() && text(&gpu["id"]) == **id)
        };
        self.gpus.iter().filter(is_there).count()
    }
}

impl Asked<'_> {
    /// What is worth the most to the marketplace comes first: a GPU that its own renter has,
    /// then one that is free, and last one that another marketplace's renter has.
    fn rank(&self, kept: &Kept) -> u8 {
        match kept.renter.as_deref() {
            Some(renter) if renter == self.name => 0,
            None => 1,
            Some(_) => 2,
        }
    }

    /// The command that asks for the same, or for another number.
    fn command(&self, count: usize) -> String {
        format!("`hostmux reserve {} {count}`", self.name)
    }

    /// Everything that the coordinator says now.
    fn look_at(&self, look: &dyn Look) -> Result<Value, Refusal> {
        if self.count > 0 {
            let bytes = own_settings(look).map_err(|(standing, why)| (exit_of(standing), why))?;
            let entries = service::entries(&bytes).map_err(|why| {
                let why = format!("{}: {why}", service::SETTINGS);
                (Exit::Attention, why)
            })?;
            if !entries.iter().any(|it| it.name == self.name) {
                let why = format!(
                    "{} is not connected to hostmux on this machine. `hostmux add {}` connects it",
                    self.title, self.name
                );
                return Err((Exit::Attention, why));
            }
        }
        let report = match look.read_coordinator(&socket(look), "/v1/report") {
            Ok((200, report)) if report["marketplaces"].is_array() => report,
            Ok((status, _)) => {
                let why = format!(
                    "the coordinator answered with status {status} when it was asked for its holds"
                );
                return Err((Exit::Failed, why));
            }
            Err(Silence::NotAsked(why) | Silence::Unclear(why)) => {
                return Err(match look.service(NAME) {
                    Ok(service) if !service.is_active => (
                        Exit::Attention,
                        does_not_run(self.kit, look, service.is_changing),
                    ),
                    _ => (Exit::Failed, why),
                });
            }
        };
        if !report["gpus"].is_array() {
            let why = "the coordinator cannot read the GPUs. `hostmux status` says why";
            return Err((Exit::Failed, why.to_owned()));
        }
        let mut known = report["marketplaces"].as_array().into_iter().flatten();
        if self.count > 0 && !known.any(|it| it["marketplace"] == self.name) {
            let why = format!(
                "the coordinator has not read yet that {} is connected. `hostmux setup` goes on \
                 where a run was stopped",
                self.title
            );
            return Err((Exit::Attention, why));
        }
        Ok(report)
    }

    /// What is kept now, one entry for each hold.
    fn kept(&self, gpus: &[Value]) -> Result<Vec<Kept>, Refusal> {
        let mut kept: Vec<Kept> = Vec::new();
        for gpu in gpus {
            for hold in list(&gpu["holds"]) {
                if hold["kind"] != "standing" || hold["marketplace"] != self.name {
                    continue;
                }
                if hold["phase"] != "granted" {
                    let why = "the coordinator is still working on such a request. Look again in a \
                               moment";
                    return Err((Exit::Attention, why.to_owned()));
                }
                let id = text(&hold["id"]);
                let index = gpu["index"].as_u64();
                let renter = renter_on(gpu);
                match kept.iter_mut().find(|it| it.id.as_ref() == Some(&id)) {
                    Some(it) => {
                        it.index = it.index.max(index);
                        if it.renter.is_none() || renter.as_deref() == Some(self.name) {
                            it.renter = renter;
                        }
                    }
                    None => kept.push(Kept {
                        id: Some(id),
                        gpus: list(&hold["gpus"]).iter().map(text).collect(),
                        index,
                        renter,
                    }),
                }
            }
        }
        Ok(kept)
    }

    /// The GPUs that can be kept besides, the best one first: a GPU with a renter of this very
    /// marketplace costs nobody anything.
    fn can_be_kept(&self, report: &Value, gpus: &[Value]) -> Vec<Kept> {
        let doubles = list(&report["double_bookings"]);
        let too_many = list(&report["too_many_rented"]);
        let is_own = |gpu: &Value| {
            let is_theirs = |hold: &Value| hold["kind"] == "renter" && hold["phase"] == "granted";
            gpu["holder"] == self.name
                && gpu["rented"] == true
                && list(&gpu["holds"]).iter().all(is_theirs)
                && !doubles.iter().any(|it| it["gpu"] == gpu["id"])
                && !too_many
                    .iter()
                    .any(|it| list(&it["gpus"]).contains(&gpu["id"]))
        };
        let there = gpus.iter().filter(|gpu| gpu["index"].is_u64());
        let there = there.filter(|gpu| is_own(gpu) || gpu["available"] == true);
        let mut all: Vec<Kept> = there
            .map(|gpu| Kept {
                id: None,
                gpus: vec![text(&gpu["id"])],
                index: gpu["index"].as_u64(),
                renter: renter_on(gpu),
            })
            .collect();
        all.sort_by_key(|it| (self.rank(it), it.index));
        all
    }

    fn split(&self, report: &Value) -> Result<Split, Refusal> {
        let gpus = list(&report["gpus"]);
        let kept = self.kept(&gpus)?;
        let total = gpus.iter().filter(|gpu| gpu["index"].is_u64()).count();
        // A hold on a GPU that has gone keeps nothing, and can stop every new request.
        let (mut stays, mut ends): (Vec<Kept>, Vec<Kept>) =
            kept.into_iter().partition(|it| it.index.is_some());
        let mut has: usize = stays.iter().map(|it| it.present(&gpus)).sum();
        // It stays if nothing is done, so whoever is refused has to know of it.
        let gone = self.still_there(&ends, has);
        if self.count > total {
            let why = format!("this machine has {}{gone}", count_of(total));
            return Err((Exit::Attention, why));
        }
        // The one that is worth the least goes first, and of equal ones the last.
        stays.sort_by_key(|it| (self.rank(it), it.index));
        for at in (0..stays.len()).rev() {
            let size = stays[at].present(&gpus);
            if has > self.count && (self.count == 0 || has - size >= self.count) {
                has -= size;
                ends.push(stays.remove(at));
            }
        }
        if has > self.count {
            let ids: Vec<&str> = stays.iter().filter_map(|it| it.id.as_deref()).collect();
            let why = format!(
                "{has} GPUs are kept for {}, and some of them by one hold, which is not split. \
                 `hostmux release <hold>` ends one, and this command keeps the right number after \
                 that. The holds are {}{gone}",
                self.title,
                ids.join(" and ")
            );
            return Err((Exit::Attention, why));
        }
        let mut makes = self.can_be_kept(report, &gpus);
        if has + makes.len() < self.count {
            let others = gpus.iter().filter(|gpu| {
                let id = text(&gpu["id"]);
                let is_ours = |it: &Kept| it.gpus.contains(&id);
                gpu["index"].is_u64() && !stays.iter().chain(&makes).any(is_ours)
            });
            let others: Vec<String> = others.map(|gpu| self.who_has(gpu)).collect();
            let why = format!(
                "{} of this machine's {total} GPUs can be kept for {} now, with those that are kept \
                 already, and a renter is never made to go for it. {}. {} keeps as many as there \
                 are{gone}",
                has + makes.len(),
                self.title,
                others.join("; "),
                self.command(has + makes.len())
            );
            return Err((Exit::Attention, why));
        }
        makes.truncate(self.count - has);
        Ok(Split { stays, ends, makes })
    }

    /// What a refusal says of the holds on GPUs that have gone, with the command that ends them
    /// and does nothing else: the one for as many as are kept now.
    fn still_there(&self, gone: &[Kept], has: usize) -> String {
        if gone.is_empty() {
            return String::new();
        }
        let (is, that) = match gone {
            [one] if one.gpus.len() == 1 => ("is", "that hold"),
            [_] => ("are", "that hold"),
            _ => ("are", "those holds"),
        };
        format!(
            ". {} {is} still kept for {} and not in the machine any more, which can stop every new \
             request. {} ends {that} and changes nothing else",
            words(gone),
            self.title,
            self.command(has)
        )
    }

    /// Why a GPU cannot be kept.
    fn who_has(&self, gpu: &Value) -> String {
        let what = format!("GPU {} ({})", gpu["index"], text(&gpu["id"]));
        let Some(holder) = gpu["holder"].as_str() else {
            return format!("on {what} something still runs that nobody holds it for");
        };
        let holder = title(self.kit, &printable(holder));
        let holds = list(&gpu["holds"]);
        if holds.iter().any(|hold| hold["kind"] == "rehearsal") {
            return format!("a rehearsal of hostmux's has {what}");
        }
        match gpu["rented"] == true {
            true => format!("a renter of {holder} has {what}"),
            false if holds.iter().any(|hold| hold["phase"] != "granted") => {
                format!("{holder} asks for {what} at this moment")
            }
            false => format!("{what} is kept for {holder}"),
        }
    }

    /// Ends and makes the holds. Each is a call of its own, so what was done stays done.
    fn carry_out(
        &self,
        act: &dyn Act,
        split: Split,
        session: &mut Session<'_>,
    ) -> io::Result<Exit> {
        let socket = socket(act.as_look());
        let title = self.title;
        for kept in &split.ends {
            let what = kept.words();
            let id = kept.id.as_deref().unwrap_or_default();
            let path = format!("/v1/holds/{id}/release");
            let answer = act.ask_coordinator(&socket, "POST", &path, None);
            // One that is not known has just been ended by somebody else.
            if let Some(exit) = self.is_refused(&answer, &[200, 404], &what, session)? {
                return Ok(exit);
            }
            let text = format!("{what} is not kept for {title} any more.");
            show::wrapped(session.out, "", &text)?;
        }
        for kept in &split.makes {
            let what = kept.words();
            // The same name each time, so that asking twice makes one hold.
            let reference = format!("reserve-{}", kept.gpus.concat());
            let wanted = json!({
                "gpus": kept.gpus,
                "disk_gb": 0,
                "ref": reference,
                "class": "on_demand",
                "standing": true,
                "marketplace": self.name,
            });
            let answer = act.ask_coordinator(&socket, "POST", "/v1/holds", Some(&wanted));
            if let Some(exit) = self.is_refused(&answer, &[200, 201], &what, session)? {
                return Ok(exit);
            }
            show::wrapped(session.out, "", &format!("{what} is kept for {title}."))?;
        }
        let text = match self.count {
            0 => format!("No GPU is kept for {title} now."),
            count => format!(
                "hostmux keeps {} for {title} now, until {} ends it. `hostmux status` shows them.",
                count_of(count),
                self.command(0)
            ),
        };
        show::wrapped(session.out, "", &text)?;
        Ok(Exit::Ok)
    }

    /// Says what went wrong with one of the calls, if it did.
    fn is_refused(
        &self,
        answer: &Result<(u16, Value), Silence>,
        good: &[u16],
        what: &str,
        session: &mut Session<'_>,
    ) -> io::Result<Option<Exit>> {
        let again = self.command(self.count);
        let (exit, why) = match answer {
            Ok((status, _)) if good.contains(status) => return Ok(None),
            Ok((_, answer)) => {
                let why = answer["error"]["message"].as_str();
                let why = printable(why.unwrap_or("it did not say why"));
                (
                    Exit::Attention,
                    format!("the coordinator refused it for {what}: {why}"),
                )
            }
            Err(Silence::NotAsked(why)) => (Exit::Failed, format!("{what} stays as it was: {why}")),
            Err(Silence::Unclear(why)) => (
                Exit::Failed,
                format!("whether it was done for {what} cannot be told: {why}"),
            ),
        };
        let text = format!(
            "{why}. What was done before that stays. {again} goes on with it, and nothing is done \
             twice."
        );
        show::wrapped(session.err, "hostmux: ", &text)?;
        Ok(Some(exit))
    }
}

fn count_of(count: usize) -> String {
    match count {
        1 => "1 GPU".to_owned(),
        count => format!("{count} GPUs"),
    }
}

/// Reads what is kept, and shows what would be. What comes back is something to do.
fn plan(
    look: &dyn Look,
    asked: &Asked<'_>,
    now: Timestamp,
    session: &mut Session<'_>,
) -> io::Result<Result<Split, Exit>> {
    let found = asked.look_at(look).and_then(|report| {
        let split = asked.split(&report)?;
        Ok((report, split))
    });
    let (report, split) = match found {
        Ok(found) => found,
        Err((exit, why)) => return refused(session, exit, &why).map(Err),
    };
    let title = asked.title;
    let out = &mut *session.out;
    if split.ends.is_empty() && split.makes.is_empty() {
        let text = match asked.count {
            0 => format!("No GPU is kept for {title}. Nothing to do."),
            count => format!(
                "{} already kept for {title}: {}. Nothing to do.",
                match count {
                    1 => "1 GPU is".to_owned(),
                    count => format!("{count} GPUs are"),
                },
                words(&split.stays)
            ),
        };
        show::wrapped(out, "", &text)?;
        return Ok(Err(Exit::Ok));
    }
    writeln!(out, "The plan. Nothing has changed yet.")?;
    if !split.stays.is_empty() {
        let text = format!("Stays kept for {title}: {}.", words(&split.stays));
        show::wrapped(out, "  - ", &text)?;
    }
    for it in &split.ends {
        let why = match (it.index, it.renter.as_deref()) {
            (None, _) => ", which is not in the machine any more".to_owned(),
            (_, Some(renter)) => {
                let renter = super::status::title(asked.kit, &printable(renter));
                format!(". A renter of {renter}'s has it and stays on it")
            }
            _ => String::new(),
        };
        let text = format!("Not kept for {title} any more: {}{why}.", it.words());
        show::wrapped(out, "  - ", &text)?;
    }
    for it in &split.makes {
        let gpu = list(&report["gpus"]);
        let gpu = gpu.iter().find(|gpu| text(&gpu["id"]) == it.gpus[0]);
        let since = gpu.and_then(|gpu| time(&gpu["since"]));
        let why = match it.renter.is_some() {
            true => format!(", which a renter of {title}'s has {}", ago(since, now)),
            false => ", which is free".to_owned(),
        };
        let text = format!("Kept for {title}: {}{why}.", it.words());
        show::wrapped(out, "  - ", &text)?;
    }
    writeln!(out)?;
    asked.effects(&report, session)?;
    Ok(Ok(split))
}

fn words(all: &[Kept]) -> String {
    let mut all: Vec<&Kept> = all.iter().collect();
    all.sort_by_key(|it| it.index);
    let all: Vec<String> = all.into_iter().map(Kept::words).collect();
    all.join(" and ")
}

impl Asked<'_> {
    /// Says what it means for everybody on the machine.
    fn effects(&self, report: &Value, session: &mut Session<'_>) -> io::Result<()> {
        let (kit, title, count) = (self.kit, self.title, self.count);
        let out = &mut *session.out;
        let is_whole = |name: &str| {
            let recipe = kit.recipe(name);
            recipe.is_some_and(crate::recipe::Recipe::is_blocked_whole)
        };
        let names = list(&report["marketplaces"]);
        let names = names.iter().map(|it| text(&it["marketplace"]));
        let others: Vec<String> = names.filter(|name| name != self.name).collect();
        if count == 0 {
            let text = format!(
                "Any marketplace can rent these GPUs out after this, as far as nobody has them. No \
                 rental ends, and a renter of {title}'s who is on one stays."
            );
            return show::wrapped(out, "", &text);
        }
        let text = format!(
            "Only a renter of {title}'s gets a GPU that is kept for it, also after a restart, until \
             {} ends it. While {title} has no renter for it, it earns nothing. No rental ends.",
            self.command(0)
        );
        show::wrapped(out, "", &text)?;
        let gpus = list(&report["gpus"]);
        let total = gpus.iter().filter(|gpu| gpu["index"].is_u64()).count();
        for name in others.iter().filter(|name| is_whole(name)) {
            let other = super::status::title(kit, name);
            let text = format!(
                "{other} can only be blocked as a whole. So as long as one GPU is kept for {title}, \
                 {other} RENTS OUT NONE OF THIS MACHINE'S FREE GPUS, also none that is not kept. Its \
                 renters who are on this machine stay."
            );
            show::wrapped(out, "", &text)?;
        }
        if is_whole(self.name) && !others.is_empty() {
            let text = format!(
                "hostmux cannot tell {title} which GPU to rent out, and can only block it as a \
                 whole. So while another marketplace has a GPU, or one is kept for another \
                 marketplace, {title} rents out no free GPU, also NONE THAT IS KEPT FOR IT."
            );
            show::wrapped(out, "", &text)?;
        }
        if count == total && !others.is_empty() {
            let others: Vec<String> = others
                .iter()
                .map(|it| super::status::title(kit, it))
                .collect();
            let text = format!(
                "That is every GPU of this machine, so {} gets none.",
                others.join(" and ")
            );
            show::wrapped(out, "", &text)?;
        }
        if others.iter().any(|name| is_whole(name)) {
            let text = "`hostmux verify --rehearse` needs a machine on which nobody has a GPU and \
                        none is kept, so it waits until this is ended.";
            show::wrapped(out, "", text)?;
        }
        Ok(())
    }
}
