//! The commands of every other day, for the web page.
//!
//! Each one is the command itself, called with the arguments that the host would type. What it
//! prints is kept here for the page to show, and where it asks the person at the terminal, it is
//! given what the person at the page answers. So the plan, the risks, the typed yes and the
//! record are the command's own, and there is nothing here that could change a machine.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::person::Person;
use super::{Hosts, page::Form};
use crate::cli::{Exit, Session};
use crate::clock::Clock;
use crate::coordinator::book::is_hold_id;
use crate::digest::sha256;
use crate::engine::host::Look;
use crate::recipe::{Kit, Priority};
use crate::release::Version;
use crate::{CREDIT, FIRST_SCREEN_CREDIT, VERSION};

/// How often a question that waits looks whether somebody is still there.
const BEAT: Duration = Duration::from_millis(200);

/// What the host can have done from the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Put back what setup did.
    Repair,
    /// Begin with a new file of holds.
    LostHolds,
    /// A listing on a marketplace.
    List(String),
    /// Connect a marketplace.
    Add(String),
    /// Disconnect one.
    Remove(String),
    /// Who keeps a GPU that two want.
    Priority(Priority),
    /// Keep so many GPUs for a marketplace.
    Reserve(String, u16),
    /// Clear a hold.
    Release(String),
    /// Ask each marketplace how the machine stands there.
    Verify,
    /// The same after a rehearsal.
    Rehearse,
    /// Another version, or the newest one.
    Upgrade(Option<Version>),
    /// Undo what setup did.
    Uninstall,
    /// Remove the rental record.
    #[cfg(feature = "usage")]
    UsageClear,
    /// Whether a marketplace is asked what was earned there.
    #[cfg(feature = "usage")]
    Earnings(String, bool),
}

impl Action {
    /// Reads a form of the page. The error is for the host and repeats nothing that was typed.
    ///
    /// # Errors
    ///
    /// Says what is not right, with the field.
    pub fn read(form: &Form, kit: &Kit) -> Result<Self, (&'static str, &'static str)> {
        let given = |name: &str| form.get(name).map(|text| text.trim()).unwrap_or_default();
        let named = || match kit.entry(given("name")) {
            Some(entry) => Ok(entry.name.clone()),
            None => Err(("name", "Choose a marketplace of the list")),
        };
        Ok(match given("what") {
            "repair" => Self::Repair,
            "lost-holds" => Self::LostHolds,
            "list" => Self::List(named()?),
            "add" => Self::Add(named()?),
            "remove" => Self::Remove(named()?),
            "priority" => Self::Priority(match given("priority") {
                "never_displace" => Priority::NeverDisplace,
                "on_demand_first" => Priority::OnDemandFirst,
                _ => return Err(("priority", "Choose one of the two")),
            }),
            "reserve" => {
                let count = given("count");
                let is_number = count.bytes().all(|byte| byte.is_ascii_digit());
                match count.parse() {
                    Ok(count) if is_number => Self::Reserve(named()?, count),
                    _ => return Err(("count", "This has to be a number, and 0 ends it")),
                }
            }
            "release" if is_hold_id(given("hold")) => Self::Release(given("hold").to_owned()),
            "verify" => Self::Verify,
            "rehearse" => Self::Rehearse,
            "upgrade" => match given("version") {
                "" => Self::Upgrade(None),
                text => match Version::read(text) {
                    Some(version) => Self::Upgrade(Some(version)),
                    None => return Err(("version", "This has to be a version, such as 1.2.3")),
                },
            },
            "uninstall" => Self::Uninstall,
            #[cfg(feature = "usage")]
            "usage-clear" => Self::UsageClear,
            #[cfg(feature = "usage")]
            "earnings-on" => Self::Earnings(named()?, true),
            #[cfg(feature = "usage")]
            "earnings-off" => Self::Earnings(named()?, false),
            _ => return Err(("what", "This is nothing that the page can do")),
        })
    }

