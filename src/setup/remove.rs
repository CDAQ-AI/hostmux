//! `remove`: stops sharing with one marketplace.
//!
//! The danger is a marketplace that goes on renting the machine out while the coordinator no
//! longer sees its renters. So as long as another marketplace stays, one that lists the
//! machine or has anyone on it is not removed. No listing is ended here.

use std::collections::BTreeSet;
use std::io;
use std::mem;

use serde_json::Value;

use super::one::{Refusal, known, only_if_it_runs, present};
use super::repair::{coordinator, has_no_yes, other_settings, own_record, seen};
use super::{
    NO_BLOCK_SEEN, attention, book_of, exit_of, failed, lock, named, options, priority, refused,
    says_yes, show, to_change, usage, with_hands,
};
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock};
use crate::coordinator::book::Kind;
use crate::engine::change::{Change, Keys, is_key_as_written};
use crate::engine::host::{self, Act, HostError, Look};
use crate::engine::record::{Left, Record, Removed, State};
use crate::engine::{self, Phase, Plan, Step, UninstallStop};
use crate::recipe::goes_by::{GoesBy, Heard, as_planned};
use crate::recipe::list::Entry;
use crate::recipe::{At, Choice, Choices, Kit, Recipe, Setting, Standing};
use crate::secret::keep_out_of_dumps;
use crate::service;

/// The machine's own steps that have to hold here. The others are for `repair`.
const OWN: [&str; 4] = [
    "machine-program",
    "machine-watched",
    "machine-settings",
    "machine-coordinator",
];

/// What the coordinator was told of a marketplace.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Known {
    /// Nothing that a block could be found with, and none is needed: its own agent asks, or
    /// neither an entry nor a key of it is left.
    Nothing,
    /// The entry of one that is watched.
    Watched(Value),
    /// Its key is there, or blocks may be left there, and nothing says which machine of the
    /// host's it was.
    Lost,
}

/// Whom to ask who is there.
struct Asked<'a> {
    entry: &'a Entry,
    recipe: &'a dyn Recipe,
    known: &'a Known,
    /// Another marketplace stays connected.
    has_others: bool,
    /// The coordinator's settings still name it.
    is_named: bool,
}

/// What a marketplace that hostmux blocks GPUs on says before it is removed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    /// There is nothing to ask it about.
    Asks,
    /// It says who is there.
    Told {
        is_listed: bool,
        /// Renters, and instances of the host's own that run.
        has_someone: bool,
        /// How many blocks hostmux has there, also those that do not run.
        blocks: usize,
    },
    /// Nobody can tell.
    Untold(String),
}

/// What would be done.
struct Planned {
    record: Record,
    steps: Vec<Step>,
    plan: Plan,
    known: Known,
    /// The coordinator's settings name it.
    is_named: bool,
    found: Found,
    /// Another marketplace stays connected.
    has_others: bool,
    /// The coordinator watches it, or its key is still there. Without either, this takes away
    /// nothing that keeps a GPU from two renters.
    protects: bool,
    /// The names of its steps, whose changes are undone.
    own: BTreeSet<String>,
}

