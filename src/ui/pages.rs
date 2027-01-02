//! What the page shows. Every screen is made from what [`crate::setup::page`] says, and has one
//! headline, at most one sentence and the control. What else there is to say is in a part that
//! opens. The review alone says all of it.

use std::borrow::Cow;

use super::files::{ICON, INLINE, LICENCES, MARK, SPONSOR_ON_DARK, SPONSOR_ON_LIGHT, integrity};
use super::html::{Attribute, Html, el, void, when};
use super::path_of;
use crate::recipe::{Answer, ByHand, ListingChoice, Priority, Standing};
use crate::setup::page::{
    End, Ended, Form, How, KeysOf, LastQuestions, ListingOf, OnMachine, Prices, RailLine, Review,
    Row, RunShown, Screen, ShownStep, Trouble, ValueField, Wizard, Wrong, brief,
};
use crate::{REPOSITORY, VERSION};

/// One page of ours.
pub(super) struct Page {
    /// Its name for the script that moves the focus.
    name: Cow<'static, str>,
    headline: String,
    /// What is under the headline.
    main: Html,
    /// The short plan beside the questions.
    rail: Option<Html>,
    /// The ways between pages that belong together, over the headline.
    #[cfg(feature = "usage")]
    pub(super) above: Option<Html>,
    /// The whole address that shows it again, if that has more than a path.
    #[cfg(feature = "usage")]
    pub(super) address: Option<String>,
    /// It asks for itself again, there and as often.
    pub(super) live: Option<Live>,
    /// Whoever sees it was not let in, so it says nothing of the machine.
    is_outside: bool,
}

/// How a page keeps itself current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Live {
    pub(super) path: Cow<'static, str>,
    /// When, for htmx. The script asks with `again` once an answer did not come, or once it was
    /// told that there is something else to show.
    trigger: &'static str,
    /// The same without scripts, for the browser. Nothing if it has to be loaded again by hand.
    refresh: Option<&'static str>,
    /// What it was drawn from, for a page that is told of changes. It is empty if there was nothing
    /// to draw.
    pub(super) seen: Option<String>,
}

/// A run, which goes on without the page.
const RUN: Live = Live {
    path: Cow::Borrowed("/run"),
    trigger: "every 1s, again",
    refresh: Some("3"),
    seen: None,
};

/// A command that is at work.
pub(super) const DOING: Live = Live {
    path: Cow::Borrowed("/doing"),
    trigger: "every 1s, again",
    refresh: Some("3"),
    seen: None,
};

/// Where the status asks for itself again. To ask there does not count as somebody who uses the
/// page.
pub(super) const NOW: &str = "/now";

impl Live {
    /// How the machine stands, drawn from this.
    pub(super) const fn status(seen: String) -> Self {
        Self {
            path: Cow::Borrowed(NOW),
            trigger: "again",
            refresh: Some("10; url=/now"),
            seen: Some(seen),
        }
    }

    /// What the machine was used for. It has no part in what is loaded without scripts.
    #[cfg(feature = "usage")]
    pub(super) const fn usage(address: String, seen: String) -> Self {
        Self {
            path: Cow::Owned(address),
            trigger: "again",
            refresh: None,
            seen: Some(seen),
        }
    }
}

impl Page {
    pub(super) fn new(
        name: impl Into<Cow<'static, str>>,
        headline: impl Into<String>,
        main: impl Into<Html>,
    ) -> Self {
        Self {
            name: name.into(),
            headline: headline.into(),
            main: main.into(),
            rail: None,
            #[cfg(feature = "usage")]
            above: None,
            #[cfg(feature = "usage")]
            address: None,
            live: None,
            is_outside: false,
        }
    }

    #[cfg(feature = "usage")]
    pub(super) fn address(&self) -> Option<&str> {
        self.address.as_deref()
    }

    #[cfg(not(feature = "usage"))]
    #[allow(clippy::unused_self)]
    pub(super) const fn address(&self) -> Option<&str> {
        None
    }

    /// What stands over the headline.
    fn over(&self) -> Html {
        #[cfg(feature = "usage")]
        if let Some(above) = &self.above {
            return el("div", &[("class", "over")], above.clone());
        }
        Html::default()
    }

    pub(super) fn outside(self) -> Self {
        Self {
            is_outside: true,
            ..self
        }
    }
}

/// How htmx is set: a page that keeps itself current leaves open what was opened, no extension, no
/// copy of its style, and an answer that is a failure of the server is not shown as a page. It does
/// not wait between putting a page there and saying so, because the browser could show an older
/// count in between. The rest is as it comes: requests go to this origin alone, and no page is kept.
const HTMX: &str = r#"{"extensions":"none","includeIndicatorCSS":false,"defaultTimeout":180000,"defaultSettleDelay":0,"noSwap":[204,304,"5xx"],"morphIgnore":["data-htmx-powered","open"]}"#;

pub(super) const TICK: &str = r##"<svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 13l4 4L19 7" fill="none" stroke="currentColor" stroke-width="2.5"/></svg>"##;
pub(super) const DOT: &str = r##"<svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="6" fill="currentColor"/></svg>"##;
pub(super) const RING: &str = r##"<svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="7" fill="none" stroke="currentColor" stroke-width="2" stroke-dasharray="3 3"/></svg>"##;
pub(super) const CROSS: &str = r##"<svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" stroke-width="2.5"/></svg>"##;

/// The page's server's side: the answers, and what is the same on every page.
pub(super) struct Site<'a> {
    pub(super) wizard: Wizard<'a>,
    machine: Option<String>,
    /// What is behind the paths of the files, and never the same twice. The browser may have
    /// kept files of whoever had this port before.
    once: String,
}

impl<'a> Site<'a> {
    pub(super) fn new(wizard: Wizard<'a>, once: &str) -> Self {
        let machine = wizard.machine_name();
        Self {
            wizard,
            machine,
            once: once.to_owned(),
        }
    }

    /// A screen of setup. `form` is what was typed, if it could not be taken.
    pub(super) fn screen(
        &self,
        screen: Screen,
        form: Option<&Form>,
        wrongs: &[Wrong],
        token: &str,
    ) -> Page {
        let wizard = &self.wizard;
        let back = path_of(wizard.before(screen));
        let asked = Asked {
            form,
            wrongs,
            back,
            token,
        };
        let mut page = match screen {
            Screen::Found => found(
                &wizard.found(),
                wizard.run().is_some(),
                wizard.cannot_change().is_some(),
            ),
            Screen::Marketplaces => marketplaces(&wizard.marketplaces(), &asked),
            Screen::Keys => keys(&wizard.keys(), &asked),
            Screen::Price => price(&wizard.prices(), &asked),
            Screen::Priority => priority(wizard.priority(), &asked),
            Screen::Last => last(&wizard.last(), &asked),
            Screen::Review => review(&wizard.review(), &asked),
        };
        if screen != Screen::Review {
            page.rail = Some(rail(&wizard.rail()));
        }
        page
    }

    /// The part of a page that changes from one screen to the next.
    pub(super) fn part(&self, page: &Page) -> Html {
        let title = el("title", &[], title(page));
        Html::from([title, self.changing(page)])
    }

