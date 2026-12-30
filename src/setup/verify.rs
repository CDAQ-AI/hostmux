//! `verify`: whether the machine can be rented on each marketplace now. Setup says
//! the same at its end.

use std::io::{self, Write};

use serde::Serialize;

use super::rehearsal::{End, MEANWHILE, Rehearsal, WAY_OUT, rehearse};
use super::repair::does_not_run;
use super::{Options, book_of, exit_of, options, show, to_change, usage};
use crate::VERSION;
use crate::cli::{Exit, Session};
use crate::clock::SystemClock;
use crate::coordinator::book::{Evidence, Kind, Proof, Sharing};
use crate::engine::host::{Found, Look};
use crate::recipe::machine::NAME;
use crate::recipe::{Answer, Choices, Kit, Standing, Wait};
use crate::secret::keep_out_of_dumps;
use crate::service;

/// The whole answer, for a program.
#[derive(Serialize)]
struct Document<'a> {
    format: u32,
    hostmux: &'a str,
    status: Standing,
    /// Why nothing could be asked, if so.
    problem: Option<&'a str>,
    /// Whether the coordinator runs. `null` if it cannot be told.
    coordinator_runs: Option<bool>,
    marketplaces: &'a [Answer],
    /// Whether sharing was shown to work. `null` if it cannot be told.
    sharing: Option<Sharing>,
    /// A rehearsal that was cut off left its hold. `null` if it cannot be told.
    rehearsal_left_a_hold: Option<bool>,
    /// The rehearsal, if one was asked for.
    rehearsal: Option<&'a Rehearsal>,
}

/// `hostmux verify`: asks each marketplace that the coordinator knows. It changes
/// nothing, but for `--rehearse`, which takes a GPU and gives it back.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn verify(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It reads the coordinator's keys.
    keep_out_of_dumps()?;
    let known = ["--json", "--rehearse"];
    let Some(Options {
        json,
        rehearse: is_asked,
        ..
    }) = options(args, &known)
    else {
        return usage(session, "verify");
    };
    let rehearsal = match is_asked {
        false => None,
        true => {
            let act = match to_change(session)? {
                Ok(act) => act,
                Err(exit) => return Ok(exit),
            };
            let clock = SystemClock::default();
            let clock = session.clock.unwrap_or(&clock);
            // A program reads the output, and a person has to see how far it is.
            let out: &mut dyn Write = match json {
                true => session.err,
                false => session.out,
            };
            let mut tell = |text: &str| {
                let _ = show::wrapped(out, "- ", &format!("{text}."));
                let _ = out.flush();
            };
            Some(rehearse(kit, &*act, clock, false, &mut tell))
        }
    };
    let look = session.hosts.look();
    let entries = match look.find(service::SETTINGS) {
        Ok(Found::Nothing) => Ok(Vec::new()),
        Ok(Found::File(file)) => {
            let entries = service::entries(&file.bytes);
            entries.map_err(|why| (Standing::NeedsAttention, why))
        }
        Ok(_) => Err((Standing::NeedsAttention, "it is no plain file".to_owned())),
        Err(error) => Err((Standing::Failed, error.0)),
    };
    let (answers, problem) = match entries {
        Ok(entries) if entries.is_empty() => {
            let why = "no marketplace is connected. `hostmux setup` connects one";
            (Vec::new(), Some((Standing::NeedsAttention, why.to_owned())))
        }
        Ok(entries) => {
            let answers = entries.iter().map(|it| {
                let recipe = kit.recipe(&it.name);
                let answer = recipe.and_then(|recipe| recipe.verify(&it.entry, &*look));
                answer.unwrap_or_else(|| cannot_ask(kit, &it.name))
            });
            (answers.collect(), None)
        }
        Err((standing, why)) => {
            let hint = match look.is_root() {
                true => "",
                false => ". Run this with `sudo`",
            };
            let why = format!("{} cannot be used: {why}{hint}", service::SETTINGS);
            (Vec::new(), Some((standing, why)))
        }
    };
    let service = look.service(NAME).ok();
    let runs = service.map(|service| service.is_active);
    let own = match runs {
        Some(true) => Standing::Ready,
        Some(false) => Standing::NeedsAttention,
        None => Standing::Failed,
    };
    // What cannot be told counts for more than what has to be done.
    let all = answers.iter().map(|answer| answer.state);
    let all = all.chain(problem.as_ref().map(|it| it.0));
    let book = book_of(&*look).ok();
    let sharing = book.as_ref().map(|book| book.sharing);
    let is_left = book.as_ref().map(|book| {
        let mut holds = book.holds.iter();
        holds.any(|hold| hold.kind == Kind::Rehearsal)
    });
    let has_failed = sharing.is_some_and(|sharing| sharing.state == Proof::Failed);
    let to_do = (has_failed || is_left == Some(true)).then_some(Standing::NeedsAttention);
    let all = all.chain(rehearsal.as_ref().map(|it| it.state.standing()));
    let status = all.chain(to_do).chain([own]).max().unwrap_or(own);
    if json {
        let document = Document {
            format: 1,
            hostmux: VERSION,
            status,
            problem: problem.as_ref().map(|it| it.1.as_str()),
            coordinator_runs: runs,
            marketplaces: &answers,
            sharing,
            rehearsal_left_a_hold: is_left,
            rehearsal: rehearsal.as_ref(),
        };
        writeln!(session.out, "{}", serde_json::to_string(&document)?)?;
        return Ok(exit_of(status));
    }
    if let Some(rehearsal) = &rehearsal {
        told(session.out, rehearsal)?;
    }
    writeln!(session.out, "hostmux {VERSION}")?;
    write(session.out, &answers)?;
    if let Some(sharing) = sharing {
        writeln!(session.out)?;
        show::wrapped(session.out, "", &in_words(sharing))?;
    }
    if is_left == Some(true) {
        let text = format!(
            "hostmux: a rehearsal that was cut off, or that runs now, holds a GPU. {MEANWHILE}. If \
             none runs: {WAY_OUT}."
        );
        show::wrapped(session.err, "", &text)?;
    }
    if let Some((_, why)) = &problem {
        writeln!(session.err, "hostmux: {why}.")?;
    }
    match runs {
        Some(true) => {}
        Some(false) if service.is_some_and(|service| service.is_changing) => {
            let text = format!("{}.", does_not_run(kit, &*look, true));
            show::wrapped(session.err, "hostmux: ", &text)?;
        }
        Some(false) => writeln!(
            session.err,
            "hostmux: the coordinator does not run, so no GPU is protected from a double booking. \
             `journalctl -u {NAME}` says why it ended."
        )?,
        None => writeln!(
            session.err,
            "hostmux: whether the coordinator runs cannot be told."
        )?,
    }
    Ok(exit_of(status))
}

