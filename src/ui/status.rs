//! What the page shows of a machine that is set up: how it stands, what the host can have done,
//! and a command while it asks and works.
//!
//! What is said comes from [`crate::setup::glance`] and [`crate::setup::desk`], which have it from
//! the commands themselves.

use super::html::{Html, el, void};
use super::pages::{
    Asked, CROSS, DOING, DOT, Field, Live, Page, RING, TICK, field, form, id_of, list, more,
    others, risks_of, said, sentence, words,
};
use crate::cli::Exit;
use crate::digest::sha256;
use crate::recipe::{Kit, Standing};
use crate::setup::desk::{
    Action, Kind, NotTaken, Paragraph, Question, Said, Shown, what_a_rehearsal_is,
};
use crate::setup::glance::{Cell, Glance, Has, HoldNow, MarketplaceNow, Way};
use crate::setup::page::{Form, Row};

/// What the pages of this file are made with.
pub(super) struct Desk<'a> {
    pub(super) kit: &'a Kit,
    pub(super) token: &'a str,
    /// Why nothing can be changed from here, if so.
    pub(super) cannot_change: Option<&'a str>,
    /// Setup, or a command, is at work: its path and what it is.
    pub(super) at_work: Option<(&'static str, String)>,
}

/// Said once another hostmux is installed than the one that serves the page.
pub(super) const OUTDATED: &str = "Another hostmux is installed now than the one that serves this \
                                   page, so nothing more is changed from here. Stop this page, and \
                                   start the new one with `sudo hostmux ui`";

fn section(id: &str, title: &str, inside: impl Into<Html>) -> Html {
    el(
        "section",
        &[("class", "part"), ("aria-labelledby", id)],
        Html::from([el("h2", &[("id", id)], title), inside.into()]),
    )
}

fn link(class: &str, path: &str, words: &str) -> Html {
    el("a", &[("class", class), ("href", path)], words)
}

fn mark(drawing: &'static str) -> Html {
    Html::from(Html::as_it_is(drawing))
}

/// When the machine was looked at, for the page that says how it stands.
pub(super) fn as_of(it: &Glance) -> String {
    let looked = it.looked_at.as_ref();
    let looked = looked.map(|at| format!(", from the coordinator's look at {at}"));
    let looked = looked.unwrap_or_default();
    format!("As of {}{looked}. This page keeps itself current.", it.at)
}