    fn changing(&self, page: &Page) -> Html {
        let seen = page.live.as_ref().and_then(|live| live.seen.as_deref());
        let attributes = [
            ("id", "page"),
            ("data-screen", &*page.name),
            seen.map_or(("", ""), |seen| ("data-seen", seen)),
            match page.rail {
                Some(_) => ("class", "with-rail"),
                None => when("", false),
            },
        ];
        let headline = el(
            "h1",
            &[("id", "headline"), ("tabindex", "-1")],
            &page.headline,
        );
        let main = el(
            "main",
            &[("id", "main")],
            Html::from([page.over(), headline, page.main.clone()]),
        );
        let live = page.live.as_ref().map(|live| {
            void(
                "input",
                &[
                    ("id", "poll"),
                    ("type", "hidden"),
                    ("hx-get", &*live.path),
                    ("hx-trigger", live.trigger),
                    ("hx-target", "#page"),
                    ("hx-swap", "outerMorph"),
                    ("hx-sync", "this:drop"),
                ],
            )
        });
        el(
            "div",
            &attributes,
            Html::from([main, page.rail.clone().into(), live.into()]),
        )
    }

    /// A whole page. `key` is what the page knows this server by.
    pub(super) fn whole(&self, page: &Page, token: &str, key: &str) -> Html {
        let of = |path: &str| format!("{path}?{}", self.once);
        let style = |path: &str| {
            let attributes = [
                ("rel", "stylesheet"),
                ("href", &of(path)),
                ("integrity", integrity(path)),
            ];
            void("link", &attributes)
        };
        // They stand before everything that is loaded and before every form. A page that is cut
        // off in them has no form yet. Whoever is outside has nothing to send but the code.
        let scripts = (!page.is_outside).then(|| {
            let attributes = [("name", "hostmux-key"), ("content", key)];
            let key = void("meta", &attributes);
            let inline = INLINE.map(|script| el("script", &[], Html::as_it_is(script)));
            Html::from([key, inline.into()])
        });
        let htmx = (!page.is_outside).then(|| {
            let path = "/files/htmx.js";
            let attributes = [("src", &*of(path)), ("integrity", integrity(path))];
            let config = void("meta", &[("name", "htmx-config"), ("content", HTMX)]);
            let htmx = Html::from([config, el("script", &attributes, "")]);
            #[cfg(feature = "usage")]
            let htmx = {
                let path = "/files/usage.js";
                let about = [("src", &*of(path)), ("integrity", integrity(path))];
                Html::from([htmx, el("script", &about, "")])
            };
            htmx
        });
        // Without scripts, the browser loads a page that goes on by itself again.
        let refresh = page.live.as_ref().and_then(|live| live.refresh);
        let again = refresh.map(|refresh| {
            let attributes = [("http-equiv", "refresh"), ("content", refresh)];
            let refresh = void("meta", &attributes);
            el("noscript", &[], refresh)
        });
        let head = el(
            "head",
            &[],
            Html::from([
                void("meta", &[("charset", "utf-8")]),
                void(
                    "meta",
                    &[
                        ("name", "viewport"),
                        ("content", "width=device-width, initial-scale=1"),
                    ],
                ),
                void(
                    "meta",
                    &[("name", "color-scheme"), ("content", "light dark")],
                ),
                el("title", &[], title(page)),
                scripts.into(),
                void(
                    "link",
                    &[("rel", "icon"), ("href", &ICON), ("type", "image/svg+xml")],
                ),
                style("/files/cdaq-tokens.css"),
                style("/files/typefaces.css"),
                style("/files/tokens.css"),
                style("/files/page.css"),
                #[cfg(feature = "usage")]
                style("/files/usage.css"),
                htmx.into(),
                again.into(),
            ]),
        );
        let trouble = el(
            "div",
            &[("id", "trouble"), ("role", "alert")],
            Html::default(),
        );
        let working = el(
            "div",
            &[("id", "working"), ("role", "status")],
            Html::default(),
        );
        let footer = el(
            "footer",
            &[],
            Html::from([
                el("span", &[], format!("hostmux {VERSION}")),
                Html::from(" "),
                (!page.is_outside)
                    .then(|| el("a", &[("href", "/licences")], "Licences"))
                    .into(),
            ]),
        );
        let body = el(
            "body",
            &[],
            Html::from([
                el(
                    "a",
                    &[("class", "skip"), ("href", "#main")],
                    "Skip to the content",
                ),
                self.header(page, token),
                trouble,
                working,
                self.changing(page),
                footer,
            ]),
        );
        Html::from([
            Html::from(Html::as_it_is("<!doctype html>")),
            el("html", &[("lang", "en")], Html::from([head, body])),
        ])
    }

    fn header(&self, page: &Page, token: &str) -> Html {
        // Each drawing stands in one of ours, which gives it its size and what is read out. Without
        // the styles, the one for a light page is shown.
        let on_dark = [("class", "on-dark"), ("display", "none")];
        let sponsor = el(
            "svg",
            &[
                ("role", "img"),
                ("aria-label", "CDAQ"),
                ("width", "63"),
                ("height", "21"),
            ],
            Html::from([
                el(
                    "g",
                    &[("class", "on-light")],
                    Html::as_it_is(SPONSOR_ON_LIGHT),
                ),
                el("g", &on_dark, Html::as_it_is(SPONSOR_ON_DARK)),
            ]),
        );
        let brand = el(
            "div",
            &[("class", "brand")],
            Html::from([
                el(
                    "svg",
                    &[("aria-hidden", "true"), ("width", "32"), ("height", "32")],
                    Html::as_it_is(MARK),
                ),
                el("strong", &[], "hostmux"),
                el(
                    "span",
                    &[("class", "credit")],
                    Html::from([Html::from("built by "), sponsor]),
                ),
            ]),
        );
        if page.is_outside {
            return el("header", &[], brand);
        }
        let ways = el(
            "nav",
            &[("aria-label", "hostmux")],
            Html::from([
                el("a", &[("href", "/status")], "Status"),
                el("a", &[("href", "/")], "Set up"),
            ]),
        );
        let machine = self
            .machine
            .as_ref()
            .map(|name| el("span", &[("class", "machine")], name));
        let stop = el(
            "form",
            &[
                ("method", "post"),
                ("action", "/stop"),
                ("hx-post", "/stop"),
                ("hx-target", "body"),
                ("hx-disable", "find button"),
                ("hx-sync", "this:drop"),
            ],
            Html::from([
                ours(token),
                el("button", &[("class", "quiet")], "Stop this page"),
            ]),
        );
        let header = el(
            "header",
            &[],
            Html::from([
                brand,
                el(
                    "p",
                    &[("class", "where")],
                    "This page comes from your machine. A key that you type goes to its own \
                     marketplace and to nobody else.",
                ),
                ways,
                machine.into(),
                stop,
            ]),
        );
        let note = self
            .wizard
            .cannot_change()
            .map(|why| el("p", &[("class", "banner")], said(why)));
        Html::from([header, note.into()])
    }
}

fn title(page: &Page) -> String {
    format!("{} - hostmux", page.headline)
}

/// What shows that a form is ours.
fn ours(token: &str) -> Html {
    void(
        "input",
        &[("type", "hidden"), ("name", "token"), ("value", token)],
    )
}

/// What a screen is shown with again if it could not be taken, and the way back.
pub(super) struct Asked<'a> {
    pub(super) form: Option<&'a Form>,
    pub(super) wrongs: &'a [Wrong],
    pub(super) back: &'static str,
    pub(super) token: &'a str,
}