/// `hostmux remove <marketplace>`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn remove(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It looks at the coordinator's key.
    keep_out_of_dumps()?;
    let Some((name, rest)) = named(args) else {
        return usage(session, "remove");
    };
    let Some(options) = options(rest, &["--yes", "--dry-run"]) else {
        return usage(session, "remove");
    };
    let entry = match known(kit, name) {
        Ok(entry) => entry,
        Err((exit, why)) => return refused(session, exit, &why),
    };
    let Some(recipe) = kit.recipe(name) else {
        return usage(session, "remove");
    };
    if options.dry_run {
        let look = session.hosts.look();
        return match plan(&*look, kit, entry, recipe, session)? {
            Err(exit) => Ok(exit),
            Ok(planned) => {
                writeln!(session.out, "This was a dry run. Nothing was changed.")?;
                Ok(match planned.is_a_risk() {
                    true => Exit::Failed,
                    false => Exit::Ok,
                })
            }
        };
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let act = &*act;
    let planned = match plan(act.as_look(), kit, entry, recipe, session)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    if planned.is_a_risk() && !session.person.is_there() {
        let why = "whether a renter is there cannot be told, and only somebody at a terminal can \
                   take that risk. `--yes` does not say it";
        return failed(session, why);
    }
    if let Some(exit) = has_no_yes(&options, session)? {
        return Ok(exit);
    }
    if planned.is_a_risk() {
        let question = format!(
            "Remove {} without knowing who is there, and risk a DOUBLE BOOKING?",
            entry.title
        );
        if !says_yes(session, &question)? {
            return attention(session, "there was no second yes");
        }
    }

    // From here on the machine is changed.
    let _lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "a setup, repair or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    let is_as_shown = Record::read(act.as_look()).is_ok_and(|now| now == planned.record)
        && look_at(
            act.as_look(),
            &planned.asked(entry, recipe, planned.is_named),
        )
        .is_ok_and(|now| now == planned.found);
    if !is_as_shown {
        let why = "this machine, or what the marketplace shows of it, changed meanwhile. Run this \
                   again to see how it is now";
        return attention(session, why);
    }
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    carry_out(planned, act, clock, kit, entry, recipe, session)
}

impl Planned {
    /// Whether a renter who is there could be double-booked, and nobody can tell.
    const fn is_a_risk(&self) -> bool {
        self.has_others && self.protects && matches!(self.found, Found::Untold(_))
    }

    const fn asked<'a>(
        &'a self,
        entry: &'a Entry,
        recipe: &'a dyn Recipe,
        is_named: bool,
    ) -> Asked<'a> {
        Asked {
            entry,
            recipe,
            known: &self.known,
            has_others: self.has_others,
            is_named,
        }
    }
}

/// Asks who is there, and says why the marketplace has to stay if it has to.
fn look_at(look: &dyn Look, asked: &Asked<'_>) -> Result<Found, Refusal> {
    let Asked {
        entry, has_others, ..
    } = *asked;
    let title = &entry.title;
    let stays = |why: String| Err((Standing::NeedsAttention, why));
    let book = book_of(look).map_err(|(_, why)| {
        let why = format!("whether someone has a GPU cannot be told: {why}");
        (Standing::NeedsAttention, why)
    })?;
    for hold in &book.holds {
        if hold.kind == Kind::Rehearsal {
            return stays(
                "a rehearsal of hostmux's has a GPU. If none runs now, one was cut off, and `sudo \
                 hostmux verify --rehearse` ends it"
                    .to_owned(),
            );
        }
        if hold.marketplace.as_str() == entry.name && hold.kind == Kind::Standing {
            let gpus: Vec<&str> = hold.gpus.iter().map(|gpu| gpu.as_str()).collect();
            return stays(format!(
                "{} is kept for {title}, since {}. End that first, with `hostmux reserve {} 0`",
                gpus.join(" and "),
                hold.since,
                entry.name
            ));
        }
        if hold.marketplace.as_str() == entry.name {
            return stays(format!(
                "a renter of {title}'s has a GPU, since {}. Run this again once they have gone. If \
                 they have gone already, `hostmux release {}` clears the hold",
                hold.since, hold.id
            ));
        }
    }
    let setting = match asked.known {
        Known::Nothing => return Ok(Found::Asks),
        Known::Lost => return Ok(Found::Untold(LOST.to_owned())),
        Known::Watched(setting) => setting,
    };
    let offers = match asked.recipe.offers(setting, look) {
        Some(Ok(offers)) => offers,
        Some(Err(why)) => return Ok(Found::Untold(why)),
        None => return Ok(Found::Untold("this build cannot ask it".to_owned())),
    };
    let has_someone = offers.renters > 0 || offers.own > 0;
    if has_others && offers.blocks > 0 && asked.recipe.is_hidden_by_a_block() {
        return stays(format!(
            "hostmux hides this machine on {title} now for another marketplace. There is nothing to \
             end there. Do not make it available yourself: hostmux does that once nobody has a GPU \
             elsewhere. Run this again then"
        ));
    }
    if has_others && offers.is_listed {
        return stays(format!(
            "{title} lists this machine. Without hostmux watching it, it could rent out a GPU that \
             another marketplace's renter has. End the listing first, in {}, and run this again",
            entry.ends_at
        ));
    }
    if has_others && has_someone {
        let who = match offers.renters {
            0 => "your own instances are on this machine",
            _ => "a renter has a contract for this machine, which can run or start again",
        };
        return stays(format!(
            "on {title}, {who}. Without hostmux watching it, another marketplace's renter could get \
             the same GPU. Run this again once they have gone"
        ));
    }
    if offers.is_listed && offers.blocks > 0 {
        let how = match asked.is_named {
            true => {
                "The coordinator removes its blocks by itself once nobody needs them. Run this \
                     again then. `hostmux status` shows who has a GPU"
                    .to_owned()
            }
            false => format!(
                "The coordinator does not watch {title} any more, so it does not remove them. End \
                 the listing first, in {}, and run this again",
                entry.ends_at
            ),
        };
        return stays(format!(
            "hostmux has {} on {title}, which lists this machine. {how}",
            count(offers.blocks)
        ));
    }
    Ok(Found::Told {
        is_listed: offers.is_listed,
        has_someone,
        blocks: offers.blocks,
    })
}

