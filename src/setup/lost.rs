//! `repair --lost-holds`: a new file of holds for a coordinator whose own is gone or damaged.
//!
//! The file says who has each GPU, and no other place does for a marketplace whose agent asks.
//! So nothing is made up for by itself: the host reads what is still known and what is not,
//! and says yes to that. Nothing says it in advance.

use std::io::{self, Write};

use super::repair::{coordinator, seen};
use super::{attention, exit_of, failed, lock, says_yes, show, to_change};
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock};
use crate::coordinator::book::{self, Proof, Salvage, salvage};
use crate::digest::sha256;
use crate::engine::Probe;
use crate::engine::change::{Change, Miss, stays_up, write_holds};
use crate::engine::host::{Act, FileAt, Found, HostError, Look, user};
use crate::engine::record::Record;
use crate::names::{Marketplace, REHEARSAL_HOLDER};
use crate::recipe::Kit;
use crate::recipe::machine::{self, NAME};
use crate::recipe::unread;
use crate::service::{self, Named};
use crate::text::printable;

/// What stands where the coordinator's file of holds was.
#[derive(Clone, PartialEq, Eq)]
enum Lost {
    Gone,
    /// The file, and why it cannot be used.
    Damaged(FileAt, String),
}

/// Everything that was read before the host is asked.
struct Findings {
    lost: Lost,
    known: Salvage,
    /// What a new coordinator is given.
    book: Vec<u8>,
    /// Whose it is.
    owner: (u32, u32),
    /// Why no coordinator would come up even then.
    in_the_way: Option<String>,
}

/// Shows what is known, and begins with a new file after a typed yes.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub(super) fn recover(is_dry_run: bool, kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    if is_dry_run {
        let look = session.hosts.look();
        return Ok(match find(&*look, kit, clock, session)? {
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
    let act = &*act;
    let found = match find(act.as_look(), kit, clock, session)? {
        Ok(found) => found,
        Err(exit) => return Ok(exit),
    };
    if !session.person.is_there() {
        let why = "nobody is at a terminal to say yes to this, and nothing else can say it";
        return attention(session, why);
    }
    writeln!(session.out)?;
    if !says_yes(session, "Go on without what is lost?")? {
        return attention(session, "there was no yes");
    }

    // From here on the machine is changed.
    let _lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "a setup, repair or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    let is_the_same = match state(act.as_look()) {
        Ok(State::Lost(lost)) => lost == found.lost,
        Ok(_) => false,
        Err(error) => return failed(session, &error.0),
    };
    if !is_the_same {
        let why = "the file changed meanwhile. Run this again to see what is known now";
        return attention(session, why);
    }
    writeln!(session.out)?;
    let done = begin_anew(act, clock, &found, session.out);
    let aside = match &found.lost {
        Lost::Damaged(file, _) => format!(" The damaged file is kept as {}.", beside(file)),
        Lost::Gone => String::new(),
    };
    match (done, found.in_the_way) {
        (Ok(()), None) => {
            let rehearse = match found.known.lost.contains("sharing") {
                true => " `sudo hostmux verify --rehearse` shows whether sharing works here.",
                false => "",
            };
            let text = format!(
                "The coordinator runs, with the holds that are named above.{aside} `hostmux status` \
                 says who has each GPU. A hold that is over goes with `hostmux release`.{rehearse}"
            );
            show::wrapped(session.out, "", &text)?;
            Ok(Exit::Ok)
        }
        (Ok(()), Some(why)) => {
            show::wrapped(session.out, "", &format!("The new file is there.{aside}"))?;
            writeln!(
                session.err,
                "hostmux: the coordinator does not run yet, because {why}."
            )?;
            Ok(Exit::Attention)
        }
        (
            Err(Failure {
                why,
                stands,
                is_kept,
            }),
            _,
        ) => {
            let aside = if is_kept { &*aside } else { "" };
            writeln!(session.err, "hostmux: {why}. {stands}.{aside}")?;
            Ok(Exit::Failed)
        }
    }
}

enum State {
    /// It is there and can be used.
    Whole,
    Lost(Lost),
    /// Something else is in its place, a newer hostmux wrote it, or it cannot be read.
    InTheWay(String),
}