impl Asked<'_> {
    /// What is wrong with a field, if anything.
    pub(super) fn wrong(&self, field: &str) -> Option<&str> {
        let wrong = self.wrongs.iter().find(|wrong| wrong.field == field)?;
        Some(&wrong.says)
    }

    /// What to show in a field: what was typed, or what is known. It is never asked for a key.
    fn value<'b>(&'b self, field: &str, known: &'b str) -> &'b str {
        let typed = self.form.and_then(|form| form.get(field));
        typed.map_or(known, String::as_str)
    }

    fn is_ticked(&self, field: &str, known: bool) -> bool {
        match self.form {
            Some(form) => form.get(field).is_some_and(|value| value == "yes"),
            None => known,
        }
    }

    /// What is wrong, at the top, where the focus goes. Each leads to its field.
    pub(super) fn problem(&self) -> Option<Html> {
        if self.wrongs.is_empty() {
            return None;
        }
        let lines = self.wrongs.iter().map(|wrong| {
            let is_field = !wrong.field.starts_with("of:") && !FIELDLESS.contains(&&*wrong.field);
            let text = sentence_case(wrong.says.trim_end_matches('.'));
            let text = said(&format!("{text}."));
            let link = format!("#{}", id_of(&wrong.field));
            el(
                "li",
                &[],
                match is_field {
                    true => el("a", &[("href", &link)], text),
                    false => text,
                },
            )
        });
        Some(el(
            "div",
            &[("id", "problem"), ("class", "problem"), ("tabindex", "-1")],
            Html::from([
                el("h2", &[], "This is not done yet"),
                el("ul", &[], lines.collect::<Html>()),
            ]),
        ))
    }
}

/// What is wrong with all of a screen, and with no field of it.
const FIELDLESS: &[&str] = &["plan", "marketplaces", "what", "name"];

/// The name of a field as an id.
pub(super) fn id_of(field: &str) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    format!("f-{}", field.chars().map(plain).collect::<String>())
}

/// A form of ours. htmx sends it and shows the next screen in place. Without scripts the browser
/// does the same with whole pages.
pub(super) fn form(path: &str, asked: &Asked<'_>, inside: impl Into<Html>) -> Html {
    el(
        "form",
        &[
            ("method", "post"),
            ("action", path),
            ("hx-post", path),
            ("hx-target", "#page"),
            ("hx-swap", "outerHTML"),
            ("hx-disable", "find .next"),
            ("hx-sync", "this:drop"),
            ("autocomplete", "off"),
            // What is wrong is said by hostmux, for every browser in the same words.
            ("novalidate", ""),
        ],
        Html::from([ours(asked.token), inside.into()]),
    )
}

/// The way back and the way on.
fn ways(back: &str, next: &str) -> Html {
    el(
        "div",
        &[("class", "ways")],
        Html::from([
            el("a", &[("class", "button quiet"), ("href", back)], "Back"),
            el("button", &[("class", "next"), ("type", "submit")], next),
        ]),
    )
}

/// The same text with a capital at its start, unless the tool's own name is there, which has none.
pub(super) fn sentence_case(text: &str) -> String {
    if text.starts_with("hostmux") {
        return text.to_owned();
    }
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

/// The one sentence under a headline.
pub(super) fn sentence(text: &str) -> Html {
    el("p", &[("class", "sentence")], said(text))
}

/// What is said only to whoever opens it.
pub(super) fn more(what: &str, inside: impl Into<Html>) -> Html {
    el(
        "details",
        &[],
        Html::from([el("summary", &[], what), inside.into()]),
    )
}

/// A text for the host: a command is set as one. A marketplace's own words can be in it, so an
/// address leads nowhere, unless it is one of this project.
pub(super) fn said(text: &str) -> Html {
    set(text, &|address| {
        let rest = address.strip_prefix(REPOSITORY);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '#']))
    })
}

/// The same for a text that is wholly hostmux's own, as a recipe's or a risk's: each address in it
/// leads there.
pub(super) fn told(text: &str) -> Html {
    set(text, &|_| true)
}

fn set(text: &str, leads: &dyn Fn(&str) -> bool) -> Html {
    let parts = text.split('`').enumerate();
    let parts = parts.map(|(at, part)| match at % 2 {
        1 => el("code", &[], part),
        _ => linked(part, leads),
    });
    parts.collect()
}

fn linked(text: &str, leads: &dyn Fn(&str) -> bool) -> Html {
    let Some(at) = text.find("https://") else {
        return Html::from(text);
    };
    let (before, rest) = text.split_at(at);
    let is_end = |c: char| c.is_whitespace() || matches!(c, ')' | '"' | ',' | ';');
    let end = rest.find(is_end).unwrap_or(rest.len());
    let address = rest[..end].trim_end_matches('.');
    let about = [
        ("href", address),
        ("rel", "noreferrer"),
        ("target", "_blank"),
    ];
    let link = match leads(address) {
        true => el("a", &about, address),
        false => Html::from(address),
    };
    let rest = linked(&rest[address.len()..], leads);
    Html::from([Html::from(before), link, rest])
}

pub(super) fn list(class: &str, lines: impl IntoIterator<Item = Html>) -> Html {
    let lines = lines.into_iter().map(|line| el("li", &[], line));
    el("ul", &[("class", class)], lines.collect::<Html>())
}

/// A field for a value or a key, with its name, what it is and what is wrong with it.
pub(super) struct Field<'a> {
    pub(super) name: &'a str,
    pub(super) label: &'a str,
    pub(super) says: Html,
    pub(super) value: &'a str,
    pub(super) kind: &'static str,
    /// The keyboard of a phone.
    pub(super) mode: &'static str,
    /// Set before it.
    pub(super) unit: &'static str,
}

pub(super) fn field(it: Field<'_>, wrong: Option<&str>) -> Html {
    let id = id_of(it.name);
    let (hint, error) = (format!("{id}-says"), format!("{id}-wrong"));
    let has_hint = it.says != Html::default();
    let mut described = Vec::new();
    if wrong.is_some() {
        described.push(error.as_str());
    }
    if has_hint {
        described.push(hint.as_str());
    }
    let described = described.join(" ");
    let mut attributes: Vec<Attribute<'_>> = vec![
        ("id", &id),
        ("name", it.name),
        ("type", it.kind),
        ("autocomplete", "off"),
        ("spellcheck", "false"),
    ];
    if !it.value.is_empty() {
        attributes.push(("value", it.value));
    }
    if !it.mode.is_empty() {
        attributes.push(("inputmode", it.mode));
    }
    if !described.is_empty() {
        attributes.push(("aria-describedby", &described));
    }
    if wrong.is_some() {
        attributes.push(("aria-invalid", "true"));
    }
    let unit = (!it.unit.is_empty()).then(|| {
        el(
            "span",
            &[("class", "unit"), ("aria-hidden", "true")],
            it.unit,
        )
    });
    el(
        "div",
        &[("class", "field")],
        Html::from([
            el("label", &[("for", &id)], it.label),
            has_hint
                .then(|| el("p", &[("class", "hint"), ("id", &hint)], it.says))
                .into(),
            wrong
                .map(|why| el("p", &[("class", "wrong"), ("id", &error)], said(why)))
                .into(),
            el(
                "div",
                &[("class", "input")],
                Html::from([unit.into(), void("input", &attributes)]),
            ),
        ]),
    )
}