/// Why a marketplace cannot be asked although its key is there.
const LOST: &str = "nothing says any more which machine there the coordinator was told to watch";

fn count(blocks: usize) -> String {
    match blocks {
        1 => "1 block".to_owned(),
        _ => format!("{blocks} blocks"),
    }
}

/// Whether hostmux left a block on a marketplace that it cannot ask, for the host.
pub(super) fn cannot_ask(title: &str, recipe: &dyn Recipe) -> String {
    format!(
        "Whether blocks that hostmux made are still on {title} cannot be told: {LOST}. Look there \
         {}",
        recipe.what_to_look_for()
    )
}

/// Reads what is there, and shows what would be done. What comes back can be done.
fn plan(
    look: &dyn Look,
    kit: &Kit,
    entry: &Entry,
    recipe: &dyn Recipe,
    session: &mut Session<'_>,
) -> io::Result<Result<Planned, Exit>> {
    let record = match own_record(look, session)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let (name, title) = (&entry.name, &entry.title);
    let mut rest = match present(kit, look) {
        Ok(present) => present,
        Err((standing, why)) => {
            let why = without_settings(look, &record, entry, recipe).unwrap_or(why);
            return refused(session, exit_of(standing), &why).map(Err);
        }
    };
    let is_there = rest.chosen.remove(name);
    let own = own_steps(name, recipe, look);
    let mut rows = record.changes.iter();
    let has_rows = rows.any(|row| own.contains(&row.step) && !row.is_listing());
    if is_there.is_none() && !has_rows {
        let seen = seen(look, &record);
        if matches!(&seen, Ok(Some(it)) if it.goes_by == GoesBy::Others) {
            // The coordinator may well watch it.
            let text =
                format!("The settings on the disk do not name {title}. Nothing was changed.");
            show::wrapped(session.out, "", &text)?;
            let mut standing = coordinator(kit, look, &record, &seen, session)?;
            if let Some((other, why)) = other_settings(kit, look, &record, &seen) {
                show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
                standing = standing.max(other);
            }
            return Ok(Err(exit_of(standing)));
        }
        let text = format!("{title} is not connected to hostmux on this machine. Nothing to do.");
        show::wrapped(session.out, "", &text)?;
        return Ok(Err(Exit::Ok));
    }
    let setting = match &is_there {
        Some(choice) => choice.setting.clone(),
        None => entry_before(&record, name, recipe, look),
    };
    let is_asking = matches!(setting, Some(Setting::Cooperating(_)));
    let has_key = has_key(&record, &own, look);
    let known = match setting {
        Some(Setting::Watched(entry)) => Known::Watched(entry),
        Some(Setting::Cooperating(_)) => Known::Nothing,
        None if has_key || record.left_on(name) != Left::Nowhere => Known::Lost,
        None => Known::Nothing,
    };
    let has_others = !rest.chosen.is_empty();
    let steps = steps(kit, name, is_asking, &rest, look);
    let mut plan = Plan::build(&steps, &Heard::new(look), &record);
    if !plan.is_blocked() && !plan.is_unknown() {
        plan.hold_back(look, &|look, changes| kit.comes_up(look, changes));
    }
    let what = format!("{title} cannot be removed as the machine is now:");
    if let Some(exit) = show::in_the_way(session.out, &plan, &what)? {
        return Ok(Err(exit));
    }
    let asked = Asked {
        entry,
        recipe,
        known: &known,
        has_others,
        is_named: is_there.is_some(),
    };
    let found = match look_at(look, &asked) {
        Ok(found) => found,
        Err((standing, why)) => return refused(session, exit_of(standing), &why).map(Err),
    };
    let planned = Planned {
        protects: is_there.is_some() || has_key,
        is_named: is_there.is_some(),
        record,
        steps,
        plan,
        known,
        found,
        has_others,
        own,
    };
    planned.show(kit, entry, session)?;
    if let Some(text) = priority::by_hand(kit, &planned.record, &planned.plan, &rest) {
        writeln!(session.out)?;
        show::wrapped(session.out, "", &text)?;
    }
    Ok(Ok(planned))
}