impl Desk<'_> {
    fn asked(&self) -> Asked<'_> {
        Asked {
            form: None,
            wrongs: &[],
            back: "/status",
            token: self.token,
        }
    }

    /// A button that begins a command. Each command shows what it would do, and asks.
    pub(super) fn starts(&self, fields: &[(&'static str, &str)], class: &str, words: &str) -> Html {
        self.starts_with(fields, Html::default(), class, words)
    }

    fn starts_with(
        &self,
        fields: &[(&'static str, &str)],
        asked: Html,
        class: &str,
        words: &str,
    ) -> Html {
        let class = format!("next {class}");
        // With a name of its own, the button of one hold never becomes that of the next one while
        // the page keeps itself current.
        let of = fields.iter().find(|(name, _)| *name == "hold");
        let id = of.map(|(_, hold)| format!("clear-{hold}"));
        let mut about = vec![("class", class.as_str()), ("type", "submit")];
        about.extend(id.as_deref().map(|id| ("id", id)));
        let inputs = fields.iter().map(|(name, value)| {
            void(
                "input",
                &[("type", "hidden"), ("name", name), ("value", value)],
            )
        });
        let button = el("button", &about, words);
        let inside = [inputs.collect::<Html>(), asked, button];
        form("/do", &self.asked(), inside)
    }

    fn cannot(&self) -> Html {
        let why = self.cannot_change;
        let outdated = why.filter(|why| *why == OUTDATED);
        // The other reasons are under the header of every page.
        let says = outdated.map(|why| el("p", &[("class", "note")], said(&format!("{why}."))));
        says.into()
    }

    /// How the machine stands. It asks for itself again.
    pub(super) fn status(&self, it: &Glance, newer: Option<&str>) -> Page {
        let at = it.at.to_string();
        let as_of = el(
            "p",
            &[("id", "as-of"), ("class", "sentence"), ("data-at", &at)],
            as_of(it),
        );
        // Only what changes is read out.
        let aloud = el(
            "p",
            &[("class", "unseen"), ("role", "status")],
            &it.headline,
        );
        let at_work = self.at_work.as_ref().map(|(path, what)| {
            let says = [
                Html::from(format!("{what} is at work. ")),
                link("", path, "Look at it"),
            ];
            el("p", &[("class", "note")], Html::from(says))
        });
        let shown = Html::from([
            aloud,
            self.cannot(),
            without_root(it),
            at_work.into(),
            self.needs(it),
            grid(it),
            self.holds(it),
            self.sharing(it),
            rest(it, newer),
            self.ways(it),
        ]);
        // All of the page but when it was looked at. So nothing on it can be old and not be drawn
        // again.
        let seen = sha256(shown.clone().into_text().as_bytes());
        let mut page = Page::new("status", &it.headline, [as_of, shown]);
        page.live = Some(Live::status(seen));
        #[cfg(feature = "usage")]
        if it.is_set_up {
            page.above = Some(super::usage::switch(false));
        }
        page
    }

    /// What needs the host, and what the page has for it.
    fn needs(&self, it: &Glance) -> Html {
        let whole = |text: &str| said(&format!("{}.", text.trim_end_matches('.')));
        let first = |text: &String| whole(&super::sentence_case(text));
        // A step's name, which one begins with, stays as it is.
        let lines = it.problems.iter().map(first);
        let lines = lines.chain(it.repairs.iter().map(|text| whole(text)));
        let lines: Vec<Html> = lines.chain(it.unclear.iter().map(first)).collect();
        if lines.is_empty() {
            return Html::default();
        }
        let is_bad = it.standing != Standing::Ready;
        let ways = it.ways.iter().map(|way| self.way(*way, it));
        let ways = (self.cannot_change.is_none() && !it.ways.is_empty())
            .then(|| el("div", &[("class", "ways")], ways.collect::<Html>()));
        let (class, title) = match is_bad {
            true => ("part problem", "What needs you"),
            false => ("part note", "Good to know"),
        };
        el(
            "section",
            &[("class", class), ("aria-labelledby", "needs")],
            Html::from([
                el("h2", &[("id", "needs")], title),
                list("notes", lines),
                ways.into(),
            ]),
        )
    }

    fn way(&self, way: Way, it: &Glance) -> Html {
        match way {
            Way::Repair => self.starts(&[("what", "repair")], "", "Review the repair"),
            Way::LostHolds => {
                let words = "Review a new file of holds";
                self.starts(&[("what", "lost-holds")], "", words)
            }
            Way::Rehearse => link("button", "/rehearse", "Rehearse sharing"),
            Way::Upgrade => self.starts(&[("what", "upgrade")], "", "Look at the upgrade"),
            Way::Remove => link("button", "/change", "Remove a marketplace"),
            Way::Uninstall => link("button", "/change", "Uninstall"),
            Way::UninstallRefused => {
                let words = "See what stops the uninstall";
                self.starts(&[("what", "uninstall")], "", words)
            }
            Way::Setup => link("button", "/", sets_up(it)),
            Way::SetupRefused => link("button", "/", "See what stops setup"),
        }
    }

    fn holds(&self, it: &Glance) -> Html {
        if it.holds.is_none() && (!it.is_set_up || !it.is_root) {
            // There are none, or it was said above that only root is told.
            return Html::default();
        }
        let title = match it.is_from_the_file {
            true => "Holds, as the coordinator wrote them down last",
            false => "Holds",
        };
        let line = |hold: &HoldNow| {
            // One that does not answer ends none.
            let can_clear = self.cannot_change.is_none() && !it.is_from_the_file;
            let clear = can_clear.then(|| {
                let fields = [("what", "release"), ("hold", hold.id.as_str())];
                self.starts(&fields, "quiet", &format!("Clear {}", hold.id))
            });
            Html::from([el("span", &[], said(&hold.says)), clear.into()])
        };
        let inside = match &it.holds {
            None => el("p", &[], "Which holds there are cannot be told."),
            Some(holds) if holds.is_empty() => el("p", &[], "There are none."),
            Some(holds) => {
                let says = "Once the coordinator runs with its settings and answers, a button \
                             here clears a hold.";
                let later = it.is_from_the_file && self.cannot_change.is_none();
                let holds = list("holds", holds.iter().map(line));
                Html::from([
                    holds,
                    later.then(|| el("p", &[("class", "hint")], says)).into(),
                ])
            }
        };
        section("holds", title, inside)
    }

    fn sharing(&self, it: &Glance) -> Html {
        let Some(says) = &it.sharing else {
            return Html::default();
        };
        let says = says.strip_prefix("Sharing: ").unwrap_or(says);
        section(
            "sharing",
            "Sharing",
            el("p", &[], said(&super::sentence_case(says))),
        )
    }

    fn ways(&self, it: &Glance) -> Html {
        let record = link("button", "/changes", "See changes");
        if self.cannot_change.is_some() {
            return el("div", &[("class", "ways")], record);
        }
        let connected = (!it.marketplaces.is_empty()).then(|| {
            Html::from([
                link("button", "/rehearse", "Rehearse sharing"),
                self.starts(&[("what", "verify")], "quiet", "Ask the marketplaces"),
            ])
        });
        el(
            "div",
            &[("class", "ways")],
            Html::from([
                connected.into(),
                link("button", "/add", "Add a marketplace"),
                link("button", "/change", "Change something"),
                record,
            ]),
        )
    }

    /// The marketplaces that can be connected, and those that come later.
    pub(super) fn add(&self, rows: &[Row], it: &Glance) -> Page {
        let is_connected = |row: &Row| it.marketplaces.iter().any(|known| known.name == row.name);
        let ready = rows.iter().filter(|row| row.can_be_chosen).map(|row| {
            let way = match (is_connected(row), self.cannot_change) {
                (true, _) => el("p", &[("class", "hint")], "It is connected."),
                (_, Some(_)) => Html::default(),
                (_, None) => {
                    let fields = [("what", "add"), ("name", row.name.as_str())];
                    self.starts(&fields, "", &format!("Connect {}", row.title))
                }
            };
            let about = el("div", &[], words(row));
            let inside = Html::from([about, risks_of(row).into(), way]);
            el("div", &[("class", "card")], inside)
        });
        Page::new(
            "add",
            "Add a marketplace",
            [
                self.cannot(),
                sentence("hostmux shows its plan first, and changes nothing before your yes."),
                ready.collect::<Html>(),
                others(rows),
                back(),
            ],
        )
    }

    /// Before the one command that asks nothing: what it does, and a button.
    pub(super) fn rehearse(&self) -> Page {
        let button = self.cannot_change.is_none().then(|| {
            let fields = [("what", "rehearse")];
            self.starts(&fields, "", "Rehearse sharing now")
        });
        Page::new(
            "rehearse",
            "Rehearse sharing",
            [
                self.cannot(),
                el("p", &[], said(&what_a_rehearsal_is())),
                button.into(),
                back(),
            ],
        )
    }

    /// Everything else that the commands can do.
    /// What was typed into the form that is refused stays in it, if it can be a number or a version.
    /// Anything else can be a key that was pasted into the wrong field, and is not sent back.
    pub(super) fn change(&self, it: &Glance, wrong: Option<(&str, &str)>, sent: &Form) -> Page {
        let given = |name: &str| sent.get(name).map_or("", String::as_str);
        let connected = |id: &'static str| {
            let known = it.marketplaces.iter();
            let options = known.map(|it| {
                let mut about = vec![("value", it.name.as_str())];
                if given("what") == id && given("name") == it.name {
                    about.push(("selected", ""));
                }
                el("option", &about, &it.title)
            });
            let id = format!("{id}-name");
            let label = el("label", &[("for", &id)], "Marketplace");
            let choice = el(
                "select",
                &[("id", &id), ("name", "name")],
                options.collect::<Html>(),
            );
            let choice = el("div", &[("class", "input")], choice);
            el("div", &[("class", "field")], Html::from([label, choice]))
        };
        let is_harmless =
            |text: &str| text.len() <= 16 && text.chars().all(|c| c.is_ascii_digit() || c == '.');
        let typed = |name, label, says: &str, mode| {
            let it = Field {
                name,
                label,
                says: said(says),
                value: Some(given(name))
                    .filter(|it| is_harmless(it))
                    .unwrap_or_default(),
                kind: "text",
                mode,
                unit: "",
            };
            field(it, wrong.filter(|it| it.0 == name).map(|it| it.1))
        };
        let part = |id: &str, title: &str, says: &str, way: Html| {
            section(id, title, [el("p", &[], said(says)), way])
        };
        let has_some = !it.marketplaces.is_empty();
        let mut parts = Vec::new();
        if has_some {
            let mut recipes = it.marketplaces.iter();
            let can_list = recipes.any(|it| {
                let recipe = self.kit.recipe(&it.name);
                recipe.is_some_and(|recipe| recipe.can_list())
            });
            let (title, says, words) = match can_list {
                true => (
                    "Price and listing",
                    "Makes a listing, or gives it other values.",
                    "Go to the listing",
                ),
                false => (
                    "What to enter for a listing",
                    "This build of hostmux makes no listing. It shows what to enter for one.",
                    "Show what to enter",
                ),
            };
            let way = self.starts_with(&[("what", "list")], connected("list"), "", words);
            parts.push(part("listing", title, says, way));
            let ways = [
                Some(("never_displace", "Nobody is displaced")),
                self.kit
                    .can_displace
                    .then_some(("on_demand_first", "On-demand renters go first")),
            ];
            let ways = ways.into_iter().flatten().map(|(value, words)| {
                self.starts(&[("what", "priority"), ("priority", value)], "quiet", words)
            });
            let says = match self.kit.can_displace {
                true => "Who keeps a GPU that an on-demand renter wants.",
                false => "This build of hostmux has no option to displace a renter.",
            };
            let ways = el("div", &[("class", "ways")], ways.collect::<Html>());
            parts.push(part("priority", "Priority", says, ways));
            let says = "Keeps a number of this machine's GPUs for one marketplace, until you say \
                        otherwise.";
            let count = "How many in all, and not how many more. 0 ends it.";
            let fields = [
                connected("reserve"),
                typed("count", "Number of GPUs", count, "numeric"),
            ];
            let words = "Review the reserve";
            let way = self.starts_with(&[("what", "reserve")], fields.into(), "", words);
            parts.push(part("reserve", "Keep GPUs for one marketplace", says, way));
        }
        let ways = el(
            "div",
            &[("class", "ways")],
            Html::from([
                self.starts(&[("what", "repair")], "quiet", "Look for repairs"),
                link("button", "/", sets_up(it)),
            ]),
        );
        let says = "Puts back what setup did and something else undid, or goes through setup's \
                    questions again.";
        parts.push(part("repair", "Repair and setup", says, ways));
        let says = "Fetches a release, checks its signature and shows what it would change. This \
                    page still runs the old hostmux after it, so it is started anew then.";
        let version = typed(
            "version",
            "Version",
            "Leave this empty for the newest one.",
            "",
        );
        let words = "Look at the upgrade";
        let way = self.starts_with(&[("what", "upgrade")], version, "", words);
        parts.push(part("upgrade", "Upgrade hostmux", says, way));
        if has_some {
            let says = "Disconnects a marketplace from hostmux. A listing there stays as it is.";
            let words = "Review what is removed";
            let way = self.starts_with(&[("what", "remove")], connected("remove"), "quiet", words);
            parts.push(part("remove", "Remove a marketplace", says, way));
        }
        let says = "Undoes what setup changed on this machine. The program itself stays, so this \
                    page goes on until you stop it.";
        let way = self.starts(&[("what", "uninstall")], "quiet", "Review the uninstall");
        parts.push(part("uninstall", "Uninstall", says, way));

        let wrong_with_all = wrong.filter(|it| matches!(it.0, "what" | "name"));
        let problem = wrong.map(|(name, says)| {
            let says = said(&format!("{says}."));
            let says = match wrong_with_all {
                Some(_) => says,
                None => el("a", &[("href", &format!("#{}", id_of(name)))], says),
            };
            el(
                "div",
                &[("id", "problem"), ("class", "problem"), ("tabindex", "-1")],
                el("p", &[], says),
            )
        });
        let parts = match self.cannot_change {
            Some(_) => self.cannot(),
            None => parts.into(),
        };
        Page::new(
            "change",
            "Change something",
            [
                problem.into(),
                sentence("Each shows first what it would do, and changes nothing before your yes."),
                parts,
                back(),
            ],
        )
    }

    /// Said to whoever sends a form that nothing is done with.
    pub(super) fn refuses(&self) -> Page {
        let why = self.cannot_change.unwrap_or_default().trim_end_matches('.');
        let says = el("p", &[], said(&format!("{why}.")));
        Page::new("refused", "Nothing was changed", [says, back()])
    }

    /// Another command was begun while one is at work.
    pub(super) fn waits(&self) -> Page {
        let (path, what) = match &self.at_work {
            Some((path, what)) => (*path, what.as_str()),
            None => ("/doing", "Another command"),
        };
        let says = format!("{what} is at work. Begin the other one once that has ended.");
        let ways = link("button", path, "Look at it");
        let ways = el("div", &[("class", "ways")], ways);
        Page::new("waits", "This was not begun", [el("p", &[], says), ways])
    }

    /// A command: what it said, what it asks and how it ended.
    pub(super) fn doing(&self, it: &Shown, wrong: Option<NotTaken>) -> Page {
        let what = title_of(&it.action);
        let (name, headline) = match (&it.question, it.end) {
            (_, Some(end)) => ("doing-end".to_owned(), ended(what, end, it.is_left)),
            (Some(question), None) => {
                let headline = match question.kind {
                    Kind::Yes => format!("{what}: read this, then answer"),
                    Kind::Text | Kind::Key => format!("{what}: a question"),
                };
                (format!("doing-{}", it.asked), headline)
            }
            (None, None) => ("doing".to_owned(), format!("{what}: at work")),
        };
        let command = el(
            "p",
            &[("class", "hint")],
            el("code", &[], it.action.command()),
        );
        let at_work = (it.question.is_none() && it.end.is_none()).then(|| {
            let says = "You can close this page: the command goes on as long as `hostmux ui` runs.";
            Html::from([
                sentence(says),
                el("p", &[("role", "status"), ("class", "count")], "At work."),
            ])
        });
        let problem = wrong.map(|why| {
            let says = match why {
                NotTaken::Another => {
                    "This is not the question that you answered. Read it as it is now"
                }
                NotTaken::NoYes => {
                    "Only yes goes on, in small letters. To do nothing, leave it with the other \
                     button"
                }
                NotTaken::NoLine => "This has to be one line",
            };
            el(
                "div",
                &[("id", "problem"), ("class", "problem"), ("tabindex", "-1")],
                el("p", &[], format!("{says}.")),
            )
        });
        let question = it.question.as_ref().map(|it| self.question(it));
        let after = it.end.map(|_| {
            Html::from([
                self.cannot(),
                el(
                    "div",
                    &[("class", "ways")],
                    link("button next", "/status", "See how it stands"),
                ),
            ])
        });
        let mut page = Page::new(
            name,
            headline,
            [
                problem.into(),
                command,
                at_work.into(),
                transcript(&it.said),
                question.into(),
                after.into(),
            ],
        );
        page.live = (it.question.is_none() && it.end.is_none()).then_some(DOING);
        page
    }

    fn question(&self, it: &Question) -> Html {
        let (kind, label, says) = match it.kind {
            Kind::Yes => ("text", "Type yes to go on", ""),
            Kind::Text => (
                "text",
                "Your answer",
                "Where it says to press Enter, leave this empty.",
            ),
            Kind::Key => (
                "password",
                "The key",
                "It goes to its own marketplace and is not shown again.",
            ),
        };
        let digest = || {
            void(
                "input",
                &[
                    ("type", "hidden"),
                    ("name", "question"),
                    ("value", &it.digest),
                ],
            )
        };
        // What was typed is never sent back: it can be a key in the wrong field.
        let answer = Field {
            name: "answer",
            label,
            says: says.into(),
            value: "",
            kind,
            mode: "",
            unit: "",
        };
        let button = el(
            "button",
            &[("class", "next"), ("type", "submit")],
            match it.kind {
                Kind::Yes => "Do it",
                Kind::Text | Kind::Key => "Answer",
            },
        );
        let says = el("h2", &[("id", "question")], said(&it.says));
        let answer = field(answer, it.again.as_deref());
        let asks = form("/answer", &self.asked(), [digest(), answer, button]);
        let leaves = el(
            "button",
            &[("class", "next quiet"), ("type", "submit")],
            "Leave it",
        );
        el(
            "section",
            &[("class", "card"), ("aria-labelledby", "question")],
            Html::from([
                says,
                asks,
                form("/leave", &self.asked(), [digest(), leaves]),
            ]),
        )
    }
}

/// What the page cannot show to whoever is not root, and how it can.
fn without_root(it: &Glance) -> Html {
    if it.is_root || it.gpus.is_some() || !it.is_set_up {
        return Html::default();
    }
    let says = "Who has each GPU, the holds and the state of sharing are told to root alone, and \
                this page runs without root. To see them, stop it and start it with `sudo hostmux \
                ui`.";
    el("p", &[("class", "note")], said(says))
}

/// The words of the way to setup.
fn sets_up(it: &Glance) -> &'static str {
    match it.is_set_up {
        true => "Set up again",
        false => "Set up this machine",
    }
}

fn back() -> Html {
    let back = link("button", "/status", "Back to the status");
    el("div", &[("class", "ways")], back)
}

/// What a command is called on the page.
pub(super) const fn title_of(action: &Action) -> &'static str {
    match action {
        Action::Repair => "Repair",
        Action::LostHolds => "A new file of holds",
        Action::List(_) => "Listing",
        Action::Add(_) => "Add a marketplace",
        Action::Remove(_) => "Remove a marketplace",
        Action::Priority(_) => "Priority",
        Action::Reserve(..) => "Reserve",
        Action::Release(_) => "Clear a hold",
        Action::Verify => "Ask the marketplaces",
        Action::Rehearse => "Rehearsal",
        Action::Upgrade(_) => "Upgrade",
        Action::Uninstall => "Uninstall",
        #[cfg(feature = "usage")]
        Action::UsageClear => "Clear the rental record",
        #[cfg(feature = "usage")]
        Action::Earnings(_, true) => "Turn on earnings",
        #[cfg(feature = "usage")]
        Action::Earnings(_, false) => "Turn off earnings",
    }
}