/// A box to tick or a circle to choose, with its words.
pub(super) fn choice(
    kind: &'static str,
    name: &str,
    value: &str,
    is_on: bool,
    class: &str,
    words: impl Into<Html>,
) -> Html {
    let id = match kind {
        "radio" => format!("{}-{value}", id_of(name)),
        _ => id_of(name),
    };
    let input = void(
        "input",
        &[
            ("type", kind),
            ("id", &id),
            ("name", name),
            ("value", value),
            ("class", class),
            when("checked", is_on),
        ],
    );
    let words = el("span", &[], words);
    el(
        "label",
        &[("class", "choice"), ("for", &id)],
        Html::from([input, words]),
    )
}

/// What is in the way, each with what to do.
fn in_the_way(troubles: &[Trouble]) -> Html {
    let lines = troubles.iter().map(|it| {
        let step = (!it.step.is_empty()).then(|| el("small", &[], format!(" ({})", it.step)));
        Html::from([said(&sentence_case(&it.in_words())), step.into()])
    });
    list("troubles", lines)
}

fn found(it: &OnMachine, has_run: bool, only_looks: bool) -> Page {
    let is_known = it.troubles.iter().any(|trouble| trouble.is_known);
    let headline = match (it.is_ready, it.other_run, is_known) {
        (true, ..) if !it.lacks.is_empty() => "Something is missing here, and setup can install it",
        (true, ..) => "This machine can be shared",
        (_, Some(_), _) => "Another setup is running",
        (_, None, true) => "This machine cannot be shared yet",
        (_, None, false) => "Whether this machine can be shared cannot be told",
    };
    let about = match (it.other_run, it.goes_on, it.is_set_up) {
        (Some(count), ..) => format!(
            "It was started at a terminal or on another page, and has written down {count} changes \
             so far."
        ),
        (_, true, _) => "An earlier setup was stopped before its end, and this one goes on from \
                         there."
            .to_owned(),
        (_, _, true) if it.is_ready => {
            "hostmux is set up here already. Only what is missing is done.".to_owned()
        }
        _ if it.has_installed && it.lacks.is_empty() => {
            "Setup has installed what was missing. Nothing else has changed yet, and nothing will \
             until you say yes to a plan."
                .to_owned()
        }
        _ => "Nothing has changed yet, and nothing will until you say yes to a plan.".to_owned(),
    };
    let fact = |name: &str, value: Html| {
        el(
            "div",
            &[],
            Html::from([el("dt", &[], name), el("dd", &[], value)]),
        )
    };
    let untold = |why: &String| said(&format!("Cannot be told: {why}"));
    let gpus = match &it.gpus {
        Ok(models) if models.is_empty() => Html::from("None"),
        Ok(models) => {
            let models = models
                .iter()
                .map(|(model, count)| format!("{count} \u{d7} {model}"));
            Html::from(models.collect::<Vec<_>>().join(", "))
        }
        Err(why) => match it.on_the_bus {
            Some(count) if count > 0 => Html::from(format!(
                "{count} of NVIDIA's, which no driver says more of yet"
            )),
            _ => untold(why),
        },
    };
    let in_use = match &it.in_use {
        Ok(0) => Html::from("None"),
        Ok(1) => Html::from("1 GPU"),
        Ok(count) => Html::from(format!("{count} GPUs")),
        Err(why) => untold(why),
    };
    let installed = match it.installed.is_empty() {
        true => "None".to_owned(),
        false => it.installed.join(", "),
    };
    let free = match &it.free_gb {
        Ok(free) => Html::from(format!("{free} GB")),
        Err(why) => untold(why),
    };
    let facts = el(
        "dl",
        &[("class", "facts")],
        Html::from([
            fact("GPUs", gpus),
            // Without a driver nobody uses one.
            match it.on_the_bus {
                None => fact("In use now", in_use),
                Some(_) => Html::from(""),
            },
            fact("Marketplaces here", Html::from(installed)),
            fact("Free disk", free),
        ]),
    );
    let next = match it.is_ready || only_looks {
        true => el(
            "a",
            &[("class", "button next"), ("href", "/marketplaces")],
            "Choose marketplaces",
        ),
        false => el(
            "a",
            &[("class", "button next"), ("href", "/")],
            "Look again",
        ),
    };
    let last = has_run.then(|| {
        el(
            "a",
            &[("class", "button quiet"), ("href", "/run")],
            "See the last run",
        )
    });
    let lacks = (it.is_ready && !it.lacks.is_empty()).then(|| {
        let lines = it.lacks.iter().map(|says| said(&format!("{says}.")));
        Html::from([
            el(
                "p",
                &[],
                "Setup does this first, each only after a yes of its own:",
            ),
            list("notes", lines),
        ])
    });
    let root = (!it.is_ready && !it.is_root)
        .then(|| sentence("Only root can read all of it. Start this page with `sudo hostmux ui`."));
    Page::new(
        "found",
        headline,
        [
            sentence(&about),
            (!it.troubles.is_empty())
                .then(|| in_the_way(&it.troubles))
                .into(),
            root.into(),
            lacks.into(),
            facts,
            el("div", &[("class", "ways")], Html::from([last.into(), next])),
        ],
    )
}

/// What sharing can cost on a marketplace, for whoever opens it.
pub(super) fn risks_of(row: &Row) -> Option<Html> {
    let lines = row.risks.iter().map(|risk| {
        let when = match risk.only_on_demand_first {
            true => "Only if on-demand renters go first: ",
            false => "",
        };
        let source = risk.source.as_deref().unwrap_or_default();
        told(&format!("{when}{} {source}", risk.says))
    });
    (!row.risks.is_empty()).then(|| more("What sharing can cost there", list("", lines)))
}

/// A marketplace in words.
pub(super) fn words(row: &Row) -> Html {
    let line = |text: &str| el("span", &[("class", "hint")], said(text));
    let own = row
        .label
        .as_deref()
        .map(|label| line(&sentence_case(label)));
    Html::from([
        el("strong", &[], &row.title),
        own.into(),
        row.is_installed.then(|| line("Installed here")).into(),
        row.says
            .as_deref()
            .map(|it| line(&sentence_case(it)))
            .into(),
    ])
}

/// The marketplaces that cannot be connected, in two groups. What is so for each one that comes
/// later is said once, so that the page stays short however many there are.
pub(super) fn others(rows: &[Row]) -> Html {
    let group = |id: &str, title: &str, says: Option<&str>, never_shares: bool| {
        let rows = rows.iter().filter(|row| !row.can_be_chosen);
        let rows = rows.filter(|row| row.never_shares == never_shares);
        let rows: Vec<Html> = rows.map(words).collect();
        (!rows.is_empty()).then(|| {
            el(
                "section",
                &[("aria-labelledby", id)],
                Html::from([
                    el("h2", &[("id", id)], title),
                    says.map(|says| el("p", &[("class", "hint")], says)).into(),
                    list("later", rows),
                ]),
            )
        })
    };
    Html::from([
        group(
            "later",
            "Coming soon",
            Some("This build cannot connect these yet."),
            false,
        )
        .into(),
        group("never", "Cannot share a machine", None, true).into(),
    ])
}