/// What goes on if the settings are gone while something may be left on the marketplace. A setup
/// with it can wait for this command, as one with another number for this machine does.
fn without_settings(
    look: &dyn Look,
    record: &Record,
    entry: &Entry,
    recipe: &dyn Recipe,
) -> Option<String> {
    if look.find(service::SETTINGS) != Ok(host::Found::Nothing) {
        return None;
    }
    let (name, title) = (&entry.name, &entry.title);
    let last = record.settled_text(service::SETTINGS).into_iter();
    let last = last.chain(record.last_text(service::SETTINGS).map(|it| it.0));
    let mut last = last.flat_map(|text| service::entries(text.as_bytes()).unwrap_or_default());
    let is_named = last.any(|it| it.name == *name);
    let own = own_steps(name, recipe, look);
    let is_left = record.left_on(name) != Left::Nowhere || has_key(record, &own, look);
    is_left.then(|| match is_named {
        // A setup without it would not go on, and one with another number for this machine sends
        // back here.
        true => format!(
            "{} is gone, and this command does not go on without it. `hostmux setup` with {title}, \
             as the same machine there, writes it. Or take all of hostmux away with `hostmux \
             uninstall`, which looks for blocks there",
            service::SETTINGS
        ),
        false => format!(
            "{} is gone, and this command does not go on without it. Run `hostmux setup` without \
             {title}, which writes it, and then `hostmux remove {name}`. Or take all of hostmux \
             away with `hostmux uninstall`",
            service::SETTINGS
        ),
    })
}

/// The names of all of a marketplace's steps.
pub(super) fn own_steps(name: &str, recipe: &dyn Recipe, look: &dyn Look) -> BTreeSet<String> {
    let choices = Choices {
        chosen: [(name.to_owned(), Choice::default())].into(),
        ..Choices::default()
    };
    let keys = Keys::new();
    let steps = recipe.steps(&choices, At { look, keys: &keys });
    steps.into_iter().map(|step| step.id).collect()
}

/// Whether a key that these steps wrote is still there, or cannot be told to have gone. A
/// `remove` takes it away once the blocks have gone that it takes to end them.
pub(super) fn has_key(record: &Record, own: &BTreeSet<String>, look: &dyn Look) -> bool {
    let mut rows = record.changes.iter();
    rows.any(|row| match &row.change {
        Change::Key { path, .. } if own.contains(&row.step) => {
            look.find(path) != Ok(host::Found::Nothing)
        }
        _ => false,
    })
}