/// How a rehearsal went, for the host.
pub(super) fn told(out: &mut dyn Write, rehearsal: &Rehearsal) -> io::Result<()> {
    for text in of_rehearsal(rehearsal) {
        show::wrapped(out, "", &text)?;
    }
    writeln!(out)
}

/// The same as sentences.
pub(super) fn of_rehearsal(rehearsal: &Rehearsal) -> Vec<String> {
    let how = match rehearsal.state {
        End::Passed => "The rehearsal passed",
        End::Deferred => "The rehearsal is deferred",
        End::Failed => "THE REHEARSAL FAILED",
        End::Unclear => "How the rehearsal went cannot be told",
    };
    let mut said = vec![format!("{how}: {}.", rehearsal.says)];
    if rehearsal.state == End::Failed {
        let text = "From now on the coordinator refuses every marketplace's agent a GPU, until a \
                    rehearsal passes: `sudo hostmux verify --rehearse`. It goes on blocking GPUs \
                    for renters of the marketplaces that it watches.";
        said.push(text.to_owned());
    }
    said
}

pub(super) fn in_words(sharing: Sharing) -> String {
    let since = sharing.since.map(|at| format!(", at {at}"));
    let since = since.unwrap_or_default();
    match sharing.state {
        Proof::Proven if sharing.shown_by == Some(Evidence::Hold) => format!(
            "Sharing: a hold was granted and ended well{since}. Whether the marketplaces stopped \
             offering its GPU meanwhile, nobody looked. `sudo hostmux verify --rehearse` does."
        ),
        Proof::Proven => format!("Sharing: shown to work{since}."),
        Proof::NotYetProven => "Sharing: not shown to work yet. Holds are granted, and each \
                                confirms its own blocks. `sudo hostmux verify --rehearse` shows it."
            .to_owned(),
        Proof::Failed => format!(
            "Sharing: a rehearsal failed{since}. No marketplace's agent gets a GPU until one \
             passes: `sudo hostmux verify --rehearse`."
        ),
    }
}

fn cannot_ask(kit: &Kit, name: &str) -> Answer {
    let entry = kit.entry(name);
    let title = entry.map_or_else(|| name.to_owned(), |entry| entry.title.clone());
    Answer {
        name: name.to_owned(),
        state: Standing::NotInThisBuild,
        says: format!("This build of hostmux cannot ask {title}"),
        title,
        listed: None,
        terms: Vec::new(),
        waits: Vec::new(),
        notes: Vec::new(),
    }
}

/// What the host reads at the end of a setup, for each marketplace that it
/// connected.
pub(super) fn summary(
    kit: &Kit,
    choices: &Choices,
    look: &dyn Look,
    out: &mut dyn Write,
) -> io::Result<Vec<Answer>> {
    let Ok(Found::File(settings)) = look.find(service::SETTINGS) else {
        return Ok(Vec::new());
    };
    let entries = service::entries(&settings.bytes).unwrap_or_default();
    let chosen = entries
        .iter()
        .filter(|it| choices.chosen.contains_key(&it.name));
    let answers = chosen.filter_map(|it| kit.recipe(&it.name)?.verify(&it.entry, look));
    let answers: Vec<Answer> = answers.collect();
    write(out, &answers)?;
    Ok(answers)
}

fn write(out: &mut dyn Write, answers: &[Answer]) -> io::Result<()> {
    for answer in answers {
        writeln!(out, "\n{}", answer.title)?;
        show::wrapped(out, "  ", &format!("{}.", answer.says))?;
        for term in &answer.terms {
            let text = format!(
                "{} = {}: {}. From: {}",
                term.field, term.value, term.says, term.from
            );
            show::wrapped(out, "  - ", &text)?;
        }
        for Wait { what, who } in &answer.waits {
            let whose = match who.as_str() {
                "you" => "Your move",
                who => &format!("{who}'s move"),
            };
            show::wrapped(out, "  ", &format!("{whose}: {what}."))?;
        }
        for note in &answer.notes {
            show::wrapped(out, "  ", &format!("{note}."))?;
        }
    }
    Ok(())
}