fn marketplaces(rows: &[Row], asked: &Asked<'_>) -> Page {
    let ready = rows.iter().filter(|row| row.can_be_chosen).map(|row| {
        let name = format!("of:{}", row.name);
        let is_on = asked.is_ticked(&name, row.is_chosen);
        el(
            "div",
            &[("class", "card")],
            Html::from([
                choice("checkbox", &name, "yes", is_on, "", words(row)),
                risks_of(row).into(),
            ]),
        )
    });
    let ready: Vec<Html> = ready.collect();
    let is_none = ready.is_empty();
    let boxes = match is_none {
        true => el("p", &[], "This build of hostmux can connect none."),
        false => el(
            "fieldset",
            &[],
            Html::from([
                el("legend", &[("class", "unseen")], "Marketplaces"),
                Html::from(ready),
            ]),
        ),
    };
    Page::new(
        "marketplaces",
        "Which marketplaces share this machine?",
        [
            asked.problem().into(),
            sentence(
                "Whoever rents a GPU first has it, and hostmux blocks it elsewhere until they leave.",
            ),
            form(
                "/marketplaces",
                asked,
                [boxes, others(rows), ways(asked.back, "Continue")],
            ),
        ],
    )
}

fn keys(all: &[KeysOf], asked: &Asked<'_>) -> Page {
    let titles: Vec<&str> = all.iter().map(|it| it.title.as_str()).collect();
    let parts = all.iter().map(|it| {
        let number = it.machine.as_ref().map(|machine| {
            field(
                Field {
                    name: &machine.field,
                    label: &format!("Its {} for this machine", machine.name),
                    says: told(&machine.says),
                    value: asked.value(&machine.field, &machine.value),
                    kind: "text",
                    mode: if machine.name == "number" {
                        "numeric"
                    } else {
                        ""
                    },
                    unit: "",
                },
                asked.wrong(&machine.field),
            )
        });
        let ports = it.ports.as_ref().map(|ports| {
            field(
                Field {
                    name: &ports.field,
                    label: &ports.name,
                    says: told(&ports.says),
                    value: asked.value(&ports.field, &ports.value),
                    kind: "text",
                    mode: "",
                    unit: "",
                },
                asked.wrong(&ports.field),
            )
        });
        let keys = it.keys.iter().map(|key| {
            // The field is always empty: what was typed is never sent back, right or wrong.
            let named = key.field.rsplit(':').next().unwrap_or_default();
            let named = named.replace('_', " ");
            let named = match named.ends_with("command") {
                true => named,
                false => format!("{named} key"),
            };
            let label = match key.is_given {
                true => format!("Another {named}"),
                false => format!("Your {named}"),
            };
            let shown = field(
                Field {
                    name: &key.field,
                    label: &label,
                    says: told(&format!("It is {}.", key.says)),
                    value: "",
                    kind: "password",
                    mode: "",
                    unit: "",
                },
                asked.wrong(&key.field),
            );
            match key.is_given {
                true => Html::from([
                    el(
                        "p",
                        &[("class", "given")],
                        Html::from([
                            Html::from(Html::as_it_is(TICK)),
                            Html::from(format!("hostmux has your {named}.")),
                        ]),
                    ),
                    more("Give another one", shown),
                ]),
                false => shown,
            }
        });
        let problem = it.problem.as_deref().filter(|_| asked.wrongs.is_empty());
        el(
            "section",
            &[("class", "card")],
            Html::from([
                el("h2", &[], &it.title),
                problem
                    .map(|why| el("p", &[("class", "wrong")], said(&format!("{why}."))))
                    .into(),
                number.into(),
                ports.into(),
                keys.collect::<Html>(),
            ]),
        )
    });
    Page::new(
        "keys",
        format!("Connect {}", titles.join(" and ")),
        [
            asked.problem().into(),
            sentence("hostmux shows no key again and asks its own marketplace alone with it."),
            form(
                "/keys",
                asked,
                [
                    parts.collect::<Html>(),
                    ways(asked.back, "Check and continue"),
                ],
            ),
        ],
    )
}

/// A value of a listing.
fn value(it: &ValueField, asked: &Asked<'_>, says: Html) -> Html {
    field(
        Field {
            name: &it.field,
            label: &it.name,
            says,
            value: asked.value(&it.field, &it.value),
            kind: if it.is_date { "date" } else { "text" },
            mode: if it.is_date { "" } else { "decimal" },
            unit: if it.is_price { "$" } else { "" },
        },
        asked.wrong(&it.field),
    )
}

fn listing(it: &ListingOf, asked: &Asked<'_>) -> Html {
    let word = |choice: ListingChoice| match (choice, it.can_list) {
        (ListingChoice::Keep, _) => "Keep my listing as it is",
        (ListingChoice::Change, true) => "Give my listing new values",
        (ListingChoice::Change, false) => "Show me what to change my listing to",
        (ListingChoice::Create, true) => "Make a listing for me",
        (ListingChoice::Create, false) => "Show me what to enter for a listing",
        (ListingChoice::Later, _) => "I make a listing later",
    };
    let known = it.offered.iter().find(|one| Some(one.choice) == it.answer);
    let answer = asked.value(&it.field, known.map_or("", |one| one.word));
    let choices = it.offered.iter().map(|one| {
        let class = match one.choice.has_values() {
            true => "has-values",
            false => "",
        };
        let is_on = answer == one.word;
        choice("radio", &it.field, one.word, is_on, class, word(one.choice))
    });
    let there = match (&it.there, it.is_known) {
        (Some(there), _) => said(&format!("{there}.")),
        (None, true) => Html::from("You have no listing there."),
        (None, false) => Html::from("Whether you have a listing there cannot be asked."),
    };
    let binds = it.commitments.iter();
    let binds =
        binds.map(|it| Html::from([el("strong", &[], &it.name), told(&format!(": {}", it.says))]));
    let commitments = it.commitments.iter();
    let commitments = commitments.map(|it| value(it, asked, Html::default()));
    let advanced = it.advanced.iter();
    let advanced: Vec<Html> = advanced
        .map(|it| value(it, asked, told(&format!("{}.", it.says))))
        .collect();
    let has_wrong = it
        .advanced
        .iter()
        .any(|it| asked.wrong(&it.field).is_some());
    let advanced = (!advanced.is_empty()).then(|| {
        el(
            "details",
            &[when("open", has_wrong)],
            Html::from([
                el("summary", &[], "Other values, which have usual ones"),
                Html::from(advanced),
            ]),
        )
    });
    let wrong = asked
        .wrong(&it.field)
        .map(|why| el("p", &[("class", "wrong")], said(why)));
    el(
        "fieldset",
        &[("class", "card"), ("id", &id_of(&it.field))],
        Html::from([
            el("legend", &[], &it.title),
            el("p", &[("class", "hint")], there),
            wrong.into(),
            choices.collect::<Html>(),
            el(
                "div",
                &[("class", "values")],
                Html::from([
                    commitments.collect::<Html>(),
                    (!it.commitments.is_empty())
                        .then(|| more("What this binds you to", list("", binds)))
                        .into(),
                    advanced.into(),
                ]),
            ),
        ]),
    )
}