/// The file of such a key that hostmux does not delete, because somebody changed it since.
pub(super) fn changed_key(
    record: &Record,
    own: &BTreeSet<String>,
    look: &dyn Look,
) -> Option<String> {
    let rows = record.changes.iter().filter(|row| own.contains(&row.step));
    let mut keys = rows.filter_map(|row| match &row.change {
        Change::Key { path, owner, .. } => Some((path, owner)),
        _ => None,
    });
    let is_changed = |(path, owner): &(&String, &String)| match look.about(path) {
        Ok(Some(there)) => is_key_as_written(look, &there, owner) == Ok(false),
        _ => false,
    };
    keys.find(is_changed).map(|(path, _)| path.clone())
}

/// The steps that have to hold, or are done, for the marketplaces that stay.
fn steps(kit: &Kit, name: &str, is_asking: bool, rest: &Choices, look: &dyn Look) -> Vec<Step> {
    let keys = Keys::new();
    let steps = kit.steps(rest, At { look, keys: &keys }).into_iter();
    steps
        .filter(|step| match &step.marketplace {
            None => OWN.contains(&step.id.as_str()),
            // Its software asks for each GPU, so it goes first. What a watched one needs is
            // looked at here.
            Some(of) => of == name && is_asking,
        })
        .map(|step| match step.phase {
            Phase::Start => only_if_it_runs(step),
            _ => step,
        })
        .collect()
}

/// The entry of a marketplace that the settings do not name: as setup wrote it last, as it was
/// when a `remove` took it out, as it was before the last settings, or as the recipe makes it.
/// `None` says that nobody knows, and not that there was none.
pub(super) fn entry_before(
    record: &Record,
    name: &str,
    recipe: &dyn Recipe,
    look: &dyn Look,
) -> Option<Setting> {
    let named_by = |text: &str| {
        let entries = service::entries(text.as_bytes()).ok()?;
        let it = entries.into_iter().find(|it| it.name == name)?;
        Some(match it.is_watched {
            true => Setting::Watched(it.entry),
            false => Setting::Cooperating(it.entry),
        })
    };
    // Somebody took it out by hand, or a run was stopped before it had put it in.
    let last = record.last_text(service::SETTINGS);
    if let Some(it) = last.and_then(|(text, _)| named_by(text)) {
        return Some(it);
    }
    let mut removed = record.removed.iter();
    let removed = removed.find(|it| it.marketplace == name);
    if let Some(entry) = removed.and_then(|it| it.entry.clone()) {
        return Some(Setting::Watched(entry));
    }
    let before = record
        .changes
        .iter()
        .rev()
        .find_map(|row| match &row.change {
            Change::File { path, before, .. } if path == service::SETTINGS => before.as_ref(),
            _ => None,
        });
    if let Some(it) = before.and_then(|text| named_by(text)) {
        return Some(it);
    }
    // The recipe can only say which machine it is now.
    if record.left_on(name) == Left::Unknown {
        return None;
    }
    usual_entry(name, recipe, look)
}

/// The entry as the recipe makes it, with nothing asked of the host.
fn usual_entry(name: &str, recipe: &dyn Recipe, look: &dyn Look) -> Option<Setting> {
    let choices = Choices {
        chosen: [(name.to_owned(), Choice::default())].into(),
        ..Choices::default()
    };
    let keys = Keys::new();
    recipe.setting(&choices, At { look, keys: &keys })
}

/// Whether this marketplace's own agent asks hostmux for each GPU.
pub(super) fn is_asking(name: &str, recipe: &dyn Recipe, look: &dyn Look) -> bool {
    matches!(
        usual_entry(name, recipe, look),
        Some(Setting::Cooperating(_))
    )
}