fn state(look: &dyn Look) -> Result<State, HostError> {
    let at = Change::Holds.place();
    let directory = look.find(service::STATE_DIRECTORY);
    let directory =
        directory.map_err(|error| HostError(format!("{}: {error}", service::STATE_DIRECTORY)))?;
    if !matches!(directory, Found::Directory { .. } | Found::Nothing) {
        return Ok(State::InTheWay(format!(
            "{} is no directory itself, a link for example. Put a directory there with \
             everything that it leads to, and run this again",
            service::STATE_DIRECTORY
        )));
    }
    let found = match look.find(&at) {
        Ok(found) => found,
        Err(error) => return Ok(State::InTheWay(unread(&at, &error))),
    };
    Ok(match found {
        Found::Nothing => State::Lost(Lost::Gone),
        Found::File(file) => match book::read_book(&file.bytes) {
            Ok(_) => State::Whole,
            Err(why) if book::is_newer(&file.bytes) => State::InTheWay(format!(
                "{at}: {why}. It is not damaged: run the hostmux that wrote it"
            )),
            Err(why) => State::Lost(Lost::Damaged(file, why)),
        },
        _ => State::InTheWay(format!(
            "{at} is no plain file. Look what is there, move it away, and run this again"
        )),
    })
}

/// Reads everything that still says who has a GPU, and shows it with what cannot be known.
fn find(
    look: &dyn Look,
    kit: &Kit,
    clock: &dyn Clock,
    session: &mut Session<'_>,
) -> io::Result<Result<Findings, Exit>> {
    if !look.is_root() {
        return attention(session, "this needs root. Run it with `sudo`").map(Err);
    }
    let record = match Record::read(look) {
        Ok(record) => record,
        Err(error) => return failed(session, &error.to_string()).map(Err),
    };
    // Another build could read less of the file than the one that wrote it.
    if let Probe::Blocked(why) | Probe::Unknown(why) = machine::program(look) {
        return attention(session, &why).map(Err);
    }
    let lost = match state(look) {
        Ok(State::Lost(lost)) => lost,
        Ok(State::Whole) => {
            let text = format!("{} is there and can be used.", Change::Holds.place());
            show::wrapped(session.out, "", &text)?;
            let standing = coordinator(kit, look, &record, &seen(look, &record), session)?;
            return Ok(Err(exit_of(standing)));
        }
        Ok(State::InTheWay(why)) => return attention(session, &why).map(Err),
        Err(error) => return failed(session, &error.0).map(Err),
    };
    let is_set_up = match machine::has_run(look, &record) {
        // An uninstall leaves the file, and setup stops at a damaged one.
        Ok(is_set_up) if is_set_up || lost != Lost::Gone => is_set_up,
        Ok(_) => {
            let why = "no coordinator was set up on this machine. `hostmux setup` does it";
            return attention(session, why).map(Err);
        }
        Err(error) => return failed(session, &error.0).map(Err),
    };
    let is_active = match look.service(NAME) {
        Ok(service) => service.is_active,
        Err(error) => return failed(session, &error.0).map(Err),
    };
    // One that ends again and again is found running now and then. Only that is one that has
    // nothing in memory: one that could not be looked at may run.
    let has_ended = match is_active.then(|| stays_up(look, clock, NAME)) {
        None | Some(Err(Miss::Failed(_) | Miss::NotBegun(_))) => true,
        Some(Ok(())) => false,
        Some(Err(Miss::Unseen(error))) => {
            let why = format!(
                "{error}. If it runs, it has every hold in memory, so nothing is done without \
                 knowing. Run this again once systemd answers"
            );
            return failed(session, &why).map(Err);
        }
    };
    if !has_ended {
        let why = "the coordinator runs and has every hold in memory, so nothing is lost yet. Leave \
                   it running: it writes the file again when a hold begins or ends. If you have to \
                   go on without it, wait until no marketplace has a renter on this machine, stop \
                   it with `systemctl stop hostmux`, and run this again";
        return attention(session, why).map(Err);
    }
    // At a start systemd gives its directory to the user that there is by then.
    let owner = match (user(look, NAME), &lost) {
        (Ok(Some(user)), _) => (user.uid, user.gid),
        (Ok(None), Lost::Damaged(file, _)) => (file.uid, file.gid),
        (Ok(None), Lost::Gone) => {
            let why = "the user hostmux, whose file it is, is not there. `hostmux repair` makes it";
            return attention(session, why).map(Err);
        }
        (Err(error), _) => return failed(session, &error.0).map(Err),
    };

    let entries = match entries(look, &record) {
        Ok(entries) => entries,
        Err(error) => return failed(session, &error.0).map(Err),
    };
    let mut known = match &lost {
        Lost::Damaged(file, _) => salvage(&file.bytes),
        Lost::Gone => Salvage::default(),
    };
    let names = entries.iter().map(|it| it.name.as_str());
    let names = names.chain([REHEARSAL_HOLDER]);
    let names = names.filter_map(|name| Marketplace::try_from(name).ok());
    if let Err(why) = known.count_from(clock.now(), names) {
        return attention(session, &why).map(Err);
    }
    if let Lost::Damaged(file, _) = &lost {
        if let Err(why) = is_kept_already(look, file) {
            return attention(session, &why.0).map(Err);
        }
    }
    let found = Findings {
        in_the_way: match is_set_up {
            true => kit.comes_up(look, &[&Change::Holds]).err().map(|why| {
                format!(
                    "it would not come up: {why}. After that, `systemctl start {NAME}` starts it"
                )
            }),
            false => Some("it is not set up any more. `hostmux setup` does that".to_owned()),
        },
        book: book::written(&known.book),
        lost,
        known,
        owner,
    };
    show_all(&found, &entries, look, kit, session.out)?;
    Ok(Ok(found))
}