    /// The words that the host would type after `hostmux`.
    #[must_use]
    pub fn words(&self) -> Vec<String> {
        let words: &[&str] = match self {
            Self::Repair => &["repair"],
            Self::LostHolds => &["repair", "--lost-holds"],
            Self::List(name) => &["list", name],
            Self::Add(name) => &["add", name],
            Self::Remove(name) => &["remove", name],
            Self::Priority(Priority::NeverDisplace) => &["set", "priority", "never_displace"],
            Self::Priority(Priority::OnDemandFirst) => &["set", "priority", "on_demand_first"],
            Self::Reserve(name, count) => &["reserve", name, &count.to_string()],
            Self::Release(hold) => &["release", hold],
            Self::Verify => &["verify"],
            Self::Rehearse => &["verify", "--rehearse"],
            Self::Upgrade(None) => &["upgrade"],
            Self::Upgrade(Some(version)) => &["upgrade", "--to", &version.to_string()],
            Self::Uninstall => &["uninstall"],
            #[cfg(feature = "usage")]
            Self::UsageClear => &["usage", "clear"],
            #[cfg(feature = "usage")]
            Self::Earnings(name, true) => &["usage", "earnings", "on", name],
            #[cfg(feature = "usage")]
            Self::Earnings(name, false) => &["usage", "earnings", "off", name],
        };
        words.iter().map(|&word| word.to_owned()).collect()
    }

    /// The whole command.
    #[must_use]
    pub fn command(&self) -> String {
        format!("hostmux {}", self.words().join(" "))
    }

    fn run(&self, kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
        let words = self.words();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let args = &words[1..];
        match self {
            Self::Repair | Self::LostHolds => super::repair(args, kit, session),
            Self::List(_) => super::list(args, kit, session),
            Self::Add(_) => super::add(args, kit, session),
            Self::Remove(_) => super::remove(args, kit, session),
            Self::Priority(_) => super::set(args, kit, session),
            Self::Reserve(..) => super::reserve(args, kit, session),
            Self::Release(_) => super::release(args, kit, session),
            Self::Verify | Self::Rehearse => super::verify(args, kit, session),
            Self::Upgrade(_) => super::upgrade(args, kit, session),
            Self::Uninstall => super::uninstall(args, kit, session),
            #[cfg(feature = "usage")]
            Self::UsageClear | Self::Earnings(..) => super::renters(args, kit, session),
        }
    }
}

/// How a question is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// With a typed yes, and nothing else goes on.
    Yes,
    /// With a text, which can be empty where the question says so.
    Text,
    /// With a key, which nobody is shown.
    Key,
}

/// A question that waits for the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// How it is answered.
    pub kind: Kind,
    /// The question.
    pub says: String,
    /// Why the last answer was not taken, if this is asked again.
    pub again: Option<String>,
    /// The digest of the command, of all that it has said and of all that was answered. Only the
    /// question that has it is answered.
    pub digest: String,
}

/// A paragraph of what a command said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// What it is.
    pub kind: Paragraph,
    /// How far it is from the left. What is under a line of a list is further.
    pub indent: usize,
    /// Its text, on one line.
    pub text: String,
}

/// What a paragraph is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paragraph {
    /// Text.
    Text,
    /// It stands over a list with numbers.
    Heading,
    /// A line of a list.
    Line,
    /// A line of a list with a number.
    Step(usize),
    /// What a command says on the error stream: why it stopped, or what needs the host.
    Trouble,
    /// That the host said yes, or something else.
    Answer,
}

/// A command that was begun, as it is now.
#[derive(Clone, Debug)]
pub struct Shown {
    /// What it is.
    pub action: Action,
    /// What it said until now.
    pub said: Vec<Said>,
    /// What it waits for. If there is none and no end either, it is at work.
    pub question: Option<Question>,
    /// How it ended.
    pub end: Option<Exit>,
    /// It ended because the host left it, or did not answer.
    pub is_left: bool,
    /// How many questions there were.
    pub asked: usize,
}