impl Planned {
    fn show(&self, kit: &Kit, entry: &Entry, session: &mut Session<'_>) -> io::Result<()> {
        let title = &entry.title;
        let out = &mut *session.out;
        writeln!(out, "The plan. Nothing has changed yet.")?;
        if self.plan.missing().next().is_some() {
            show::steps(out, kit, &self.plan)?;
        }
        writeln!(out, "\n  {title}")?;
        let mut item = |text: &str| show::wrapped(out, "  - ", text);
        match &self.found {
            Found::Told { blocks: 1.., .. } => {
                item(&format!(
                    "End every block that hostmux has on {title}. It does not list this machine, \
                     so nobody can rent a GPU there"
                ))?;
            }
            Found::Untold(why) => item(&format!("Who is there now cannot be told: {why}"))?,
            Found::Asks | Found::Told { .. } => {}
        }
        let rows = self.record.changes.iter().rev();
        for row in rows.filter(|row| self.own.contains(&row.step) && !row.is_listing()) {
            item(&format!("Undo {}", row.change.place()))?;
        }
        item(&format!(
            "hostmux ends no listing. If you have one on {title}, you end it in {}. Software of \
             {title}'s stays",
            entry.ends_at
        ))?;
        writeln!(out)?;
        let warning = match (&self.found, self.has_others) {
            (Found::Untold(_), true) if !self.protects => return Ok(()),
            (Found::Untold(_), true) => format!(
                "NOBODY CAN TELL whether {title} lists this machine or has a renter on it. If it \
                 does, another marketplace's renter can get the same GPU. Look there first, in {}.",
                entry.ends_at
            ),
            (Found::Untold(_), false) => format!(
                "No marketplace stays connected. If {title} lists this machine, it goes on renting \
                 it out, and hostmux watches nobody any more. Another marketplace that you connect \
                 by other means than hostmux could then double-book a GPU."
            ),
            (
                Found::Told {
                    is_listed,
                    has_someone,
                    ..
                },
                false,
            ) if *is_listed || *has_someone => {
                format!(
                    "No marketplace stays connected. {title} goes on renting this machine out, and \
                     hostmux watches nobody any more. As long as it does, put the machine on no \
                     other marketplace without `hostmux add {}` first.",
                    entry.name
                )
            }
            (_, false) => {
                "No marketplace stays connected, so hostmux protects nothing after this. \
                           `hostmux uninstall` takes the rest of it away."
                    .to_owned()
            }
            (_, true) => return Ok(()),
        };
        show::wrapped(out, "", &warning)
    }
}