fn price(it: &Prices, asked: &Asked<'_>) -> Page {
    let is_one = it.prices.len() == 1;
    let prices = it.prices.iter().map(|price| {
        let shown = ValueField {
            name: match is_one {
                true => "Dollars per GPU-hour".to_owned(),
                false => format!("Dollars per GPU-hour of a {}", price.name),
            },
            ..price.clone()
        };
        value(&shown, asked, Html::default())
    });
    let prices = el("div", &[("class", "card price")], prices.collect::<Html>());
    let listings = it.listings.iter().map(|it| listing(it, asked));
    Page::new(
        "price",
        "What does your listing say?",
        [
            asked.problem().into(),
            sentence("hostmux suggests no price and never changes yours."),
            form(
                "/price",
                asked,
                [
                    listings.collect::<Html>(),
                    prices,
                    ways(asked.back, "Continue"),
                ],
            ),
        ],
    )
}

fn priority(now: Priority, asked: &Asked<'_>) -> Page {
    let known = match now {
        Priority::NeverDisplace => "never_displace",
        Priority::OnDemandFirst => "on_demand_first",
    };
    let answer = asked.value("priority", known);
    let words = |title: &str, says: &str| {
        Html::from([
            el("strong", &[], title),
            el("span", &[("class", "hint")], says),
        ])
    };
    let one = |value: &str, words: Html| {
        el(
            "div",
            &[("class", "card")],
            choice("radio", "priority", value, answer == value, "", words),
        )
    };
    Page::new(
        "priority",
        "Who keeps a GPU that two renters want?",
        [
            asked.problem().into(),
            form(
                "/priority",
                asked,
                [
                    el(
                        "fieldset",
                        &[("id", &id_of("priority"))],
                        Html::from([
                            el("legend", &[("class", "unseen")], "Priority"),
                            one(
                                "never_displace",
                                words(
                                    "Whoever has it",
                                    "Nobody loses a GPU that they rented first.",
                                ),
                            ),
                            one(
                                "on_demand_first",
                                words(
                                    "An on-demand renter",
                                    "An interruptible renter of another marketplace makes way.",
                                ),
                            ),
                        ]),
                    ),
                    ways(asked.back, "Continue"),
                ],
            ),
        ],
    )
}

fn last(it: &LastQuestions, asked: &Asked<'_>) -> Page {
    let rehearse = it.rehearse.as_ref().map(|(is_on, says)| {
        let words = Html::from([
            el("strong", &[], "Show at the end that sharing works"),
            el(
                "span",
                &[("class", "hint")],
                "One free GPU or more cannot be rented meanwhile, for seconds or some minutes.",
            ),
        ]);
        let is_on = asked.is_ticked("rehearse", *is_on);
        el(
            "div",
            &[("class", "card")],
            Html::from([
                choice("checkbox", "rehearse", "yes", is_on, "", words),
                more("What happens", el("p", &[], said(says))),
            ]),
        )
    });
    let newer = it.look_for_newer.map(|is_on| {
        let words = Html::from([
            el("strong", &[], "Let `status` ask for newer versions"),
            el(
                "span",
                &[("class", "hint")],
                "GitHub then sees this machine's address and version.",
            ),
        ]);
        let is_on = asked.is_ticked("newer", is_on);
        el(
            "div",
            &[("class", "card")],
            Html::from([
                choice("checkbox", "newer", "yes", is_on, "", words),
                more(
                    "What else hostmux asks",
                    el(
                        "p",
                        &[],
                        said(
                            "It is the only thing that hostmux asks of anybody but a marketplace \
                             unless you run `hostmux upgrade`, and nothing is ever installed by it.",
                        ),
                    ),
                ),
            ]),
        )
    });
    let is_one = it.rehearse.is_none() || it.look_for_newer.is_none();
    Page::new(
        "last",
        match is_one {
            true => "One last question",
            false => "Two last questions",
        },
        [
            asked.problem().into(),
            sentence("What you do not tick is a no."),
            form(
                "/last",
                asked,
                [
                    rehearse.into(),
                    newer.into(),
                    ways(asked.back, "See the plan"),
                ],
            ),
        ],
    )
}

fn step(it: &ShownStep) -> Html {
    let changes = it.changes.iter().map(|change| {
        let values = change.values.iter().map(|value| said(value));
        let values = (!change.values.is_empty()).then(|| list("values-sent", values));
        Html::from([
            said(&format!("{}.", change.says.trim_end_matches('.'))),
            values.into(),
        ])
    });
    let undone = it.cannot_be_undone.as_ref().map(|why| {
        el(
            "p",
            &[("class", "final")],
            said(&format!("This cannot be undone: {why}.")),
        )
    });
    let risks = (!it.risks.is_empty()).then(|| {
        el(
            "p",
            &[("class", "hint")],
            format!("Risks: {}.", it.risks.join(", ")),
        )
    });
    Html::from([
        el("h3", &[], format!("{}.", it.says)),
        list("changes", changes),
        undone.into(),
        risks.into(),
    ])
}

/// The steps of a plan, by marketplace in the order in which they are done.
fn steps(groups: &[(String, Vec<ShownStep>)]) -> Html {
    // They are done in this order, so they are counted through all of it.
    let mut next = 1;
    let groups = groups.iter().map(|(title, steps)| {
        let start = next.to_string();
        next += steps.len();
        let steps = steps.iter().map(|it| el("li", &[], step(it)));
        Html::from([
            el("h2", &[], title),
            el(
                "ol",
                &[("class", "steps"), ("start", &start)],
                steps.collect::<Html>(),
            ),
        ])
    });
    groups.collect()
}

fn by_hand(all: &[ByHand]) -> Html {
    let parts = all.iter().map(|it| {
        let terms = it.terms.iter().map(|term| {
            Html::from([
                el("strong", &[], format!("{} = {}", term.field, term.value)),
                told(&format!(": {}. From: {}", term.says, term.from)),
            ])
        });
        let text = format!(
            "This build makes no listing on {}. Enter these values yourself, in {}:",
            it.marketplace, it.place
        );
        el(
            "section",
            &[("class", "card")],
            Html::from([
                el("h3", &[], format!("Your listing on {}", it.marketplace)),
                el("p", &[], said(&text)),
                list("values-sent", terms),
            ]),
        )
    });
    parts.collect()
}

/// The way to the question about the listing.
fn change_the_listing() -> Html {
    let attributes = [("class", "button quiet"), ("href", "/price")];
    el("a", &attributes, "Change my answer on the listing")
}