/// The marketplaces that the coordinator knew, by its settings or by what setup wrote there.
fn entries(look: &dyn Look, record: &Record) -> Result<Vec<Named>, HostError> {
    let settings = service::SETTINGS;
    let now = look.find(settings);
    let now = match now.map_err(|error| HostError(format!("{settings}: {error}")))? {
        Found::File(file) => service::entries(&file.bytes).ok(),
        _ => None,
    };
    let written = record.last_text(service::SETTINGS);
    let mut entries = now.unwrap_or_default();
    let written = written.and_then(|(text, _)| service::entries(text.as_bytes()).ok());
    for it in written.unwrap_or_default() {
        if !entries.iter().any(|now| now.name == it.name) {
            entries.push(it);
        }
    }
    Ok(entries)
}

fn show_all(
    found: &Findings,
    entries: &[Named],
    look: &dyn Look,
    kit: &Kit,
    out: &mut dyn Write,
) -> io::Result<()> {
    let at = Change::Holds.place();
    let item = |out: &mut dyn Write, text: &str| show::wrapped(out, "  - ", text);
    let head = match &found.lost {
        Lost::Gone => format!("{at}, which said who has each GPU, is gone."),
        Lost::Damaged(_, why) => {
            format!("{at}, which said who has each GPU, is damaged: {why}.")
        }
    };
    show::wrapped(&mut *out, "", &head)?;

    if let Lost::Damaged(..) = found.lost {
        writeln!(out, "\nWhat the damaged file still says:")?;
        for hold in &found.known.book.holds {
            let gpus: Vec<&str> = hold.gpus.iter().map(|gpu| gpu.as_str()).collect();
            let (name, gpus, since) = (&hold.marketplace, gpus.join(" and "), hold.since);
            let text = match hold.kind {
                book::Kind::Standing => {
                    format!("{gpus} is kept for {name} since {since}. It stays so")
                }
                _ => format!("{name} has {gpus} since {since}. This hold stays"),
            };
            item(out, &format!("{text}."))?;
        }
        for part in &found.known.partly {
            let text = format!("A hold that cannot be read whole, and is lost: {part}.");
            item(out, &text)?;
        }
        for part in &found.known.unfinished {
            let text = format!(
                "A hold that was still being made: {part}. The marketplace's agent was not told \
                 that it had the GPUs, so it is dropped."
            );
            item(out, &text)?;
        }
        if !found.known.is_whole {
            item(
                out,
                "It cannot be read to its end. More holds may have been in it.",
            )?;
        }
        if found.known.book.holds.is_empty() && found.known.partly.is_empty() {
            item(out, "No hold.")?;
        }
        if found.known.book.sharing.state == Proof::Failed {
            item(
                out,
                "Sharing failed here. That stays: every hold is refused until `sudo hostmux verify \
                 --rehearse` has passed.",
            )?;
        }
    }
    if !found.known.lost.is_empty() {
        writeln!(out, "\nWhat else is lost:")?;
        for part in &found.known.lost {
            item(
                out,
                match *part {
                    "sharing" => {
                        "Whether sharing works here. If a rehearsal had failed, every hold was \
                         refused. The new file does not know that, so holds are given again. Once \
                         the coordinator runs, `sudo hostmux verify --rehearse` finds it out."
                    }
                    "rentals" => {
                        "Which renters the coordinator last saw on the marketplaces that it can \
                         ask. It asks them again. Of one that does not answer, it knows no renter \
                         until it does."
                    }
                    _ => {
                        "Which steps of setup no longer hold. The coordinator looks at them again, \
                         and until two looks have found such a step, holds are given as if it held."
                    }
                },
            )?;
        }
    }

    writeln!(out, "\nWhat runs on the GPUs now:")?;
    match look.on_gpus() {
        Ok((reading, containers)) => {
            for gpu in &reading.gpus {
                let with = containers.iter().filter(|it| it.gpus.contains(&gpu.id));
                let mut there: Vec<String> = with
                    .map(|it| format!("the container {}", printable(&it.name)))
                    .collect();
                if reading.busy.contains(&gpu.id) {
                    there.push("a process that computes on it".to_owned());
                }
                let what = match there.is_empty() {
                    true => "nothing".to_owned(),
                    false => there.join(" and "),
                };
                let text = format!("GPU {} ({}): {what}.", gpu.index, gpu.id.as_str());
                item(out, &text)?;
            }
        }
        Err(error) => item(out, &format!("It cannot be told: {error}."))?,
    }

    let title = |name: &str| {
        let entry = kit.entry(name);
        entry.map_or_else(|| name.to_owned(), |entry| entry.title.clone())
    };
    writeln!(out, "\nWhat the marketplaces say:")?;
    for it in entries.iter().filter(|it| it.is_watched) {
        let recipe = kit.recipe(&it.name);
        let said = recipe.and_then(|recipe| recipe.offers(&it.entry, look));
        let text = match said {
            Some(Ok(offers)) => format!(
                "{} of {} GPUs have a renter there, and hostmux blocks {}. The coordinator sees \
                 these renters by itself.",
                offers.rented + offers.displaceable,
                offers.gpus,
                offers.blocked
            ),
            Some(Err(why)) => format!("it cannot be told: {why}."),
            None => "this build of hostmux cannot ask it.".to_owned(),
        };
        item(out, &format!("{}: {text}", title(&it.name)))?;
    }
    let asking = entries.iter().filter(|it| !it.is_watched);
    let asking: Vec<String> = asking.map(|it| title(&it.name)).collect();
    for name in &asking {
        let text = format!(
            "{name}: hostmux cannot know its renters. {name}'s own agent asks for a GPU, and the \
             answers were in this file alone. Look there whether you have a renter now."
        );
        item(out, &text)?;
    }
    if entries.is_empty() {
        item(
            out,
            "The settings are gone too, so whom to ask cannot be told.",
        )?;
    }

    writeln!(out, "\nWhat happens if you go on:")?;
    if let Lost::Damaged(file, _) = &found.lost {
        item(
            out,
            &format!("The damaged file is kept as {}.", beside(file)),
        )?;
    }
    let holds = match found.known.book.holds.is_empty() {
        true => "with nobody in it",
        false => "with the holds above that stay",
    };
    item(out, &format!("{at} is written anew, {holds}."))?;
    let is_all_there = found.known.is_whole && found.known.partly.is_empty();
    if matches!(found.lost, Lost::Gone) || !is_all_there {
        item(
            out,
            "GPUs that were kept for a marketplace are not kept any more, as far as they are not \
             named above. `hostmux reserve` keeps them again.",
        )?;
    }
    match &found.in_the_way {
        None => item(
            out,
            "The coordinator is started. If it does not stay up, everything is put back as it is \
             now.",
        )?,
        Some(why) => item(
            out,
            &format!("The coordinator is not started, because {why}."),
        )?,
    }
    let whom = match asking.is_empty() {
        true => String::new(),
        false => format!(" That can be any renter of {}.", asking.join(" or ")),
    };
    let text = format!(
        "THE RISK: the coordinator then gives out every GPU whose renter it does not know, and \
         takes its blocks for them away. A renter who is still there would be double-booked.{whom}"
    );
    writeln!(out)?;
    show::wrapped(out, "", &text)
}