/// The end in a few words, by the exit status. What it was is in what the command said.
fn ended(what: &str, end: Exit, is_left: bool) -> String {
    let how = match end {
        _ if is_left => "left without your answer",
        Exit::Ok => "ended well",
        Exit::Attention => "something needs you",
        Exit::NotBuilt => "not in this build",
        Exit::Failed | Exit::Usage => "it failed",
    };
    format!("{what}: {how}")
}

/// What a command said, as paragraphs and lists.
fn transcript(said_by_it: &[Said]) -> Html {
    let mut parts = Vec::new();
    let mut lines: Vec<Html> = Vec::new();
    let end = |lines: &mut Vec<Html>, parts: &mut Vec<Html>| {
        if !lines.is_empty() {
            parts.push(list("changes", lines.drain(..)));
        }
    };
    for it in said_by_it {
        if it.kind == Paragraph::Line {
            lines.push(said(&it.text));
            continue;
        }
        end(&mut lines, &mut parts);
        let class = match it.indent {
            0 => "",
            _ => "inner",
        };
        parts.push(match it.kind {
            Paragraph::Heading => el("h2", &[], said(&it.text)),
            Paragraph::Step(number) => el(
                "p",
                &[("class", "step")],
                said(&format!("{number}. {}", it.text)),
            ),
            Paragraph::Trouble => el(
                "p",
                &[("class", "problem")],
                said(&super::sentence_case(&it.text)),
            ),
            Paragraph::Answer => el(
                "p",
                &[("class", "hint")],
                format!("You answered: {}", it.text),
            ),
            Paragraph::Text | Paragraph::Line => el("p", &[("class", class)], said(&it.text)),
        });
    }
    end(&mut lines, &mut parts);
    el("div", &[("class", "said")], Html::from(parts))
}