fn review(it: &Review, asked: &Asked<'_>) -> Page {
    let known = it.troubles.iter().any(|trouble| trouble.is_known);
    if !it.is_ready {
        let headline = match known {
            true => "This plan cannot be done yet",
            false => "Whether this plan can be done cannot be told",
        };
        return Page::new(
            "review",
            headline,
            [
                asked.problem().into(),
                sentence("Nothing was changed. Put this right, or go back and answer otherwise."),
                in_the_way(&it.troubles),
                steps(&it.groups),
                el(
                    "div",
                    &[("class", "ways")],
                    Html::from([
                        el(
                            "a",
                            &[("class", "button quiet"), ("href", "/marketplaces")],
                            "Change my answers",
                        ),
                        it.is_at_listing.then(change_the_listing).into(),
                        el(
                            "a",
                            &[("class", "button next"), ("href", "/review")],
                            "Look again",
                        ),
                    ]),
                ),
            ],
        );
    }
    let goes_on = it.goes_on.then(|| {
        el(
            "p",
            &[("class", "note")],
            "An earlier run was stopped before its end. This plan goes on from there.",
        )
    });
    let is_empty = it.groups.is_empty();
    let nothing = is_empty.then(|| el("p", &[], it.nothing));
    let done = (!is_empty && it.done > 0).then(|| {
        el(
            "p",
            &[],
            format!("{} other steps are done already.", it.done),
        )
    });
    let notes = (!it.notes.is_empty()).then(|| {
        Html::from([
            el("h2", &[], "Also"),
            list("notes", it.notes.iter().map(|note| said(note))),
        ])
    });
    let risks = it.risks.iter().map(|risk| {
        let name = format!("risk:{}", risk.id);
        let is_on = asked.is_ticked(&name, false);
        let words = format!("I accept this risk ({})", risk.id);
        let source = risk
            .source
            .as_deref()
            .map(|source| el("p", &[], told(source)));
        el(
            "div",
            &[("class", "card risk")],
            Html::from([
                el("h3", &[], format!("Risk on {}", risk.marketplace)),
                el("p", &[], told(&risk.says)),
                source.into(),
                choice("checkbox", &name, "yes", is_on, "", words),
            ]),
        )
    });
    let risks: Vec<Html> = risks.collect();
    let risks = (!risks.is_empty())
        .then(|| Html::from([el("h2", &[], "What it can cost you"), Html::from(risks)]));
    let replaced = it.replaced.iter().map(|it| {
        let name = format!("replace:{}", it.name);
        let is_on = asked.is_ticked(&name, false);
        el(
            "div",
            &[("class", "card")],
            choice("checkbox", &name, "yes", is_on, "", it.says.as_str()),
        )
    });
    let installs = it.installs.iter().map(|it| {
        let name = format!("install:{}", it.step);
        let is_on = asked.is_ticked(&name, false);
        let undone = it.cannot_be_undone.as_ref();
        let undone = undone.map(|why| format!("This cannot be undone: {why}."));
        let words = format!("Do this step, which hostmux cannot undo ({})", it.step);
        el(
            "div",
            &[("class", "card risk")],
            Html::from([
                el("p", &[], said(&format!("{}.", it.says))),
                undone
                    .map(|text| el("p", &[("class", "final")], said(&text)))
                    .into(),
                choice("checkbox", &name, "yes", is_on, "", words),
            ]),
        )
    });
    let installs: Vec<Html> = installs.collect();
    let installs = (!installs.is_empty())
        .then(|| Html::from([el("h2", &[], "What is installed"), Html::from(installs)]));
    let yes = it.has_work.then(|| {
        field(
            Field {
                name: "yes",
                label: "Type yes to do what this plan says",
                says: Html::default(),
                value: asked.value("yes", ""),
                kind: "text",
                mode: "",
                unit: "",
            },
            asked.wrong("yes"),
        )
    });
    let digest = void(
        "input",
        &[("type", "hidden"), ("name", "plan"), ("value", &it.digest)],
    );
    let end = match it.cannot_change {
        Some(why) => Html::from([
            el("p", &[("class", "note")], said(&format!("{why}."))),
            el(
                "div",
                &[("class", "ways")],
                el(
                    "a",
                    &[("class", "button quiet"), ("href", asked.back)],
                    "Back",
                ),
            ),
        ]),
        None => form(
            "/review",
            asked,
            [
                digest,
                risks.clone().into(),
                replaced.collect::<Html>(),
                installs.clone().into(),
                yes.into(),
                ways(
                    asked.back,
                    match it.has_work {
                        true => "Do what the plan says",
                        false => "Finish",
                    },
                ),
            ],
        ),
    };
    let headline = match it.has_work {
        true => "Read the plan, then say yes",
        false => "There is nothing to change",
    };
    Page::new(
        "review",
        headline,
        [
            asked.problem().into(),
            sentence("Nothing has changed yet. This is all that setup does."),
            goes_on.into(),
            steps(&it.groups),
            nothing.into(),
            done.into(),
            by_hand(&it.by_hand),
            notes.into(),
            end,
        ],
    )
}

fn rail(groups: &[(String, Vec<RailLine>)]) -> Html {
    let parts = groups.iter().filter(|(_, lines)| !lines.is_empty());
    let parts = parts.map(|(title, lines)| {
        let lines = lines.iter().map(|line| {
            let (mark, class) = match line.waits {
                true => (RING, "waits"),
                false => (DOT, ""),
            };
            el(
                "li",
                &[("class", class)],
                Html::from([
                    Html::from(Html::as_it_is(mark)),
                    el("span", &[], &line.says),
                ]),
            )
        });
        Html::from([el("h3", &[], title), el("ul", &[], lines.collect::<Html>())])
    });
    let all = groups.iter().flat_map(|(_, lines)| lines);
    let (waits, written): (Vec<_>, Vec<_>) = all.partition(|line| line.waits);
    let count = format!(
        "{} of {} steps written",
        written.len(),
        written.len() + waits.len()
    );
    el(
        "aside",
        &[("aria-labelledby", "rail")],
        Html::from([
            el("h2", &[("id", "rail")], "The plan"),
            el("p", &[("class", "hint")], count),
            parts.collect::<Html>(),
        ]),
    )
}

/// The steps of a run with how far each is, in words and not by a colour alone.
fn progress(it: &RunShown) -> Html {
    let lines = it.steps.iter().map(|(whose, says, how)| {
        let (mark, word, class) = match how {
            How::Done => (TICK, "Done", "done"),
            How::Now => (DOT, "Now", "now"),
            How::Waits => (RING, "Waits", "waits"),
            How::Stopped => (CROSS, "Stopped", "stopped"),
        };
        el(
            "li",
            &[("class", class)],
            Html::from([
                Html::from(Html::as_it_is(mark)),
                el(
                    "span",
                    &[],
                    Html::from([brief(says).into(), el("span", &[("class", "hint")], whose)]),
                ),
                el("span", &[("class", "state")], word),
            ]),
        )
    });
    el("ol", &[("class", "progress")], lines.collect::<Html>())
}

/// A run, while it goes on and at its end.
pub(super) fn run(it: &RunShown) -> Page {
    if let Some(end) = &it.end {
        return ended(it, end);
    }
    let done = it.steps.iter().filter(|(_, _, how)| *how == How::Done);
    let (done, all) = (done.count(), it.steps.len());
    let now = it.steps.iter().find(|(_, _, how)| *how == How::Now);
    let headline = match (it.is_rehearsing, now) {
        (true, _) => "Showing that sharing works".to_owned(),
        (false, Some((_, says, _))) => brief(says),
        (false, None) if all > 0 && done == all => "Looking at how it stands now".to_owned(),
        (false, None) => "Starting".to_owned(),
    };
    let count = format!("{done} of {all} steps are done.");
    let notes = it.notes.iter().map(|note| said(&format!("{note}.")));
    let notes = (!it.notes.is_empty()).then(|| list("notes", notes));
    let mut page = Page::new(
        "run",
        headline.clone(),
        [
            sentence(
                "You can close this page: setup goes on as long as `hostmux ui` runs, and this \
                 page shows it again.",
            ),
            el(
                "p",
                &[("role", "status"), ("class", "count")],
                format!("{headline}. {count}"),
            ),
            bar(done, all),
            notes.into(),
            progress(it),
        ],
    );
    page.live = Some(RUN);
    page
}