/// Where a damaged file is kept. The same file has the same name, so one that is kept
/// already is not kept twice.
fn beside(file: &FileAt) -> String {
    let digest = sha256(&file.bytes);
    format!("{}.damaged-{}", Change::Holds.place(), &digest[..12])
}

/// Whether the damaged file is kept already. The error says that something else has the
/// name of its copy.
fn is_kept_already(look: &dyn Look, file: &FileAt) -> Result<bool, HostError> {
    let aside = beside(file);
    let there = look.find(&aside);
    match there.map_err(|error| HostError(format!("{aside}: {error}")))? {
        Found::Nothing => Ok(false),
        Found::File(there) if there.bytes == file.bytes => Ok(true),
        _ => Err(HostError(format!(
            "the damaged file is to be kept as {aside}, and something else has that name. Move it \
             away, and run this again"
        ))),
    }
}

struct Failure {
    why: String,
    /// How the file and the service are now.
    stands: String,
    /// The damaged file is kept beside its place.
    is_kept: bool,
}

/// Said if nothing is different.
const AS_BEFORE: &str = "The file and the service are as before";

/// Keeps the damaged file, writes the new one and starts the coordinator, or puts things
/// back.
fn begin_anew(
    act: &dyn Act,
    clock: &dyn Clock,
    found: &Findings,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let mut tell = |text: &str| {
        let _ = writeln!(out, "- {text}");
        let _ = out.flush();
    };
    let is_free = match &found.lost {
        Lost::Damaged(file, _) => is_kept_already(act.as_look(), file).map(drop),
        Lost::Gone => Ok(()),
    };
    let was = is_free.and_then(|()| act.service(NAME));
    let was = was.map_err(|error| Failure {
        why: error.0,
        stands: AS_BEFORE.to_owned(),
        is_kept: false,
    })?;
    let has_tried = was.is_active || was.is_changing;
    let (mut is_kept, mut is_written) = (false, false);
    let result = (|| {
        if has_tried {
            tell("Stopping the service, which systemd starts again and again");
            act.run(NAME, false)?;
        }
        // Until it had stopped, it could still write down whom it knew.
        let is_the_same = match state(act.as_look())? {
            State::Lost(lost) => lost == found.lost,
            State::Whole => false,
            State::InTheWay(why) => return Err(HostError(why).into()),
        };
        if !is_the_same {
            let why = "the file changed before the service had stopped, so nothing was written. \
                       Run this again to see what is known now";
            return Err(HostError(why.to_owned()).into());
        }
        if let Lost::Damaged(file, _) = &found.lost {
            let aside = beside(file);
            if !is_kept_already(act.as_look(), file)? {
                tell(&format!("Keeping the damaged file as {aside}"));
                act.write(&aside, file)?;
            }
            is_kept = true;
        }
        tell("Writing the new file");
        is_written = true;
        write_holds(act, found.book.clone(), found.owner.0, found.owner.1)?;
        if found.in_the_way.is_none() {
            tell("Starting the coordinator, and looking whether it stays up");
            act.run(NAME, true)?;
            stays_up(act.as_look(), clock, NAME)?;
        }
        Ok(())
    })();
    result.map_err(|miss| Failure {
        stands: match &miss {
            Miss::Failed(_) | Miss::NotBegun(_) => put_back(act, found, has_tried, is_written),
            // It may work, and have given somebody a GPU by now.
            Miss::Unseen(_) => "The new file is there and the coordinator was started. Both were \
                                left so, because it may work. `hostmux status` says whether it \
                                does"
                .to_owned(),
        },
        why: miss.why(),
        is_kept,
    })
}