/// What setup changed.
pub(super) fn changes(all: &[Said]) -> Page {
    Page::new(
        "changes",
        "What setup changed",
        [
            sentence("This is setup's record, as `hostmux status --changes` has it."),
            transcript(all),
            back(),
        ],
    )
}

/// The GPUs across and the marketplaces down. Each cell says it in words.
fn grid(it: &Glance) -> Html {
    let gpus = match &it.gpus {
        Some(gpus) if !gpus.is_empty() && !it.marketplaces.is_empty() => gpus,
        _ => return without_a_grid(it),
    };
    let head = gpus.iter().map(|gpu| {
        let inside = [
            Html::from(&gpu.name),
            el("span", &[("class", "hint")], &gpu.model),
        ];
        el("th", &[("scope", "col")], Html::from(inside))
    });
    let corner = el("td", &[], "");
    let head = el("tr", &[], Html::from([corner, head.collect()]));
    let rows = it.marketplaces.iter().map(|one| {
        let name = el("th", &[("scope", "row")], about(one));
        let cells = one.cells.iter().map(cell);
        el("tr", &[], Html::from([name, cells.collect()]))
    });
    let table = el(
        "table",
        &[],
        Html::from([
            el("caption", &[("class", "unseen")], "Who has each GPU"),
            el("thead", &[], head),
            el("tbody", &[], rows.collect::<Html>()),
        ]),
    );
    let legend = [
        "Free: nobody has the GPU, and hostmux blocks nothing there. Whether renters see it, only \
         the marketplace knows. \"Ask the marketplaces\" asks it.",
        "Rented: a renter of that marketplace has the GPU.",
        "Kept for it: nobody else gets the GPU, and no renter is on it.",
        "Being blocked: it has to be blocked there, and the marketplace does not show the block \
         yet. A hold is granted only once it does.",
        "Blocked by hostmux: the marketplace shows the block, because of who has this GPU or \
         another one. Some marketplaces can only block the whole machine.",
        "Being unblocked: nobody has the GPU any more, and the block was still there at the last \
         look.",
        "Not on offer: the machine is not listed there, so it needs no block.",
        "Not given out: that marketplace's agent asks hostmux for each GPU, and gets none now.",
        "Not sure: something is wrong there, and what is above says what.",
    ];
    Html::from([
        el(
            "div",
            &[
                ("class", "grid"),
                ("role", "region"),
                ("aria-label", "Who has each GPU"),
                ("tabindex", "0"),
            ],
            table,
        ),
        more("What the words mean", list("notes", legend.map(Html::from))),
    ])
}