/// What cannot be in a text of a command: an answer stands between two of these.
const ANSWERED: char = '\u{6}';

#[derive(Default)]
struct State {
    text: String,
    question: Option<Question>,
    answer: Option<String>,
    was_answered: bool,
    is_left: bool,
    end: Option<Exit>,
    asked: usize,
}

/// One command, between the thread that does it and the pages that show it.
pub struct Talk {
    action: Action,
    /// So that no two have the same digests.
    once: String,
    state: Mutex<State>,
    changed: Condvar,
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why an answer was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotTaken {
    /// The question is another one by now, or there is none.
    Another,
    /// Only a yes goes on.
    NoYes,
    /// It cannot be one line.
    NoLine,
}

impl Talk {
    /// One that has not begun. `once` is never given twice.
    #[must_use]
    pub fn new(action: Action, once: &str) -> Self {
        Self {
            action,
            once: once.to_owned(),
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    /// As it is now.
    #[must_use]
    pub fn shown(&self) -> Shown {
        let state = locked(&self.state);
        // The question itself stands beside it.
        let is_yes = |it: &Question| it.kind == Kind::Yes;
        let text = match state.question.as_ref().is_some_and(is_yes) {
            true => state
                .text
                .rsplit_once('\n')
                .map_or("", |(before, _)| before),
            false => &state.text,
        };
        Shown {
            action: self.action.clone(),
            said: paragraphs(text),
            question: state.question.clone(),
            end: state.end,
            is_left: state.is_left,
            asked: state.asked,
        }
    }

    /// Whether it is at work now. One that waits for an answer is not, and neither is one that
    /// ended.
    #[must_use]
    pub fn is_at_work(&self) -> bool {
        let state = locked(&self.state);
        state.end.is_none() && state.question.is_none()
    }

    /// Waits a moment for a question or the end, so that a page is not shown in between.
    pub fn settles(&self, limit: Duration) {
        let state = locked(&self.state);
        let is_between = |state: &mut State| state.end.is_none() && state.question.is_none();
        drop(self.changed.wait_timeout_while(state, limit, is_between));
    }

    /// Takes the answer to the question with this digest.
    ///
    /// # Errors
    ///
    /// Says why not. The question stays.
    pub fn answer(&self, digest: &str, text: &str) -> Result<(), NotTaken> {
        let mut state = locked(&self.state);
        let Some(question) = state.question.as_ref().filter(|it| it.digest == digest) else {
            return Err(NotTaken::Another);
        };
        if question.kind == Kind::Yes && text.trim() != "yes" {
            return Err(NotTaken::NoYes);
        }
        if text.contains(['\n', '\r']) {
            return Err(NotTaken::NoLine);
        }
        state.question = None;
        state.answer = Some(text.to_owned());
        state.was_answered = true;
        self.changed.notify_all();
        Ok(())
    }

    /// Whether an answer was taken. Without one, a command that asks has changed nothing.
    #[must_use]
    pub fn was_answered(&self) -> bool {
        locked(&self.state).was_answered
    }

    /// Ends it if it waits for the answer to the question with this digest.
    ///
    /// # Errors
    ///
    /// The question is another one by now, or there is none.
    pub fn leave_it(&self, digest: &str) -> Result<(), NotTaken> {
        let state = locked(&self.state);
        if state.question.as_ref().is_none_or(|it| it.digest != digest) {
            return Err(NotTaken::Another);
        }
        self.end_the_question(state);
        Ok(())
    }

    fn end_the_question(&self, mut state: MutexGuard<'_, State>) {
        state.question = None;
        state.is_left = true;
        self.changed.notify_all();
    }

    /// Ends it if it waits for an answer, as if the host had left the terminal. `false` if it is
    /// at work, which nobody cuts off.
    pub fn leave(&self) -> bool {
        let state = locked(&self.state);
        if state.end.is_some() {
            return true;
        }
        if state.question.is_none() {
            return false;
        }
        self.end_the_question(state);
        true
    }

    fn says(&self, text: &str) {
        locked(&self.state).text.push_str(text);
    }

    /// Does the command. `is_alone` says that nobody uses the page any more, so that a question
    /// is not left open for ever.
    pub fn go(
        &self,
        kit: &Kit,
        hosts: &dyn Hosts,
        clock: Option<&dyn Clock>,
        is_alone: &dyn Fn() -> bool,
    ) {
        let mut session = Session {
            out: &mut Paper(self),
            err: &mut Paper(self),
            person: &mut AtThePage {
                talk: self,
                is_alone,
            },
            hosts,
            clock,
        };
        // What is written here is never lost, so it is the other program or a pipe that failed.
        let exit = self.action.run(kit, &mut session).unwrap_or(Exit::Failed);
        locked(&self.state).end = Some(exit);
        self.changed.notify_all();
    }
}

/// What a rehearsal does, in the words that setup offers it with.
#[must_use]
pub fn what_a_rehearsal_is() -> String {
    let does = super::REHEARSAL;
    let does = does.split_once("? ").map_or(does, |(_, does)| does);
    format!(
        "{does} {}. That is some seconds, and can be some minutes. If it is cut off, all of that \
         stays so until `sudo hostmux verify --rehearse` ends it.",
        super::rehearsal::MEANWHILE
    )
}

/// What setup changed on this machine, as `hostmux status --changes` says it.
#[must_use]
pub fn changes(look: &dyn Look) -> Vec<Said> {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    // What is written to memory is never lost.
    let _ = super::status::changes(look, false, &mut out, &mut err);
    out.extend(err);
    paragraphs(&String::from_utf8_lossy(&out))
}

/// Where a command prints.
struct Paper<'a>(&'a Talk);

impl Write for Paper<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.says(&String::from_utf8_lossy(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Who is asked: whoever has the page's session.
struct AtThePage<'a> {
    talk: &'a Talk,
    is_alone: &'a dyn Fn() -> bool,
}

impl AtThePage<'_> {
    fn wait(&self, is_key: bool) -> Option<String> {
        let mut state = locked(&self.talk.state);
        // Whoever left is asked nothing more.
        if state.is_left {
            return None;
        }
        state.asked += 1;
        let whole = format!(
            "{}\n{}\n{}\n{}",
            self.talk.once,
            self.talk.action.command(),
            state.asked,
            state.text
        );
        state.question = Some(question(&state.text, is_key, sha256(whole.as_bytes())));
        self.talk.changed.notify_all();
        loop {
            if let Some(answer) = state.answer.take() {
                // What was typed can be a key in the wrong field, so only a word that is known
                // is shown again.
                let shown = match answer.trim() {
                    _ if is_key => "a key",
                    word @ ("yes" | "no" | "keep" | "change" | "create" | "later" | "simple"
                    | "advanced") => word,
                    "" => "nothing",
                    _ => "an answer",
                };
                let _ = write!(state.text, "{ANSWERED}{shown}{ANSWERED}");
                // At a terminal, the person's own Enter ends the line.
                state.text.push('\n');
                return Some(answer);
            }
            if state.is_left || (self.is_alone)() {
                state.question = None;
                state.is_left = true;
                state.text.push('\n');
                return None;
            }
            let waited = self.talk.changed.wait_timeout(state, BEAT);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Person for AtThePage<'_> {
    fn is_there(&self) -> bool {
        true
    }

    fn is_elsewhere(&self) -> bool {
        true
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        Ok(self.wait(false))
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        Ok(self.wait(true))
    }
}

/// How a terminal is asked for a yes.
const YES: &str = " Type \"yes\" to go on:";
/// How an answer that was not taken is told.
const HAS_TO_BE: &str = "This has to be: ";

/// The question at the end of a text.
fn question(text: &str, is_key: bool, digest: String) -> Question {
    let (before, prompt) = text.rsplit_once('\n').unwrap_or(("", text));
    if let Some(says) = prompt.trim_end().strip_suffix(YES) {
        return Question {
            kind: Kind::Yes,
            says: says.trim().to_owned(),
            again: None,
            digest,
        };
    }
    let mut said = paragraphs(before);
    said.retain(|it| it.kind != Paragraph::Answer);
    let is_rule = |it: &Said| it.text.starts_with(HAS_TO_BE);
    let again = said.last().filter(|it| is_rule(it)).cloned();
    let asked = said.iter().rev().find(|it| !is_rule(it));
    Question {
        kind: match is_key {
            true => Kind::Key,
            false => Kind::Text,
        },
        says: asked.map(|it| it.text.clone()).unwrap_or_default(),
        again: again.map(|it| it.text),
        digest,
    }
}

/// How what is wrong begins.
const TROUBLE: &str = "hostmux: ";

/// How wide a line of a command is. See [`super::show::wrapped`].
const WIDTH: usize = super::show::WIDTH;

/// Text for a terminal as paragraphs: a line goes on with the next one if its first word did not
/// fit any more, and that one starts under its text.
fn paragraphs(text: &str) -> Vec<Said> {
    let mut found: Vec<Said> = Vec::new();
    // Where the last line's text began, and how long the line was.
    let mut last: Option<(usize, usize)> = None;
    for line in text.lines() {
        if let Some((asked, answer)) = line.split_once(ANSWERED) {
            let answer = answer.trim_end_matches(ANSWERED);
            // What was asked on the same line, such as whether to go on.
            let asked = asked.trim();
            let asked = asked.strip_suffix(YES.trim()).unwrap_or(asked).trim();
            if !asked.is_empty() && asked != ">" {
                found.push(Said {
                    kind: Paragraph::Text,
                    indent: 0,
                    text: asked.to_owned(),
                });
            }
            found.push(Said {
                kind: Paragraph::Answer,
                indent: 0,
                text: answer.to_owned(),
            });
            last = None;
            continue;
        }
        let body = line.trim();
        let is_own = body == format!("hostmux {VERSION}")
            || [CREDIT, FIRST_SCREEN_CREDIT, ">"].contains(&body)
            || body.is_empty();
        if is_own {
            last = None;
            continue;
        }
        let length = line.trim_end().chars().count();
        let indent = line.chars().take_while(|c| *c == ' ').count();
        let word = body.split(' ').next().unwrap_or_default().chars().count();
        if let (Some((under, before)), Some(it)) = (last, found.last_mut()) {
            let is_line = body.starts_with("- ") || body.starts_with(TROUBLE);
            if under == indent && !is_line && before + 1 + word > WIDTH {
                it.text.push(' ');
                it.text.push_str(body);
                last = Some((under, length));
                continue;
            }
        }
        let (kind, rest) = kind_of(body);
        let start = body.chars().count() - rest.chars().count();
        found.push(Said {
            kind,
            indent,
            text: rest.to_owned(),
        });
        last = Some((indent + start, length));
    }
    for at in 1..found.len() {
        let is_step = matches!(found[at].kind, Paragraph::Step(_));
        let before = &mut found[at - 1];
        let is_title = before.kind == Paragraph::Text && !before.text.ends_with(['.', ':']);
        if is_step && is_title {
            before.kind = Paragraph::Heading;
        }
    }
    found
}

fn kind_of(body: &str) -> (Paragraph, &str) {
    if let Some(rest) = body.strip_prefix("- ") {
        return (Paragraph::Line, rest);
    }
    if let Some(rest) = body.strip_prefix(TROUBLE) {
        return (Paragraph::Trouble, rest);
    }
    match body.split_once(". ") {
        Some((number, rest)) if !number.is_empty() => match number.parse() {
            Ok(number) => (Paragraph::Step(number), rest),
            Err(_) => (Paragraph::Text, body),
        },
        _ => (Paragraph::Text, body),
    }
}

/// The one command that the page has open. Another one takes its place once it ended or waits
/// only for an answer.
#[derive(Default)]
pub struct Desk(Mutex<Option<Arc<Talk>>>);

impl Desk {
    /// Puts a new command there, which its caller then has done. `None` if one is at work.
    pub fn begin(&self, action: Action, once: &str) -> Option<Arc<Talk>> {
        let mut talk = locked(&self.0);
        if talk.as_ref().is_some_and(|talk| !talk.leave()) {
            return None;
        }
        let new = Arc::new(Talk::new(action, once));
        *talk = Some(new.clone());
        Some(new)
    }

    /// The command that is there.
    #[must_use]
    pub fn talk(&self) -> Option<Arc<Talk>> {
        locked(&self.0).clone()
    }

    /// Whether a command is at work.
    #[must_use]
    pub fn is_at_work(&self) -> bool {
        self.talk().is_some_and(|talk| talk.is_at_work())
    }

    /// Takes a command away that has ended or waits. `false` if it is at work.
    pub fn clear(&self) -> bool {
        let mut talk = locked(&self.0);
        let is_free = talk.as_ref().is_none_or(|talk| talk.leave());
        if is_free {
            *talk = None;
        }
        is_free
    }
}

#[cfg(test)]
mod tests {
    use super::super::show::wrapped;
    use super::*;

    /// What is wrong is never a part of what stands before it, however long that line is, and a
    /// question stays beside its answer.
    #[test]
    fn what_is_wrong_and_what_was_asked_stay_apart() {
        let long = "x".repeat(75);
        let said = paragraphs(&format!("{long}\nhostmux: it failed\n"));
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said[1].kind, Paragraph::Trouble);
        assert_eq!(said[1].text, "it failed");
        let said = paragraphs(&format!(
            "Go on all the same? Type \"yes\" to go on: {ANSWERED}yes{ANSWERED}\n\
             > {ANSWERED}nothing{ANSWERED}\n"
        ));
        let said: Vec<_> = said.iter().map(|it| (it.kind, it.text.as_str())).collect();
        assert_eq!(
            said,
            [
                (Paragraph::Text, "Go on all the same?"),
                (Paragraph::Answer, "yes"),
                (Paragraph::Answer, "nothing"),
            ]
        );
    }

    /// What was printed for a terminal comes back as it was before it was put in lines.
    #[test]
    fn a_text_for_a_terminal_is_read_back() {
        let long = "one two three four five six seven eight nine ten ".repeat(6);
        let long = long.trim();
        let mut out = Vec::new();
        for (start, text) in [
            ("", long),
            ("  - ", long),
            ("  - ", "short"),
            ("hostmux: ", long),
        ] {
            wrapped(&mut out, start, text).expect("memory");
        }
        out.extend_from_slice(b"\n  Alpha\n");
        wrapped(&mut out, "    1. ", long).expect("memory");
        wrapped(&mut out, "       - ", long).expect("memory");
        wrapped(&mut out, "       ", "This cannot be undone: so it is.").expect("memory");
        let said = paragraphs(&String::from_utf8(out).expect("text"));
        let said: Vec<_> = said
            .iter()
            .map(|it| (it.kind, it.indent, it.text.as_str()))
            .collect();
        let expected = [
            (Paragraph::Text, 0, long),
            (Paragraph::Line, 2, long),
            (Paragraph::Line, 2, "short"),
            (Paragraph::Trouble, 0, long),
            (Paragraph::Heading, 2, "Alpha"),
            (Paragraph::Step(1), 4, long),
            (Paragraph::Line, 7, long),
            (Paragraph::Text, 7, "This cannot be undone: so it is."),
        ];
        assert_eq!(said, expected);
    }

    #[test]
    fn a_question_is_found_at_the_end() {
        let digest = String::new;
        let yes = question(
            "The plan.\n\nDo it? Type \"yes\" to go on: ",
            false,
            digest(),
        );
        assert_eq!((yes.kind, yes.says.as_str()), (Kind::Yes, "Do it?"));
        let text = question("\nWhich one?\n> ", false, digest());
        assert_eq!((text.kind, text.says.as_str()), (Kind::Text, "Which one?"));
        assert_eq!(text.again, None);
        let again =
            format!("\nWhich one?\n> {ANSWERED}an answer{ANSWERED}\n{HAS_TO_BE}a date.\n> ");
        let again = question(&again, false, digest());
        assert_eq!(again.says, "Which one?");
        assert_eq!(again.again.as_deref(), Some("This has to be: a date."));
        let key = question("\nAlpha needs its key.\nPaste it here: ", true, digest());
        assert_eq!(
            (key.kind, key.says.as_str()),
            (Kind::Key, "Alpha needs its key.")
        );
    }

    fn asked(talk: &Talk) -> io::Result<Option<String>> {
        let is_alone = &|| false;
        AtThePage { talk, is_alone }.ask()
    }

    /// Whoever has an older page open answers nothing that they did not read.
    #[test]
    fn only_the_question_that_was_read_is_answered() {
        let talk = Talk::new(Action::Repair, "once");
        let asks = |text: &str| {
            talk.says(text);
            let (answer, seen) = std::thread::scope(|scope| {
                let person = std::thread::Builder::new().spawn_scoped(scope, || asked(&talk));
                talk.settles(Duration::from_secs(20));
                let seen = talk.shown().question.expect("a question");
                assert_eq!(talk.answer("other", "yes"), Err(NotTaken::Another));
                assert_eq!(talk.answer(&seen.digest, "YES"), Err(NotTaken::NoYes));
                assert_eq!(talk.answer(&seen.digest, "yes"), Ok(()));
                assert_eq!(talk.answer(&seen.digest, "yes"), Err(NotTaken::Another));
                (person.expect("a thread").join().expect("it ends"), seen)
            });
            assert_eq!(answer.expect("no terminal").as_deref(), Some("yes"));
            seen.digest
        };
        let first = asks("Go? Type \"yes\" to go on: ");
        let second = asks("Go? Type \"yes\" to go on: ");
        assert_ne!(first, second);
        assert!(talk.is_at_work());
        assert!(!talk.leave());
        // The same command, begun again, asks the same in the same words.
        let digest_of = |once: &str| {
            let talk = Talk::new(Action::Repair, once);
            talk.says("Go? Type \"yes\" to go on: ");
            std::thread::scope(|scope| {
                let asks = std::thread::Builder::new().spawn_scoped(scope, || asked(&talk));
                talk.settles(Duration::from_secs(20));
                let seen = talk.shown().question.expect("a question");
                assert!(talk.leave());
                let left = asks.expect("a thread").join().expect("it ends");
                assert_eq!(left.expect("no terminal"), None);
                seen.digest
            })
        };
        assert_eq!(digest_of("one"), digest_of("one"));
        assert_ne!(digest_of("one"), digest_of("two"));
    }

    /// A key in a field that shows what is typed is shown nowhere again, and an answer is one line.
    #[test]
    fn what_was_typed_is_not_repeated() {
        let talk = Talk::new(Action::Repair, "once");
        talk.says("Which one?\n> ");
        let answer = std::thread::scope(|scope| {
            let asks = std::thread::Builder::new().spawn_scoped(scope, || asked(&talk));
            let asks = asks.expect("a thread");
            talk.settles(Duration::from_secs(20));
            let digest = talk.shown().question.expect("a question").digest;
            for lines in ["a-key\nmore", "a-key\r", "a-key\n"] {
                assert_eq!(talk.answer(&digest, lines), Err(NotTaken::NoLine));
            }
            assert_eq!(talk.answer(&digest, "a-key"), Ok(()));
            asks.join().expect("it ends").expect("no terminal")
        });
        assert_eq!(answer.as_deref(), Some("a-key"));
        let shown = locked(&talk.state).text.clone();
        assert!(
            shown.contains("an answer") && !shown.contains("a-key"),
            "{shown}"
        );
    }
}