/// Puts the file, if a new one was written, and the service back as they were, and says what
/// is as it was and what is not.
fn put_back(act: &dyn Act, found: &Findings, has_tried: bool, is_written: bool) -> String {
    let at = Change::Holds.place();
    if is_written {
        let stopped = act
            .service(NAME)
            .and_then(|is| match is.is_active || is.is_changing {
                true => act.run(NAME, false),
                false => Ok(()),
            });
        if let Err(error) = stopped {
            return format!(
                "Nothing was put back, because the service could not be stopped: {error}. The new \
                 file is at {at}, if it was written by then"
            );
        }
        let put = match act.find(&at) {
            Ok(Found::File(file)) if found.may_go(&file) => match &found.lost {
                Lost::Damaged(old, _) => act.write(&at, old),
                Lost::Gone => act.remove_file(&at),
            },
            Ok(Found::File(file)) if matches!(&found.lost, Lost::Damaged(old, _) if *old == file) => {
                Ok(())
            }
            Ok(Found::Nothing) if found.lost == Lost::Gone => Ok(()),
            Ok(_) => {
                return format!(
                    "{at} stays as it is now: the coordinator has granted a hold since. Look at \
                     `journalctl -u {NAME}`, and start it with `systemctl start {NAME}`"
                );
            }
            Err(error) => Err(error),
        };
        if let Err(error) = put {
            return format!(
                "{at} could not be put back as it was: {error}. Look what is there. The service was \
                 stopped and not started again"
            );
        }
    }
    match has_tried.then(|| act.run(NAME, true)) {
        None | Some(Ok(())) => AS_BEFORE.to_owned(),
        Some(Err(error)) => format!(
            "The file is as before, and the service is not: systemd was starting it again and \
             again, and now does not: {error}. Run this again, which says what to do"
        ),
    }
}

impl Findings {
    /// Whether this file has no hold that the new one did not begin with.
    fn may_go(&self, file: &FileAt) -> bool {
        let known = &self.known.book.holds;
        let now = book::read_book(&file.bytes);
        now.is_ok_and(|now| {
            now.holds
                .iter()
                .all(|hold| known.iter().any(|it| it.id == hold.id))
        })
    }
}