/// Does it: the settings first, so that the coordinator makes no block any more, then the
/// blocks, and last the key, which it takes to end them.
fn carry_out(
    mut planned: Planned,
    act: &dyn Act,
    clock: &dyn Clock,
    kit: &Kit,
    entry: &Entry,
    recipe: &dyn Recipe,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let (title, again) = (&entry.title, format!("hostmux remove {}", entry.name));
    let look = act.as_look();
    let keys = Keys::new();
    let mut record = planned.record.clone();
    if let Err(error) = take_note(&planned, &entry.name, &mut record, act, clock) {
        writeln!(session.err, "hostmux: {error}. Nothing was removed.")?;
        writeln!(session.err, "Run `{again}` again once that is put right.")?;
        return Ok(Exit::Failed);
    }
    writeln!(session.out)?;
    let steps = as_planned(mem::take(&mut planned.steps), &planned.plan);
    let done = with_hands(act, clock, &keys, kit, session.out, |hands| {
        engine::apply(&steps, &planned.plan, &mut record, &[], hands)
    });
    if let Err(stop) = done {
        let how = format!("Nothing of {title} was removed");
        show::stopped_at(session.err, &stop, &how)?;
        writeln!(session.err, "Run `{again}` again once that is put right.")?;
        return Ok(Exit::Failed);
    }
    let mut left = Vec::new();
    if planned.known == Known::Lost {
        left.push(cannot_ask(title, recipe));
    }
    if let Known::Watched(setting) = &planned.known {
        match end_blocks(&planned, setting, entry, recipe, look, session)? {
            Ok(ended) => {
                left.extend(ended.left);
                let mut notes = record.removed.iter_mut();
                let note = notes.find(|it| it.marketplace == entry.name);
                if let (Some(note), Some((is_listed, has_someone))) = (note, ended.last_seen) {
                    // It is saved with the key's row.
                    (note.is_listed, note.has_someone) = (Some(is_listed), has_someone);
                    note.is_clear = left.is_empty();
                }
            }
            Err(why) => {
                let text = format!(
                    "hostmux: the coordinator does not watch {title} any more, and the rest is not \
                     done: {why}. The key stays for that. Run `{again}` again."
                );
                show::wrapped(session.err, "", &text)?;
                return Ok(Exit::Failed);
            }
        }
    }
    // Now, too: with the key goes what would have the next command say it, and whoever stops
    // this one never sees its end.
    for text in &left {
        show::wrapped(session.out, "- ", text)?;
    }
    let undone = with_hands(act, clock, &keys, kit, session.out, |hands| {
        engine::undo_steps(&mut record, &planned.own, hands)
    });
    match undone {
        Ok(stays) => {
            if !stays.is_empty() {
                // The key's row stays, so nothing has saved what was seen last. Without it, an
                // `add` with another number asks for one more `remove`.
                let _ = record.save(act);
            }
            left.extend(stays);
            // Without that second run nothing would tell the next `add` that the key has gone.
            if changed_key(&record, &planned.own, look).is_some()
                && record.left_on(&entry.name) != Left::Nowhere
            {
                left.push(format!(
                    "Once you have deleted that file, run `{again}` once more. Until then `add` and \
                     `setup` can refuse to connect {title}, because it could not be seen whether \
                     blocks are left"
                ));
            }
        }
        Err(UninstallStop::InUse(why)) => return failed(session, &why),
        Err(UninstallStop::Failed { place, why }) => {
            writeln!(session.err, "hostmux: {place} could not be undone: {why}.")?;
            writeln!(session.err, "Put this right and run `{again}` again.")?;
            return Ok(Exit::Failed);
        }
    }
    let text = format!(
        "{title} is removed. If you have a listing there, it is as it was, and you end it in {}.",
        entry.ends_at
    );
    writeln!(session.out)?;
    show::wrapped(session.out, "", &text)?;
    let mut rows = planned.record.changes.iter();
    if rows.any(|row| planned.own.contains(&row.step) && matches!(row.change, Change::Key { .. })) {
        let text = format!(
            "The key that the coordinator had for {title} still works there. Revoke it in {title}'s \
             console if nothing else uses it."
        );
        show::wrapped(session.out, "", &text)?;
    }
    if left.is_empty() {
        if matches!(planned.known, Known::Watched(_)) {
            show::wrapped(session.out, "", NO_BLOCK_SEEN)?;
        }
        return Ok(Exit::Ok);
    }
    writeln!(session.err, "hostmux: this is left for you to look at:")?;
    for text in &left {
        show::wrapped(session.err, "  - ", text)?;
    }
    Ok(Exit::Attention)
}

/// Writes down what the coordinator was told of the marketplace, before the settings lose it.
/// Whichever command writes them next, the blocks can be found as long as the key is there.
fn take_note(
    planned: &Planned,
    name: &str,
    record: &mut Record,
    act: &dyn Act,
    clock: &dyn Clock,
) -> Result<(), HostError> {
    // An `add` can have been stopped while it wrote the settings.
    let last = planned.record.last_text(service::SETTINGS);
    if last.is_some_and(|(_, state)| state == State::Started) {
        act.clear_beside(service::SETTINGS)?;
    }
    let mut notes = planned.record.removed.iter();
    let earlier = notes.find(|it| it.marketplace == name);
    let (is_listed, has_someone) = match planned.found {
        Found::Told {
            is_listed,
            has_someone,
            ..
        } => (Some(is_listed), has_someone),
        Found::Asks | Found::Untold(_) => (
            earlier.and_then(|it| it.is_listed),
            earlier.is_some_and(|it| it.has_someone),
        ),
    };
    match &planned.known {
        Known::Watched(entry) => record.note_removed(Removed {
            marketplace: name.to_owned(),
            entry: Some(entry.clone()),
            is_listed,
            has_someone,
            is_clear: false,
            at: clock.now(),
        }),
        // It may be listed, and nobody can tell.
        Known::Lost if earlier.is_none() => record.note_removed(Removed {
            marketplace: name.to_owned(),
            entry: None,
            is_listed: None,
            has_someone: false,
            is_clear: false,
            at: clock.now(),
        }),
        Known::Lost | Known::Nothing => {}
    }
    match *record == planned.record {
        true => Ok(()),
        false => record.save(act),
    }
}

