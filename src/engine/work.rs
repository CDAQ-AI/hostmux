//! The directory in which a program that takes long runs, and what may be shown of its output.

#[cfg(test)]
mod tests;

use super::host::{Act, Found, HostError, Look};
use super::record::DIRECTORY;
use crate::machine::long::{RUNNING, began};

/// The directory. It is root's alone, as the record's is, which it is in.
pub const WORK: &str = "/var/lib/hostmux-setup/work";

/// Makes the directory anew.
pub(super) fn begin(act: &dyn Act) -> Result<(), HostError> {
    if let Some(number) = still_runs(act.as_look())? {
        return Err(HostError(says_it_runs(&number)));
    }
    if act.find(DIRECTORY)? == Found::Nothing {
        act.make_directory(DIRECTORY, 0o700, 0, 0)?;
    }
    if act.about(WORK)?.is_some() {
        act.clear_work()?;
    }
    act.make_directory(WORK, 0o700, 0, 0)
}

/// Takes the directory away, unless something of an earlier run still runs in it. What is left
/// there is of no use, and the next run takes it away.
pub fn end(act: &dyn Act) {
    let is_there = act.about(WORK).is_ok_and(|it| it.is_some());
    if let (true, Ok(None)) = (is_there, still_runs(act.as_look())) {
        let _ = act.clear_work();
    }
}

/// The number of the process that an earlier run started there and that goes on. A run that is
/// ended does not take it with it.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn still_runs(look: &dyn Look) -> Result<Option<String>, HostError> {
    let Found::File(file) = look.find(&format!("{WORK}/{RUNNING}"))? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&file.bytes).into_owned();
    let mut words = text.split_ascii_whitespace();
    let (Some(number), Some(at)) = (words.next(), words.next()) else {
        return Ok(None);
    };
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    // Another process can have its number by now, and began at another time.
    Ok(match look.find(&format!("/proc/{number}/stat"))? {
        Found::File(stat) => {
            let stat = String::from_utf8_lossy(&stat.bytes).into_owned();
            (began(&stat) == Some(at)).then(|| number.to_owned())
        }
        _ => None,
    })
}

/// What the host is told of it.
#[must_use]
pub fn says_it_runs(number: &str) -> String {
    format!(
        "an installer that an earlier run started still runs, as process {number}. Wait for its \
         end, which `ps -p {number}` shows, and run this again"
    )
}

/// The shortest word that can be a key by its look.
const SHORTEST: usize = 24;

/// A line of somebody else's output without what may be a secret: the one that is known, any long
/// word of letters and digits mixed, and what stands before the `@` of an address.
pub(super) fn without_secrets(line: &str, known: Option<&str>) -> String {
    const HIDDEN: &str = "(hidden)";
    let line = match known {
        Some(known) => line.replace(known, HIDDEN),
        None => line.to_owned(),
    };
    let words = line.split_whitespace().map(|word| {
        if let Some((scheme, rest)) = word.split_once("://") {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            if let Some((_, host)) = host.rsplit_once('@') {
                return format!("{scheme}://{HIDDEN}@{host}{path}");
            }
        }
        let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let mut shown = String::new();
        let mut rest = word;
        while !rest.is_empty() {
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            let (part, after) = rest.split_at(end);
            let is_mixed = part.contains(|c: char| c.is_ascii_digit())
                && part.contains(|c: char| c.is_ascii_alphabetic());
            shown.push_str(match part.len() >= SHORTEST && is_mixed {
                true => HIDDEN,
                false => part,
            });
            let next = after.chars().next().map_or(0, char::len_utf8);
            shown.push_str(&after[..next]);
            rest = &after[next..];
        }
        shown
    });
    words.collect::<Vec<_>>().join(" ")
}