fn about(it: &MarketplaceNow) -> Html {
    let class = match it.needs_look {
        true => "hint look",
        false => "hint",
    };
    let says = el(
        "span",
        &[("class", class)],
        said(&super::sentence_case(&it.says)),
    );
    Html::from([Html::from(&it.title), says])
}

fn cell(it: &Cell) -> Html {
    let (class, drawing) = match it.has {
        Has::Free => ("free", RING),
        Has::Rented => ("rented", TICK),
        Has::Kept => ("kept", DOT),
        Has::Blocked => ("blocked", CROSS),
        Has::Off => ("off", RING),
        Has::Untold | Has::Twice => ("untold", DOT),
    };
    let word = Html::from([mark(drawing), el("strong", &[], &it.word)]);
    let word = el("span", &[("class", "word")], word);
    let says = (!it.says.is_empty()).then(|| el("span", &[("class", "hint")], &it.says));
    el("td", &[("class", class)], Html::from([word, says.into()]))
}

/// The same as lines, where there is nothing to cross.
fn without_a_grid(it: &Glance) -> Html {
    let marketplaces = it.marketplaces.iter().map(|one| {
        Html::from([
            el("strong", &[], &one.title),
            Html::from(": "),
            said(&one.says),
        ])
    });
    let marketplaces = (!it.marketplaces.is_empty())
        .then(|| section("connected", "Marketplaces", list("notes", marketplaces)));
    let gpus = match &it.gpus {
        None if !it.is_set_up || !it.is_root => return marketplaces.into(),
        None => el("p", &[], "Who has each GPU is not known now."),
        Some(gpus) if gpus.is_empty() => el("p", &[], "There is no GPU."),
        Some(gpus) => {
            let line = gpus.iter();
            let line = line.map(|gpu| said(&format!("{}, {}: {}", gpu.name, gpu.model, gpu.says)));
            list("notes", line)
        }
    };
    Html::from([marketplaces.into(), section("gpus", "GPUs", gpus)])
}

/// What needs nobody: the alerts and the notes.
fn rest(it: &Glance, newer: Option<&str>) -> Html {
    let alerts = (!it.alerts.is_empty() || it.alerts_go.is_some()).then(|| {
        let lines = it.alerts.iter().map(|text| said(text));
        let lines = match it.alerts.is_empty() {
            true => el("p", &[], "There was none."),
            false => list("notes", lines),
        };
        let go = it.alerts_go.as_deref();
        let go = go.map(|text| el("p", &[("class", "hint")], said(text)));
        section("alerts", "The last alerts", [lines, go.into()])
    });
    let newer = newer.map(|text| format!("{text}."));
    let notes: Vec<Html> = it
        .notes
        .iter()
        .chain(&newer)
        .map(|text| said(text))
        .collect();
    let notes = (!notes.is_empty()).then(|| section("notes", "Notes", list("notes", notes)));
    Html::from([alerts.into(), notes.into()])
}