/// How it stands on a marketplace once its key can go.
struct Ended {
    /// What is left for the host.
    left: Vec<String>,
    /// Whether it lists the machine and whether someone is on it, if it says so.
    last_seen: Option<(bool, bool)>,
}

/// Ends the blocks once the coordinator makes no new ones, until none is seen. The error is why
/// the key has to stay: a block is there, or may be, and it can still be asked about.
fn end_blocks(
    planned: &Planned,
    setting: &Value,
    entry: &Entry,
    recipe: &dyn Recipe,
    look: &dyn Look,
    session: &mut Session<'_>,
) -> io::Result<Result<Ended, String>> {
    let was_told = matches!(planned.found, Found::Told { .. });
    let asked = planned.asked(entry, recipe, false);
    let untold = |why: String| {
        Ok(Err(format!(
            "whether a block is left cannot be told: {why}"
        )))
    };
    let mut end = || -> io::Result<Result<(), String>> {
        let text = format!(
            "Ending the blocks on {}, which can take a minute",
            entry.title
        );
        show::wrapped(session.out, "- ", &text)?;
        session.out.flush()?;
        let ended = recipe.end_blocks(setting, look);
        Ok(ended.map_err(|why| format!("a block may be left: {why}")))
    };
    if was_told {
        // Somebody can have come, and the coordinator made a block, since the plan.
        match look_at(look, &asked) {
            Ok(Found::Told { blocks: 1.., .. }) => {
                if let Err(why) = end()? {
                    return Ok(Err(why));
                }
            }
            Ok(Found::Untold(why)) => return untold(why),
            Ok(_) => {}
            Err((_, why)) => return Ok(Err(why)),
        }
    }
    let mut has_tried = false;
    loop {
        // One that the coordinator asked for last shows after a while.
        let left = match recipe.leftover(setting, look, true) {
            Ok(left) => left,
            Err(why) if was_told => return Ok(Err(why)),
            // A key that is no good ends no block, so it is no use to keep it.
            Err(why) => {
                return Ok(Ok(Ended {
                    left: vec![why],
                    last_seen: None,
                }));
            }
        };
        match look_at(look, &asked) {
            Ok(Found::Told {
                blocks: 0,
                is_listed,
                has_someone,
            }) => {
                return Ok(Ok(Ended {
                    left,
                    last_seen: Some((is_listed, has_someone)),
                }));
            }
            Ok(Found::Told { blocks, .. }) if has_tried => {
                return Ok(Err(format!(
                    "hostmux still has {} on {}",
                    count(blocks),
                    entry.title
                )));
            }
            Ok(Found::Told { .. }) => {
                if let Err(why) = end()? {
                    return Ok(Err(why));
                }
                has_tried = true;
            }
            Ok(Found::Untold(why)) if was_told => return untold(why),
            Ok(Found::Untold(_) | Found::Asks) => {
                // It shows its instances and not who else is there, so nothing is ended.
                return Ok(match recipe.leftover(setting, look, false) {
                    Ok(blocks) if !blocks.is_empty() => Err(blocks.join(" ")),
                    _ => Ok(Ended {
                        left,
                        last_seen: None,
                    }),
                });
            }
            Err((_, why)) => return Ok(Err(why)),
        }
    }
}
