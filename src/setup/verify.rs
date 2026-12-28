//! `verify`: whether the machine can be rented on each marketplace now. Setup says
//! the same at its end.

use std::io::{self, Write};

use serde::Serialize;

use super::{Options, exit_of, options, show, usage};
use crate::VERSION;
use crate::cli::{Exit, Session};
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
}

/// `hostmux verify`: asks each marketplace that the coordinator knows. It changes
/// nothing.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn verify(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It reads the coordinator's keys.
    keep_out_of_dumps()?;
    let Some(Options { json, .. }) = options(args, &["--json"]) else {
        return usage(session, "verify");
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
    let runs = look.service(NAME).ok().map(|service| service.is_active);
    let own = match runs {
        Some(true) => Standing::Ready,
        Some(false) => Standing::NeedsAttention,
        None => Standing::Failed,
    };
    // What cannot be told counts for more than what has to be done.
    let all = answers.iter().map(|answer| answer.state);
    let all = all.chain(problem.as_ref().map(|it| it.0));
    let status = all.chain([own]).max().unwrap_or(own);
    if json {
        let document = Document {
            format: 1,
            hostmux: VERSION,
            status,
            problem: problem.as_ref().map(|it| it.1.as_str()),
            coordinator_runs: runs,
            marketplaces: &answers,
        };
        writeln!(session.out, "{}", serde_json::to_string(&document)?)?;
        return Ok(exit_of(status));
    }
    writeln!(session.out, "hostmux {VERSION}")?;
    write(session.out, &answers)?;
    if let Some((_, why)) = &problem {
        writeln!(session.err, "hostmux: {why}.")?;
    }
    match runs {
        Some(true) => {}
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
) -> io::Result<()> {
    let Ok(Found::File(settings)) = look.find(service::SETTINGS) else {
        return Ok(());
    };
    let entries = service::entries(&settings.bytes).unwrap_or_default();
    let chosen = entries
        .iter()
        .filter(|it| choices.chosen.contains_key(&it.name));
    let answers = chosen.filter_map(|it| kit.recipe(&it.name)?.verify(&it.entry, look));
    write(out, &answers.collect::<Vec<_>>())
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