/// A bar for the eye. The words beside it say the same.
fn bar(done: usize, all: usize) -> Html {
    let (done, all) = (done.to_string(), all.max(1).to_string());
    el(
        "progress",
        &[("value", &done), ("max", &all), ("aria-hidden", "true")],
        "",
    )
}

fn answer(it: &Answer) -> Html {
    let (mark, class) = match it.state {
        Standing::Ready => (TICK, "card ready"),
        Standing::NeedsAttention => (DOT, "card look"),
        Standing::Failed | Standing::NotInThisBuild => (RING, "card look"),
    };
    let terms = it.terms.iter().map(|term| {
        Html::from([
            el("strong", &[], format!("{} = {}", term.field, term.value)),
            told(&format!(": {}. From: {}", term.says, term.from)),
        ])
    });
    let waits = it.waits.iter().map(|wait| {
        let whose = match wait.who.as_str() {
            "you" => "Your move".to_owned(),
            who => format!("{who}'s move"),
        };
        el("p", &[], said(&format!("{whose}: {}.", wait.what)))
    });
    let notes = it.notes.iter();
    let notes = notes.map(|note| el("p", &[("class", "hint")], said(&format!("{note}."))));
    el(
        "section",
        &[("class", class)],
        Html::from([
            el(
                "h2",
                &[],
                Html::from([Html::from(Html::as_it_is(mark)), Html::from(&it.title)]),
            ),
            el("p", &[], said(&format!("{}.", it.says))),
            waits.collect::<Html>(),
            notes.collect::<Html>(),
            (!it.terms.is_empty())
                .then(|| more("The listing", list("values-sent", terms)))
                .into(),
        ]),
    )
}

fn ended(it: &RunShown, end: &End) -> Page {
    use crate::setup::page::Shown;
    let rehearsed = end.rehearsal.as_ref().map(|(how, _)| *how);
    // Only what was seen is said. A machine that is set up is not yet one that is shared.
    let headline = match (end.how, rehearsed) {
        (Ended::NotBegun, _) => "Nothing was changed",
        (Ended::Stopped, _) => "Setup stopped on its way",
        (Ended::Installed, _) => "This part of setup is done",
        (_, Some(Shown::Failed)) => "This machine is set up, and sharing does not work yet",
        (_, Some(Shown::Unclear)) => {
            "This machine is set up, and whether sharing works is not told"
        }
        (Ended::Done, Some(Shown::Passed)) => "This machine is shared",
        (Ended::Done, _) if end.is_connected => "This machine is set up",
        (Ended::Done, _) => "hostmux is set up, and no GPU is shared",
        (Ended::DoneAndMore, _) => "This machine is set up, and something is left to look at",
    };
    let about = match end.how {
        Ended::NotBegun => "The plan was not done, for this reason:",
        Ended::Stopped => {
            "Nothing of what was done is lost. Setup goes on from there once this is put right."
        }
        Ended::Installed => end.next.as_deref().unwrap_or_default(),
        _ if end.answers.iter().any(|it| it.state != Standing::Ready) => {
            "Each marketplace says below what it waits for."
        }
        _ => "`hostmux status` says at any time how it stands.",
    };
    let trouble = (!end.trouble.is_empty()).then(|| {
        el(
            "div",
            &[("class", "problem")],
            end.trouble
                .iter()
                .map(|text| el("p", &[], said(&sentence_case(text))))
                .collect::<Html>(),
        )
    });
    let rehearsal = end.rehearsal.as_ref().map(|(how, says)| {
        let class = match how {
            Shown::Passed => "card ready",
            _ => "card look",
        };
        let says = says.iter().map(|text| el("p", &[], said(text)));
        el(
            "section",
            &[("class", class)],
            Html::from([el("h2", &[], "The rehearsal"), says.collect::<Html>()]),
        )
    });
    let revoke = (!end.to_revoke.is_empty()).then(|| {
        el(
            "section",
            &[("class", "card look")],
            Html::from([
                el("h2", &[], "Keys to revoke"),
                list("notes", end.to_revoke.iter().map(|text| told(text))),
            ]),
        )
    });
    let steps = (!it.steps.is_empty()).then(|| match end.how {
        Ended::Stopped => progress(it),
        _ => more("What was done", progress(it)),
    });
    let notes =
        (!end.notes.is_empty()).then(|| list("notes", end.notes.iter().map(|text| said(text))));
    let link = |class, path, words: &str| el("a", &[("class", class), ("href", path)], words);
    let ways = match end.how {
        Ended::NotBegun | Ended::Stopped => Html::from([
            link("button quiet", "/", "Look at the machine"),
            end.is_at_listing.then(change_the_listing).into(),
            link("button next", "/review", "See the plan as it is now"),
        ]),
        Ended::Installed => link("button next", "/", "Go on with setup"),
        _ => link("button next", "/status", "See how it stands"),
    };
    Page::new(
        "ended",
        headline,
        [
            sentence(about),
            trouble.into(),
            end.answers.iter().map(answer).collect::<Html>(),
            rehearsal.into(),
            by_hand(&end.by_hand),
            revoke.into(),
            steps.into(),
            notes.into(),
            el("div", &[("class", "ways")], ways),
        ],
    )
}

/// The page behind the link.
pub(super) fn entrance(code: &str) -> Page {
    let input = void(
        "input",
        &[("type", "hidden"), ("name", "code"), ("value", code)],
    );
    let form = el(
        "form",
        &[("method", "post"), ("action", "/open")],
        Html::from([
            input,
            el(
                "button",
                &[("class", "next"), ("type", "submit")],
                "Open the page",
            ),
        ]),
    );
    Page::new(
        "open",
        "hostmux on this machine",
        [
            sentence("The link works once. This browser can use the page from then on."),
            form,
        ],
    )
    .outside()
}

/// Said to whoever has no session, and to whoever has a link that was used.
pub(super) fn no_way_in() -> Page {
    Page::new(
        "closed",
        "This link does not work any more",
        [sentence(
            "Go back to the browser that opened it, or stop `hostmux ui` where it runs and start \
             it again: it prints a new link.",
        )],
    )
    .outside()
}

/// Said for a path that is none of ours.
pub(super) fn nowhere() -> Page {
    Page::new(
        "nowhere",
        "There is no such page",
        [el(
            "div",
            &[("class", "ways")],
            el(
                "a",
                &[("class", "button next"), ("href", "/")],
                "Go to setup",
            ),
        )],
    )
}

/// The last page.
pub(super) fn stopped() -> Page {
    Page::new(
        "stopped",
        "This page was stopped",
        [sentence(
            "Keys that you typed here are forgotten. `sudo hostmux ui` starts it again, and \
             `hostmux status` says how the machine stands.",
        )],
    )
    .outside()
}

/// The licences of what the program has of others.
pub(super) fn licences() -> Page {
    let parts = LICENCES
        .iter()
        .map(|(name, text)| more(name, el("pre", &[("tabindex", "0")], *text)));
    Page::new(
        "licences",
        "Licences",
        [
            sentence(
                "hostmux is under the GNU General Public License, version 3. These are in it, too:",
            ),
            parts.collect::<Html>(),
        ],
    )
}
