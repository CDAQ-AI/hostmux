//! The page on usage: which marketplace had the GPUs and when, and what that earned, in six views.
//!
//! What is shown comes from [`crate::setup::figures`], which has it from the coordinator as
//! `hostmux usage` does. Each view is an address, so that it works without scripts, and with them
//! htmx puts it in the place of the one before.

use super::charts::{self, Ink, Running, Scale, Unknown};
use super::html::{Html, el};
use super::pages::{Live, Page, list, more, said, sentence, told};
use super::status::Desk;
use crate::clock::Timestamp;
use crate::digest::sha256;
use crate::setup::Rows;
use crate::setup::figures::{
    self, Block, CHARTED, Column, Figures, Measure, Money, On, Period, Read, Said, Size, Strip,
    Sum, Who, full, hours, long, moment, percent, short, weekday,
};
use crate::setup::glance::{Glance, GpuNow, Tenant};
use crate::usage::{Day, Month};

/// Where the page is, and where the table for a spreadsheet is.
pub(super) const PATH: &str = "/usage";
pub(super) const CSV: &str = "/usage.csv";

/// The most rentals in one table of the page.
const MOST_ROWS: usize = 200;

/// The six views, in their order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    Marketplaces,
    Days,
    Trend,
    Timeline,
    Calendar,
    Payouts,
}

impl View {
    const ALL: [Self; 6] = [
        Self::Marketplaces,
        Self::Days,
        Self::Trend,
        Self::Timeline,
        Self::Calendar,
        Self::Payouts,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Marketplaces => "marketplaces",
            Self::Days => "days",
            Self::Trend => "trend",
            Self::Timeline => "timeline",
            Self::Calendar => "calendar",
            Self::Payouts => "payouts",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Marketplaces => "Marketplaces",
            Self::Days => "Days",
            Self::Trend => "Trend",
            Self::Timeline => "Timeline",
            Self::Calendar => "Calendar",
            Self::Payouts => "Payouts",
        }
    }

    const fn sign(self) -> &'static str {
        match self {
            Self::Marketplaces => "M4 6h16M4 12h16M4 18h16",
            Self::Days => "M6 20v-8M12 20V4M18 20v-5",
            Self::Trend => "M3 17l6-6 4 4 8-9",
            Self::Timeline => "M3 8h7M14 8h7M3 16h4M11 16h10",
            Self::Calendar => "M5 6h14v14H5zM5 10h14M9 3v5M15 3v5",
            Self::Payouts => "M4 6h16v13H4zM14 12h6",
        }
    }

    /// The table that has the figures of it.
    const fn rows(self) -> Rows {
        match self {
            Self::Marketplaces | Self::Payouts => Rows::Marketplaces,
            Self::Days | Self::Trend | Self::Calendar => Rows::Days,
            Self::Timeline => Rows::Rentals,
        }
    }
}

/// What the page is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) view: View,
    pub(super) measure: Measure,
    pub(super) period: Period,
    /// The month of the calendar, if it is not that of the day.
    month: Option<Month>,
    /// The day that is open in it.
    day: Option<Day>,
}

impl Asked {
    /// Reads the part of an address after its `?`. What makes no sense is as if it were not there.
    pub(super) fn read(query: &str) -> Self {
        let form = super::form::read(query.as_bytes()).unwrap_or_default();
        let given = |name: &str| form.get(name).map_or("", String::as_str);
        let view = View::ALL.into_iter().find(|it| it.name() == given("view"));
        let period = Period::ALL.into_iter();
        let period = period.into_iter().find(|it| it.name() == given("period"));
        let view = view.unwrap_or_default();
        let is_calendar = view == View::Calendar;
        Self {
            view,
            measure: match given("measure") {
                "earned" => Measure::Earned,
                _ => Measure::Hours,
            },
            period: period.unwrap_or_default(),
            month: Month::try_from(given("month").to_owned())
                .ok()
                .filter(|_| is_calendar),
            day: Day::try_from(given("day").to_owned())
                .ok()
                .filter(|_| is_calendar),
        }
    }

    /// The day of the calendar that the coordinator is asked for beside the period.
    pub(super) fn day(&self, it: &Figures) -> Option<Day> {
        if self.view != View::Calendar {
            return None;
        }
        let is_there = |day: &Day| (it.answer.from..=it.answer.to).contains(day);
        let day = self.day.filter(is_there);
        // Another month opens with its last day.
        let of_month = self.month.and_then(|month| {
            let days = it.days.iter().rev().map(|it| it.first);
            days.into_iter().find(|day| month_of(*day) == month)
        });
        day.or(of_month).or(Some(it.answer.to))
    }

    fn query(&self) -> String {
        let measure = match self.measure {
            Measure::Hours => "hours",
            Measure::Earned => "earned",
        };
        let mut query = format!(
            "view={}&measure={measure}&period={}",
            self.view.name(),
            self.period.name()
        );
        if let Some(month) = self.month {
            query.push_str(&format!("&month={month}"));
        }
        if let Some(day) = self.day {
            query.push_str(&format!("&day={day}"));
        }
        query
    }

    /// The address that shows this again.
    pub(super) fn address(&self) -> String {
        format!("{PATH}?{}", self.query())
    }

    fn with_view(self, view: View) -> Self {
        Self {
            view,
            month: None,
            day: None,
            ..self
        }
    }
}

/// The table of a view, for a spreadsheet, and a name for its file.
pub(super) fn csv(asked: &Asked, it: &Figures) -> (String, Vec<u8>) {
    let name = match asked.view.rows() {
        Rows::Marketplaces => "marketplaces",
        Rows::Days => "days",
        Rows::Rentals => "rentals",
    };
    let (from, to) = (it.answer.from, it.answer.to);
    let name = format!("hostmux-{name}-{from}-{to}.csv");
    (name, it.csv(asked.view.rows()))
}

fn month_of(day: Day) -> Month {
    Month::of(Timestamp::from_unix(day.start()))
}

/// The way between how the machine stands and what it was used for.
pub(super) fn switch(is_usage: bool) -> Html {
    let way = |path, words, is_here| choice("", path, is_here, words);
    let ways = [
        way("/status", "Now", !is_usage),
        way(PATH, "Usage", is_usage),
    ];
    el(
        "nav",
        &[("class", "switch"), ("aria-label", "Now or usage")],
        Html::from(ways),
    )
}

fn choice(id: &str, path: &str, is_here: bool, inside: impl Into<Html>) -> Html {
    let mut about = vec![("href", path)];
    if !id.is_empty() {
        about.push(("id", id));
    }
    if is_here {
        about.push(("aria-current", "true"));
    }
    el("a", &about, inside)
}

/// Why something is not there, as a sentence.
pub(super) fn sentence_of(why: &str) -> String {
    format!("{}.", super::sentence_case(why.trim_end_matches('.')))
}

/// A page that says why there is nothing to show. It is drawn as soon as there is something.
pub(super) fn silent(asked: &Asked, why: &str) -> Page {
    let why = said(&sentence_of(why));
    let mut page = Page::new("usage", "The usage cannot be shown", el("p", &[], why));
    page.above = Some(switch(true));
    page.live = Some(Live::usage(asked.address(), String::new()));
    page.address = Some(asked.address());
    page
}

/// What the card says while the page is told of changes, or why nobody knows who has the GPUs.
pub(super) fn now(glance: &Glance) -> Result<String, String> {
    match glance.gpus {
        Some(_) => Ok(format!("Live. Updated {}.", clock_time(glance.at))),
        None => Err(glance.headline.clone()),
    }
}

/// The time alone. The day is that of everybody who looks at the page.
fn clock_time(at: Timestamp) -> String {
    let at = at.to_string();
    let time = at.split_once('T').map_or(&*at, |it| it.1);
    format!("{} UTC", time.trim_end_matches('Z'))
}

/// What the page is drawn from, in short: who has each GPU, when the earnings were read, and the
/// minute, because the figures of the day that is going on grow with it. How long a GPU has been
/// had is not in it. The page counts that by itself.
pub(super) fn seen(glance: &Glance, it: &Figures) -> String {
    let gpus = glance.gpus.iter().flatten();
    let gpus = gpus.map(|gpu| (&gpu.id, &gpu.name, &gpu.who, gpu.lasts_s.is_some()));
    let gpus: Vec<_> = gpus.collect();
    let minute = glance.at.unix() / 60;
    sha256(format!("{minute} {gpus:?} {}", it.last_reads()).as_bytes())
}

/// How long something has lasted, to the second. `usage.js` counts on in the same form.
fn counted(seconds: u64) -> String {
    let (days, hours) = (seconds / 86_400, seconds / 3600 % 24);
    let days = match days {
        0 => String::new(),
        days => format!("{days} d "),
    };
    format!(
        "{days}{hours:02}:{:02}:{:02}",
        seconds / 60 % 60,
        seconds % 60
    )
}

/// What is on a column, and what is said of it.
type Drawn = (Vec<(Ink, f64)>, String);

/// What the views are made with.
struct Shown<'a> {
    desk: &'a Desk<'a>,
    asked: Asked,
    it: &'a Figures,
    gpus: &'a [GpuNow],
}

/// The page. `opened` is the day that is open in the calendar.
pub(super) fn usage(
    desk: &Desk<'_>,
    asked: Asked,
    it: &Figures,
    opened: Option<&Figures>,
    glance: &Glance,
) -> Page {
    let gpus = glance.gpus.as_deref().unwrap_or_default();
    let shown = Shown {
        desk,
        asked,
        it,
        gpus,
    };
    let view = match asked.view {
        View::Marketplaces => shown.marketplaces(),
        View::Days => shown.days(),
        View::Trend => shown.trend(),
        View::Timeline => shown.timeline(),
        View::Calendar => shown.calendar(opened),
        View::Payouts => shown.payouts(),
    };
    let tab = format!("tab-{}", asked.view.name());
    let view = el(
        "div",
        &[
            ("id", "view"),
            ("role", "tabpanel"),
            ("aria-labelledby", &tab),
            ("tabindex", "0"),
        ],
        view,
    );
    let mut page = Page::new(
        "usage",
        it.headline(asked.period, asked.measure),
        [
            charts::patterns(),
            el(
                "div",
                &[("class", "tops")],
                Html::from([shown.tiles(), shown.card(glance)]),
            ),
            shown.tabs(),
            view,
            shown.notes(),
            shown.about(),
        ],
    );
    page.above = Some(Html::from([switch(true), shown.periods()]));
    let seen = match glance.gpus {
        Some(_) => seen(glance, it),
        None => String::new(),
    };
    page.live = Some(Live::usage(asked.address(), seen));
    page.address = Some(asked.address());
    page
}

fn ink(who: &Who) -> Ink {
    Ink::Of(who.place)
}

fn hatched(who: &Who) -> Ink {
    Ink::Estimate(who.place)
}

/// A length of time as it stands in a table, or that there is none.
fn length(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "-".to_owned(), long)
}

#[allow(clippy::cast_precision_loss)]
const fn real(seconds: u64) -> f64 {
    seconds as f64
}

/// A table of figures with a name. The first cell of a row is what the row is about.
fn table(name: &str, head: &[String], rows: impl IntoIterator<Item = Vec<Html>>) -> Html {
    table_of("grid figures", name, head, rows)
}

/// The same with words in most of its cells.
fn table_of_words(name: &str, head: &[String], rows: impl IntoIterator<Item = Vec<Html>>) -> Html {
    table_of("grid figures words", name, head, rows)
}

fn table_of(
    class: &str,
    name: &str,
    head: &[String],
    rows: impl IntoIterator<Item = Vec<Html>>,
) -> Html {
    let head = head.iter().map(|it| el("th", &[("scope", "col")], it));
    let rows = rows.into_iter().map(|row| {
        let cells = row.into_iter().enumerate().map(|(at, cell)| match at {
            0 => el("th", &[("scope", "row")], cell),
            _ => el("td", &[], cell),
        });
        el("tr", &[], cells.collect::<Html>())
    });
    let table = el(
        "table",
        &[],
        Html::from([
            el("caption", &[("class", "unseen")], name),
            el("thead", &[], el("tr", &[], head.collect::<Html>())),
            el("tbody", &[], rows.collect::<Html>()),
        ]),
    );
    el(
        "div",
        &[
            ("class", class),
            ("role", "region"),
            ("aria-label", name),
            ("tabindex", "0"),
        ],
        table,
    )
}

fn heads(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

fn title(words: &str) -> Html {
    el("h2", &[], words)
}

fn legend(all: impl IntoIterator<Item = (Ink, String)>) -> Html {
    let all = all.into_iter();
    list(
        "legend",
        all.map(|(ink, words)| Html::from([charts::swatch(ink), Html::from(words)])),
    )
}

/// The days that a column is of.
fn span(column: &Column) -> String {
    match column.first == column.last {
        true => full(column.first),
        false => format!("{} to {}", short(column.first), short(column.last)),
    }
}

impl Shown<'_> {
    fn periods(&self) -> Html {
        let all = Period::ALL.into_iter().map(|period| {
            // A month or a day that the other one does not have is not asked for.
            let asked = Asked {
                period,
                ..self.asked.with_view(self.asked.view)
            };
            let is_here = period == self.asked.period;
            let id = format!("period-{}", period.name());
            choice(&id, &asked.address(), is_here, period.title())
        });
        el(
            "nav",
            &[("class", "switch"), ("aria-label", "Period")],
            all.collect::<Html>(),
        )
    }

    fn tiles(&self) -> Html {
        let it = self.it;
        let tile = |measure: Measure, id: &str, name: &str, big: Html, more: Vec<String>| {
            let is_here = measure == self.asked.measure;
            let path = Asked {
                measure,
                ..self.asked
            };
            let path = path.address();
            let mut about = vec![("class", "tile"), ("id", id), ("href", path.as_str())];
            if is_here {
                about.push(("aria-current", "true"));
            }
            let chosen = is_here.then(|| el("span", &[("class", "chosen")], "In the charts"));
            let more = more.iter().map(|it| el("span", &[("class", "hint")], it));
            let inside = [
                el("span", &[("class", "name")], name),
                chosen.into(),
                el("strong", &[("data-figure", id)], big),
                more.collect(),
            ];
            el("a", &about, Html::from(inside))
        };
        let of = |all: String| el("small", &[], format!(" of {all}"));
        let taken = it.hours(it.taken_s());
        let mut rented = vec![Html::from(taken.brief())];
        let mut says = Vec::new();
        if it.has_record() {
            rented.push(of(hours(it.all_s())));
            let idle = it.hours(it.answer.total.idle_s).brief();
            let share = it.share(it.taken_s());
            says.push(format!("{share} of the recorded time. {idle} idle."));
        }
        says.extend(match it.has_record() {
            true => taken.lacks().map(|lacks| format!("{lacks}.")),
            false => Some("Nothing was recorded.".to_owned()),
        });
        let rented = Html::from(rented);
        let earned = it.earned();
        let big = it.dollars().brief();
        let mut money = Vec::new();
        match &earned {
            Some(sum) if sum.has_estimate() => {
                let reported = sum.amount - sum.estimated;
                money.push(format!(
                    "{} reported, {} estimated.",
                    reported.shown(),
                    sum.estimated.shown()
                ));
            }
            Some(_) => money.push("All of it is reported by the marketplaces.".to_owned()),
            None => {}
        }
        for who in it.who.iter().filter(|who| who.charted().is_some()) {
            if let Some(lacks) = who.earned(Sum::text).lacks() {
                money.push(format!("{}: {}.", who.title, figures::small(lacks)));
            }
        }
        if it.earned_before_record() {
            money.push("Some of it is of days before the record began.".to_owned());
        }
        for other in it.earned_otherwise() {
            money.push(format!("Beside it {}.", other.in_words()));
        }
        let without: Vec<&str> = it
            .who
            .iter()
            .filter(|who| who.sum().is_none() && who.rented_s > 0)
            .map(|who| who.title.as_str())
            .collect();
        if !without.is_empty() {
            money.push(format!(
                "Without {}, of which there is no figure.",
                without.join(", ")
            ));
        }
        el(
            "nav",
            &[("class", "tiles"), ("aria-label", "What the charts show")],
            Html::from([
                tile(
                    Measure::Hours,
                    "tile-hours",
                    "GPU-hours rented",
                    rented,
                    says,
                ),
                tile(Measure::Earned, "tile-earned", "Earned", big.into(), money),
            ]),
        )
    }

    /// Who has each GPU now, and for how long. No amount is in it: what was earned is known only
    /// when a marketplace is asked.
    fn card(&self, glance: &Glance) -> Html {
        let rows = self.gpus.iter().map(|gpu| {
            let swatch = match &gpu.tenant {
                Tenant::Nobody => charts::swatch(Ink::Idle),
                Tenant::Kept => charts::swatch(Ink::Kept),
                Tenant::Renter(name) => {
                    let place = self.it.who.iter().find(|who| who.name == *name);
                    charts::swatch(Ink::Of(place.and_then(|who| who.place)))
                }
                // Its place stays empty.
                Tenant::Untold => el("span", &[], ""),
            };
            let lasts = match gpu.lasts_s {
                Some(seconds) => el("span", &[("class", "lasts")], counted(seconds)),
                None => el(
                    "span",
                    &[("class", "lasts not-known")],
                    "Since when is not known",
                ),
            };
            Html::from([
                el("span", &[("class", "gpu")], &gpu.name),
                swatch,
                el(
                    "span",
                    &[("class", "who"), ("data-figure", &gpu.id)],
                    &gpu.who,
                ),
                lasts,
            ])
        });
        let rows = match &glance.gpus {
            Some(_) => list("now", rows),
            None => el("p", &[], "Who has the GPUs now cannot be told."),
        };
        let at = glance.at.to_string();
        let as_of = [("id", "as-of"), ("class", "hint"), ("data-at", at.as_str())];
        let as_of = el("p", &as_of, format!("As of {}.", clock_time(glance.at)));
        el(
            "section",
            &[("class", "live"), ("aria-label", "Who has the GPUs now")],
            Html::from([as_of, rows]),
        )
    }

    fn tabs(&self) -> Html {
        let tabs = View::ALL.into_iter().map(|view| {
            let id = format!("tab-{}", view.name());
            let path = self.asked.with_view(view).address();
            let is_here = view == self.asked.view;
            let about = [
                ("id", id.as_str()),
                ("role", "tab"),
                ("href", path.as_str()),
                ("aria-selected", if is_here { "true" } else { "false" }),
                ("aria-controls", "view"),
            ];
            let sign = [
                ("viewBox", "0 0 24 24"),
                ("width", "20"),
                ("height", "20"),
                ("aria-hidden", "true"),
            ];
            let sign = el("svg", &sign, el("path", &[("d", view.sign())], ""));
            el(
                "a",
                &about,
                Html::from([sign, el("span", &[], view.title())]),
            )
        });
        let tabs = el(
            "div",
            &[
                ("class", "tabs"),
                ("role", "tablist"),
                ("aria-label", "Views"),
            ],
            tabs.collect::<Html>(),
        );
        let path = format!("{CSV}?{}", self.asked.query());
        let about = [("class", "csv"), ("href", path.as_str()), ("download", "")];
        let csv = el("a", &about, "Download as CSV");
        el("div", &[("class", "views")], Html::from([tabs, csv]))
    }

    /// What is wrong with the record or with a marketplace's figures.
    fn notes(&self) -> Html {
        let notes = self.it.notes.iter().map(|text| said(text));
        let old = self.reads().filter(|(_, read)| read.is_old);
        let old = old.map(|(_, read)| said(&read.says));
        let all: Vec<Html> = notes.chain(old).collect();
        match all.is_empty() {
            true => Html::default(),
            false => el("div", &[("class", "note")], list("notes", all)),
        }
    }

    fn reads(&self) -> impl Iterator<Item = (&Who, &Read)> {
        self.it.who.iter().filter_map(|who| match &who.money {
            Money::Read(read) => Some((who, &**read)),
            _ => None,
        })
    }

    /// Where the figures are from, and what the host can have done about them.
    fn about(&self) -> Html {
        let foot = "Hours come from hostmux's own record on this machine, in days and times of UTC. \
                    Earnings are what each marketplace says. None of this leaves your machine.";
        let words = self.reads().filter(|(_, read)| !read.is_old);
        let words: Vec<Html> = words.map(|(_, read)| said(&read.says)).collect();
        let words =
            (!words.is_empty()).then(|| more("What each marketplace says", list("notes", words)));
        let ways = self.desk.cannot_change.is_none().then(|| {
            let ways = self.it.who.iter().filter_map(|who| match who.money {
                Money::Off => Some(self.turns(who, "on", "quiet")),
                Money::Never => None,
                Money::Read(_) => Some(self.turns(who, "off", "quiet")),
            });
            let clear = self
                .desk
                .starts(&[("what", "usage-clear")], "quiet", "Clear the record");
            let ways = el(
                "div",
                &[("class", "ways")],
                Html::from([ways.collect::<Html>(), clear]),
            );
            let says = "Each shows first what it would do, and changes nothing before your yes.";
            more("Earnings and the record", [el("p", &[], says), ways])
        });
        let foot = el("p", &[("class", "hint")], foot);
        Html::from([foot, words.into(), ways.into()])
    }

    fn turns(&self, who: &Who, word: &'static str, class: &str) -> Html {
        let what = match word {
            "on" => "earnings-on",
            _ => "earnings-off",
        };
        let fields = [("what", what), ("name", who.name.as_str())];
        let words = format!("Turn {word} earnings of {}", who.title);
        self.desk.starts(&fields, class, &words)
    }

    /// Why there is nothing to draw, if so.
    fn nothing(&self) -> Option<Html> {
        match self.asked.measure {
            Measure::Hours if !self.it.has_record() => Some(sentence(
                "Nothing was recorded in this period. The coordinator begins to record as soon as \
                 it runs.",
            )),
            Measure::Earned if self.it.earned().is_none() => {
                let off = self.it.who.iter().filter(|who| who.money == Money::Off);
                let ways: Html = match self.desk.cannot_change {
                    Some(_) => Html::default(),
                    None => off.map(|who| self.turns(who, "on", "")).collect(),
                };
                let says = "There is no figure in dollars for this period. A marketplace is asked \
                            what you earned only once you turn that on.";
                Some(Html::from([sentence(says), self.beside().into(), ways]))
            }
            _ => None,
        }
    }

    /// The ground of a column for what is not known of it, of one marketplace or of all.
    fn unknown(&self, column: &Column, who: Option<usize>) -> Unknown {
        let part = column.unknown_part(who, self.asked.measure);
        match self.asked.measure {
            Measure::Hours => Unknown::High(part),
            Measure::Earned => Unknown::Wide(part),
        }
    }

    /// What the hatched ground of a chart means, if one of its columns has it.
    fn ground(&self, columns: &[Column]) -> Option<Html> {
        let measure = self.asked.measure;
        let has = columns
            .iter()
            .any(|it| it.unknown_part(None, measure) > 0.0);
        has.then(|| {
            let says = match measure {
                Measure::Hours => "Not recorded. The higher the hatching, the more of the time",
                Measure::Earned => "No figure. The wider the hatching, the more of the days",
            };
            legend([(Ink::NotRecorded, says.to_owned())])
        })
    }

    /// Where an amount below zero is, if there is one.
    fn below_zero(&self, columns: &[Column], says: &str) -> Option<Html> {
        let is_there = self.asked.measure == Measure::Earned
            && columns.iter().any(|column| column.reach().1 > 0.0);
        is_there.then(|| el("p", &[("class", "hint")], says))
    }

    /// Those that have no part of the whole because their sum is not above zero.
    fn without_part(&self) -> Option<Html> {
        if self.asked.measure == Measure::Hours {
            return None;
        }
        let below = self.it.who.iter().filter_map(|who| {
            let sum = who.charted().filter(|sum| sum.amount.size() < 0.0)?;
            Some(Html::from(format!(
                "{} is below zero with {}, so it has no part here. The parts are of what is above \
                 zero.",
                who.title,
                sum.in_words()
            )))
        });
        let below: Vec<Html> = below.collect();
        (!below.is_empty()).then(|| list("notes hint", below))
    }

    /// Those that are left out of a chart of earnings, and why.
    fn beside(&self) -> Option<Html> {
        if self.asked.measure == Measure::Hours {
            return None;
        }
        let lines = self.it.who.iter().filter_map(|who| match &who.money {
            Money::Read(read) => match &read.sum {
                Some(sum) if sum.unit != CHARTED => Some(format!(
                    "{} pays in {}: {}. That is left out of the charts and the total, because \
                     hostmux has no rate of exchange.",
                    who.title,
                    sum.unit,
                    sum.in_words()
                )),
                Some(_) => None,
                None => Some(format!("{} gave no figure for this period.", who.title)),
            },
            Money::Off => Some(format!(
                "{} is not here: its earnings are not turned on.",
                who.title
            )),
            Money::Never => Some(format!(
                "{} is not here: this build of hostmux reads no earnings there.",
                who.title
            )),
        });
        let lines: Vec<Html> = lines.map(Html::from).collect();
        (!lines.is_empty()).then(|| list("notes hint", lines))
    }

    /// What a chart of days has under it: who is who, and each state that is in it.
    fn legend(&self, columns: &[Column]) -> Html {
        let mut all = Vec::new();
        match self.asked.measure {
            Measure::Hours => {
                let who = self.it.who.iter().filter(|who| who.rented_s > 0);
                all.extend(who.map(|who| (ink(who), who.title.clone())));
                if columns.iter().any(|it| it.kept_s > 0) {
                    all.push((Ink::Kept, "Kept or tested".to_owned()));
                }
                all.push((Ink::Idle, "Idle".to_owned()));
                if columns.iter().any(|it| it.record.missing_s > 0) {
                    all.push((Ink::NotRecorded, "Not recorded".to_owned()));
                }
            }
            Measure::Earned => {
                for (place, who) in self.it.who.iter().enumerate() {
                    let sizes = columns
                        .iter()
                        .filter_map(|it| it.size(place, Measure::Earned));
                    let (mut solid, mut estimated) = (false, false);
                    for size in sizes {
                        solid |= size.solid != 0.0;
                        estimated |= size.estimated != 0.0;
                    }
                    if solid {
                        all.push((ink(who), who.title.clone()));
                    }
                    if estimated {
                        all.push((hatched(who), format!("{}, estimated", who.title)));
                    }
                }
                if columns.iter().any(Column::lacks_figures) {
                    all.push((Ink::NotRecorded, "No figure".to_owned()));
                }
            }
        }
        legend(all)
    }

    /// All that is known of a day or a week, a line for each.
    fn says(&self, column: &Column) -> String {
        let mut lines = vec![match column.is_open {
            true => format!("{}, so far", span(column)),
            false => span(column),
        }];
        match self.asked.measure {
            Measure::Hours => {
                let who = self.it.who.iter().enumerate();
                let who = who.filter(|(_, who)| who.rented_s > 0);
                let mut all: Vec<(&str, u64)> = who
                    .map(|(place, who)| (who.title.as_str(), column.rented_s[place]))
                    .collect();
                if column.kept_s > 0 {
                    all.push(("Kept or tested", column.kept_s));
                }
                all.push(("Idle", column.idle_s));
                let idle = column.hours(column.idle_s);
                if idle.is_there() {
                    let all = all.into_iter();
                    lines.extend(all.map(|(what, seconds)| {
                        format!("{what} {}", column.hours(seconds).brief())
                    }));
                }
                lines.extend(idle.lacks().map(str::to_owned));
            }
            Measure::Earned if column.earned.iter().all(Option::is_none) => {
                lines.push("No figure".to_owned());
            }
            Measure::Earned => {
                let who = self.it.who.iter().enumerate();
                let who = who.filter(|(_, who)| who.charted().is_some());
                lines.extend(who.map(|(place, who)| {
                    let earned = figures::small(&column.earned(place).in_full());
                    format!("{} {earned}", who.title)
                }));
            }
        }
        lines.join("\n")
    }

    /// A chart's columns with nothing on them yet.
    fn bare(&self, columns: &[Column], is_weeks: bool) -> Vec<charts::Column> {
        let columns = columns.iter().map(|it| {
            let label = match is_weeks {
                true => short(it.first),
                false => figures::number(it.first),
            };
            let year_and_month = month_name(it.first);
            charts::Column {
                parts: Vec::new(),
                unknown: Unknown::High(0.0),
                says: self.says(it),
                label,
                under: if is_weeks {
                    year_and_month.1
                } else {
                    year_and_month.0
                },
                is_open: it.is_open,
            }
        });
        columns.collect()
    }

    fn marketplaces(&self) -> Html {
        if let Some(nothing) = self.nothing() {
            return Html::from([nothing, self.table_of_marketplaces()]);
        }
        let measure = self.asked.measure;
        let (columns, is_weeks) = self.it.columns();
        let each = if is_weeks { "each week" } else { "each day" };
        let sizes = (0..self.it.who.len())
            .flat_map(|who| columns.iter().map(move |it| it.size(who, measure)))
            .flatten()
            .map(|size| size.reach());
        let idle = columns.iter().map(|it| match measure {
            Measure::Hours => (real(it.idle_s.max(it.kept_s)), 0.0),
            Measure::Earned => (0.0, 0.0),
        });
        let (top, below) = sizes.chain(idle).fold((0.0, 0.0), |all: (f64, f64), it| {
            (all.0.max(it.0), all.1.max(it.1))
        });
        let top = if top + below > 0.0 { top } else { 1.0 };
        let scale_of_all = Scale::plain(top, below);
        let small = |name: &str, who: Option<usize>, parts: &dyn Fn(&Column) -> Drawn| {
            let bare = self.bare(&columns, is_weeks);
            let bare = bare.into_iter().zip(&columns).map(|(bare, column)| {
                let (parts, says) = parts(column);
                let so_far = if column.is_open { ", so far" } else { "" };
                charts::Column {
                    parts,
                    unknown: self.unknown(column, who),
                    says: format!("{}{so_far}\n{says}", span(column)),
                    ..bare
                }
            });
            let name = match measure {
                Measure::Hours => format!("{name}, hours {each}"),
                Measure::Earned => format!("{name}, earned {each}"),
            };
            charts::small_columns(&name, &bare.collect::<Vec<_>>(), &scale_of_all)
        };
        let split = self.it.split(measure);
        let rows = self.it.who.iter().enumerate().map(|(place, who)| {
            let part = split.iter().find(|it| it.0 == place).map(|it| it.1);
            let share = match measure {
                Measure::Hours => (who.share, self.it.share(who.rented_s)),
                Measure::Earned => {
                    let says = part.map(|part| format!("{:.1}%", part * 100.0));
                    (part, says.unwrap_or_else(|| "-".to_owned()))
                }
            };
            // Without a figure there is nothing to draw.
            let is_drawn = measure == Measure::Hours || who.charted().is_some();
            let chart = is_drawn.then(|| {
                small(&who.title, Some(place), &|column| {
                    let says = match measure {
                        Measure::Hours => in_lines(&column.hours(column.rented_s[place])),
                        Measure::Earned => column.earned(place).in_full(),
                    };
                    let size = column.size(place, measure).unwrap_or_default();
                    let parts = vec![(ink(who), size.solid), (hatched(who), size.estimated)];
                    (parts, says)
                })
            });
            let has_estimate =
                measure == Measure::Earned && who.sum().is_some_and(Sum::has_estimate);
            let bar = if has_estimate { hatched(who) } else { ink(who) };
            self.row(who, (bar, share.0, &share.1), chart.into())
        });
        let rows: Html = rows.collect();
        let nobodys = (measure == Measure::Hours).then(|| {
            let all = self.it.nobodys().into_iter().map(|(on, name, seconds)| {
                let ink = if on == On::Idle { Ink::Idle } else { Ink::Kept };
                let chart = (on == On::Idle).then(|| {
                    small(name, None, &|column| {
                        let says = in_lines(&column.hours(column.idle_s));
                        (vec![(Ink::Idle, real(column.idle_s))], says)
                    })
                });
                let share = real(seconds) / real(self.it.all_s().max(1));
                let bar = charts::bar(&[(ink, share)], 8);
                let share = el("span", &[("class", "hint")], self.it.share(seconds));
                let size = Html::from([
                    el(
                        "strong",
                        &[("data-figure", name)],
                        self.it.hours(seconds).brief(),
                    ),
                    share,
                    bar,
                ]);
                Html::from([
                    el("h3", &[], name),
                    el("div", &[("class", "size")], size),
                    chart.into(),
                ])
            });
            all.map(|row| el("section", &[("class", "market")], row))
                .collect::<Html>()
        });
        let days = [columns.first(), columns.last()];
        let days = days.into_iter().flatten().map(|it| it.first);
        let days: Vec<String> = days.map(short).collect();
        let what = match measure {
            Measure::Hours => format!("GPU-hours {each}"),
            Measure::Earned => format!("{CHARTED} {each}"),
        };
        let scale = format!(
            "The small charts show {what} from {}, all on one scale.",
            days.join(" to ")
        );
        Html::from([
            title(match measure {
                Measure::Hours => "GPU-hours by marketplace",
                Measure::Earned => "Earned by marketplace",
            }),
            rows,
            nobodys.into(),
            el("p", &[("class", "hint")], scale),
            self.ground(&columns).into(),
            self.estimates().into(),
            self.below_zero(&columns, BELOW).into(),
            self.without_part().into(),
            self.beside().into(),
            more(
                "The figures as a table",
                [
                    self.table_of_marketplaces(),
                    self.table_of_columns(&columns, is_weeks),
                ],
            ),
        ])
    }

    /// What the hatching of an amount means, if there is any.
    fn estimates(&self) -> Option<Html> {
        let is_there = self.asked.measure == Measure::Earned;
        let has = self.it.who.iter().filter_map(Who::sum);
        let has = has.into_iter().any(Sum::has_estimate);
        (is_there && has).then(|| {
            let says = "Hatching in a marketplace's colour is hostmux's estimate, because the \
                        marketplace gives no figure.";
            el("p", &[("class", "hint")], says)
        })
    }

    fn row(&self, who: &Who, (ink_of, share, says): (Ink, Option<f64>, &str), chart: Html) -> Html {
        let big = match self.asked.measure {
            Measure::Hours => self.it.hours(who.rented_s).brief(),
            Measure::Earned => who.earned(Sum::about).brief(),
        };
        let bar = charts::bar(&[(ink_of, share.unwrap_or(0.0))], 8);
        let share = el("span", &[("class", "hint")], says);
        let figure = [("data-figure", who.name.as_str())];
        let size = Html::from([el("strong", &figure, big), share, bar]);
        let other = match (self.asked.measure, &who.money) {
            (Measure::Earned, _) => {
                let rented = self.it.hours(who.rented_s).brief();
                el("p", &[], format!("Rented: {}", figures::small(&rented)))
            }
            (_, Money::Read(_)) => {
                let earned = who.earned(Sum::in_words).brief();
                el("p", &[], format!("Earned: {}", figures::small(&earned)))
            }
            (_, Money::Off) => Html::from([
                el("p", &[("class", "hint")], "Its earnings are not read."),
                match self.desk.cannot_change {
                    Some(_) => Html::default(),
                    None => self.turns(who, "on", "quiet"),
                },
            ]),
            (_, Money::Never) => el(
                "p",
                &[("class", "hint")],
                "This build of hostmux reads no earnings there.",
            ),
        };
        let hour = match &who.money {
            Money::Read(read) => read.per_hour.as_ref(),
            _ => None,
        };
        let hour = hour.map(|sum| {
            let says = format!("Per rented hour: {}", sum.in_words());
            el("p", &[("class", "hint")], says)
        });
        let rentals = match who.rentals {
            0 if !self.it.has_record() => "No record".to_owned(),
            1 => "1 rental".to_owned(),
            count => format!("{count} rentals"),
        };
        let median = who.median_s.map(|it| format!("Median {}", long(it)));
        let median = median.map(|it| el("p", &[("class", "hint")], it));
        let inside = [
            el("h3", &[], &who.title),
            el("div", &[("class", "size")], size),
            el("div", &[], Html::from([other, hour.into()])),
            el(
                "div",
                &[],
                Html::from([el("p", &[], rentals), median.into()]),
            ),
            chart,
        ];
        el("section", &[("class", "market")], Html::from(inside))
    }

    fn table_of_marketplaces(&self) -> Html {
        let it = self.it;
        let head = [
            "Marketplace",
            "GPU-hours",
            "Share",
            "Earned",
            "Per rented hour",
            "Rentals",
            "Median rental",
            "Longest",
        ];
        let rentals = |count: usize| match it.has_record() {
            true => count.to_string(),
            false => "-".to_owned(),
        };
        let rows = it.who.iter().map(|who| {
            let hour = match &who.money {
                Money::Read(read) => read.per_hour.as_ref(),
                _ => None,
            };
            vec![
                Html::from([charts::swatch(ink(who)), Html::from(&who.title)]),
                it.hours(who.rented_s).in_cell().into(),
                it.share(who.rented_s).into(),
                match who.money {
                    Money::Off => "not turned on".into(),
                    Money::Never => "not read".into(),
                    Money::Read(_) => who.earned(Sum::in_words).in_cell().into(),
                },
                hour.map_or_else(|| "-".to_owned(), Sum::in_words).into(),
                rentals(who.rentals).into(),
                length(who.median_s).into(),
                length(who.longest_s).into(),
            ]
        });
        let nothing = || Html::from("");
        let nobodys = it.nobodys().into_iter().map(|(on, name, seconds)| {
            let ink = if on == On::Idle { Ink::Idle } else { Ink::Kept };
            let mut row = vec![
                Html::from([charts::swatch(ink), Html::from(name)]),
                it.hours(seconds).in_cell().into(),
                it.share(seconds).into(),
            ];
            row.resize_with(head.len(), nothing);
            row
        });
        let dollars = it.earned();
        let dollars = dollars.map(|sum| it.dollars_as(&sum));
        let sums: Vec<String> = dollars
            .into_iter()
            .chain(it.earned_otherwise().iter().map(Sum::in_words))
            .collect();
        let sums = match sums.is_empty() {
            true => "-".to_owned(),
            false => sums.join("; "),
        };
        let count: usize = it.who.iter().map(|who| who.rentals).sum();
        let mut all = vec![
            Html::from("All marketplaces"),
            it.hours(it.taken_s()).in_cell().into(),
            it.share(it.taken_s()).into(),
            sums.into(),
            nothing(),
            rentals(count).into(),
        ];
        all.resize_with(head.len(), nothing);
        let rows = rows.chain(nobodys).chain([all]);
        table("Each marketplace in this period", &heads(&head), rows)
    }

    /// The figures of each day or week, in hours and in money.
    fn table_of_columns(&self, columns: &[Column], is_weeks: bool) -> Html {
        let mut head = heads(&[if is_weeks { "Week" } else { "Day" }]);
        head.extend(self.it.who.iter().map(|who| who.title.clone()));
        head.extend(heads(&["Kept", "Idle", "Not recorded"]));
        let earns: Vec<usize> = (0..self.it.who.len())
            .filter(|who| columns.iter().any(|it| it.earned[*who].is_some()))
            .collect();
        let titles = earns.iter().map(|who| &self.it.who[*who].title);
        head.extend(titles.map(|title| format!("{title} earned")));
        let rows = columns.iter().map(|it| {
            let day = match (is_weeks, it.is_open) {
                (false, false) => it.first.to_string(),
                (false, true) => format!("{}, so far", it.first),
                (true, _) => format!("{} to {}", it.first, it.last),
            };
            let mut row = vec![Html::from(day)];
            let hours = |seconds: u64| Html::from(it.hours(seconds).in_cell());
            row.extend(it.rented_s.iter().map(|seconds| hours(*seconds)));
            row.push(hours(it.kept_s));
            row.push(hours(it.idle_s));
            row.push(it.record.missing().into());
            let earned = earns.iter().map(|who| it.earned(*who));
            row.extend(earned.map(|said| match said.is_there() {
                true => Html::from(said.in_full()),
                false => said.in_cell().into(),
            }));
            row
        });
        let name = if is_weeks { "Each week" } else { "Each day" };
        table(name, &head, rows)
    }

    fn days(&self) -> Html {
        if let Some(nothing) = self.nothing() {
            return nothing;
        }
        let (columns, is_weeks) = self.it.columns();
        let each = if is_weeks { "week" } else { "day" };
        let bare = self.bare(&columns, is_weeks).into_iter().zip(&columns);
        let measure = self.asked.measure;
        let drawn = bare.map(|(bare, column)| {
            let mut parts = Vec::new();
            for (place, who) in self.it.who.iter().enumerate() {
                if let Some(size) = column.size(place, measure) {
                    parts.push((ink(who), size.solid));
                    parts.push((hatched(who), size.estimated));
                }
            }
            if measure == Measure::Hours {
                parts.push((Ink::Kept, real(column.kept_s)));
                parts.push((Ink::Idle, real(column.idle_s)));
                parts.push((Ink::NotRecorded, real(column.missing_gpu_s)));
            }
            // In hours what is not known is a part of the column.
            let unknown = match measure {
                Measure::Hours => Unknown::High(0.0),
                Measure::Earned => self.unknown(column, None),
            };
            charts::Column {
                parts,
                unknown,
                ..bare
            }
        });
        let drawn: Vec<charts::Column> = drawn.collect();
        let (name, scale) = match measure {
            Measure::Hours => {
                let most = self.it.most_s(&columns);
                let name = format!("GPU-hours rented each {each}");
                (name, self.scale_of_hours(most, is_weeks))
            }
            Measure::Earned => {
                let (above, below) = reach_of(&columns);
                let scale = charts::round_scale(-below, above);
                (format!("{CHARTED} earned each {each}"), scale)
            }
        };
        Html::from([
            title(&name),
            self.legend(&columns),
            charts::columns(&name, &drawn, &scale, 220.0),
            self.below_zero(&columns, BELOW).into(),
            self.beside().into(),
            more(
                &format!("Each {each} as a table"),
                self.table_of_columns(&columns, is_weeks),
            ),
            self.table_of_marketplaces(),
        ])
    }

    fn scale_of_hours(&self, most_s: u64, is_weeks: bool) -> Scale {
        let ticks = (0..=4).map(|quarter| {
            let at = most_s * quarter / 4;
            (real(at), format!("{} h", (at + 1800) / 3600))
        });
        let gpus = match self.it.answer.gpus.len() {
            1 => "The GPU".to_owned(),
            2 => "Both GPUs".to_owned(),
            count => format!("All {count} GPUs"),
        };
        let long = if is_weeks { "all week" } else { "all day" };
        Scale {
            top: real(most_s.max(1)),
            below: 0.0,
            ticks: ticks.collect(),
            limit: Some((real(most_s), format!("{gpus}, {long}"))),
        }
    }

    fn trend(&self) -> Html {
        if let Some(nothing) = self.nothing() {
            return nothing;
        }
        let measure = self.asked.measure;
        let split = self.it.split(measure);
        let ink_of = |place: usize, has_estimate: bool| {
            let who = &self.it.who[place];
            if has_estimate { hatched(who) } else { ink(who) }
        };
        let parts = split.iter().flat_map(|(place, part, size)| {
            // If one of the two is below zero, there are no parts to tell, and all is an estimate.
            let solid = match size.reach() {
                (_, below) if below > 0.0 => 0.0,
                _ => part * size.solid / size.all(),
            };
            [
                (ink_of(*place, false), solid),
                (ink_of(*place, true), part - solid),
            ]
        });
        let parts: Vec<(Ink, f64)> = parts.collect();
        let named = split.iter().map(|(place, part, size)| {
            let who = &self.it.who[*place];
            let words = format!("{} {:.1}%, {}", who.title, part * 100.0, size.text);
            (ink_of(*place, size.estimated != 0.0), words)
        });
        let (what, total) = match measure {
            Measure::Hours => ("Who had the rented hours", "Hours so far"),
            Measure::Earned => ("Where the dollars are from", "Dollars so far"),
        };
        let (columns, is_weeks) = self.it.columns();
        let lines = self.it.running(&columns, measure);
        let running: Vec<Running> = lines
            .iter()
            .map(|line| Running {
                ink: ink_of(
                    line.who,
                    self.it.who[line.who]
                        .charted()
                        .is_some_and(Sum::has_estimate)
                        && measure == Measure::Earned,
                ),
                name: self.it.who[line.who].title.clone(),
                points: line
                    .points
                    .iter()
                    .map(|it| it.as_ref().map(Size::all))
                    .collect(),
            })
            .collect();
        let bare = self.bare(&columns, is_weeks).into_iter().zip(&columns);
        let point = |line: &figures::Line, at: usize| match (&line.points[at], measure) {
            (Some(size), _) => size.text.clone(),
            (None, Measure::Hours) => "-".to_owned(),
            (None, Measure::Earned) => "no figure yet".to_owned(),
        };
        let drawn = bare.enumerate().map(|(at, (bare, column))| {
            let mut says = vec![format!("Up to {}", full(column.last))];
            let known = lines.iter().filter(|line| {
                // Before the record there is one word for all of them.
                measure == Measure::Earned || line.points[at].is_some()
            });
            says.extend(known.map(|line| {
                let title = &self.it.who[line.who].title;
                format!("{title} {}", point(line, at))
            }));
            if measure == Measure::Hours {
                says.extend(column.hours(0).lacks().map(str::to_owned));
            }
            charts::Column {
                says: says.join("\n"),
                unknown: self.unknown(column, None),
                ..bare
            }
        });
        let drawn: Vec<charts::Column> = drawn.collect();
        let points = running.iter().flat_map(|it| it.points.iter().flatten());
        let (least, most) = points.fold((0.0, 0.0), |all: (f64, f64), it| {
            (all.0.min(*it), all.1.max(*it))
        });
        let scale = match measure {
            Measure::Earned => charts::round_scale(least, most),
            Measure::Hours => {
                let mut scale = charts::round_scale(0.0, most / 3600.0);
                scale.top *= 3600.0;
                for (at, name) in &mut scale.ticks {
                    *at *= 3600.0;
                    name.push_str(" h");
                }
                scale
            }
        };
        let head = heads(&[if is_weeks { "Up to" } else { "Day" }]).into_iter();
        let head = head.chain(lines.iter().map(|it| self.it.who[it.who].title.clone()));
        let mut head: Vec<String> = head.collect();
        if measure == Measure::Hours {
            head.push("Not recorded".to_owned());
        }
        let rows = columns.iter().enumerate().map(|(at, column)| {
            let mut row = vec![Html::from(column.last.to_string())];
            row.extend(lines.iter().map(|it| Html::from(point(it, at))));
            if measure == Measure::Hours {
                row.push(column.record.missing().into());
            }
            row
        });
        let short = self.it.in_short(measure).into_iter().map(|(what, says)| {
            let inside = [el("dt", &[], what), el("dd", &[], says)];
            el("div", &[], Html::from(inside))
        });
        let lead = self.it.lead(measure);
        if running.is_empty() {
            return Html::from([
                sentence("No rental was recorded in this period."),
                self.ground(&columns).into(),
            ]);
        }
        // With nothing above zero there are lines and no parts.
        let whole = match split.is_empty() {
            true => sentence("No marketplace's sum is above zero, so there are no parts to show."),
            false => Html::from([charts::bar(&parts, 28), legend(named)]),
        };
        Html::from([
            title(what),
            whole,
            self.without_part().into(),
            self.estimates().into(),
            title(total),
            lead.map(|says| sentence(&says)).into(),
            charts::running(total, &running, &drawn, &scale, 220.0),
            self.ground(&columns).into(),
            self.beside().into(),
            el("dl", &[("class", "facts")], short.collect::<Html>()),
            more("The running totals as a table", table(total, &head, rows)),
        ])
    }

    /// What a GPU is called, as the status calls it.
    fn gpu(&self, id: &str) -> String {
        let known = self.gpus.iter().find(|gpu| gpu.id == id);
        known.map_or_else(|| crate::text::printable(id), |gpu| gpu.name.clone())
    }

    fn block(&self, it: &Figures, gpu: &str, block: &Block, on: Option<Day>) -> charts::Block {
        let who = |place: usize| &it.who[place];
        let ink = match block.on {
            On::Renter(place) => ink(who(place)),
            On::Kept(_) | On::Tested => Ink::Kept,
            On::Idle => Ink::Idle,
            On::NotRecorded => Ink::NotRecorded,
        };
        let says = (block.on != On::Idle).then(|| {
            let mut says = format!(
                "{}\n{gpu}, {}",
                it.name_of(block.on),
                times(block, on, it.not_ended())
            );
            if let Some(ended) = block.ended {
                let lasted = ended.unix().saturating_sub(block.since.unix());
                says.push_str(&format!("\n{}", long(lasted)));
            }
            if !block.more.is_empty() {
                let count: usize = block.more.iter().map(|it| it.1).sum();
                let whose = block.more.iter();
                let whose = whose.map(|(on, count)| format!("{} {count}", it.name_of(*on)));
                let whose: Vec<String> = whose.collect();
                says.push_str(&format!(
                    "\n{count} more too near to be told apart: {}",
                    whose.join(", ")
                ));
            }
            says
        });
        charts::Block {
            ink,
            at: block.at,
            says,
        }
    }

    fn strips(&self, it: &Figures, name: &str, marks: &[(f64, String)], on: Option<Day>) -> Html {
        let strips = it.strips();
        let drawn = strips.iter().map(|Strip { gpu, blocks }| {
            let name = self.gpu(gpu.as_str());
            let blocks = blocks.iter().map(|block| self.block(it, &name, block, on));
            let blocks = blocks.collect();
            (name, blocks)
        });
        charts::strips(name, &drawn.collect::<Vec<_>>(), marks)
    }

    /// Who is who on a strip, and each state that is on one.
    fn legend_of_strips(it: &Figures) -> Html {
        let who = it.who.iter().filter(|who| who.rentals > 0);
        let mut all: Vec<(Ink, String)> = who.map(|who| (ink(who), who.title.clone())).collect();
        let total = &it.answer.total;
        if total.kept_s + total.tested_s > 0 {
            all.push((Ink::Kept, "Kept or tested".to_owned()));
        }
        all.push((Ink::Idle, "Idle".to_owned()));
        if it.days.iter().any(|it| it.record.missing_s > 0) {
            all.push((Ink::NotRecorded, "Not recorded".to_owned()));
        }
        legend(all)
    }

    fn timeline(&self) -> Html {
        let it = self.it;
        if !it.has_record() {
            let says = "Nothing was recorded in this period. The coordinator begins to record as \
                        soon as it runs.";
            return sentence(says);
        }
        let count = it.days.len();
        let step = if count <= 7 { 1 } else { count.div_ceil(6) };
        let marks = it.days.iter().enumerate().step_by(step);
        let marks = marks.map(|(at, day)| (real(at as u64) / real(count as u64), short(day.first)));
        let marks: Vec<(f64, String)> = marks.collect();
        let left_out = match it.answer.rentals_left_out {
            0 => None,
            count => Some(el(
                "p",
                &[("class", "note")],
                format!(
                    "{count} earlier rentals are not drawn and not listed, so there it looks idle. \
                     They are in every sum. A shorter period shows them."
                ),
            )),
        };
        let totals = it.who.iter().map(|who| {
            let big = match self.asked.measure {
                Measure::Hours => it.hours(who.rented_s).brief(),
                Measure::Earned => who.earned(Sum::in_words).brief(),
            };
            let words = Html::from([
                charts::swatch(match (self.asked.measure, who.sum()) {
                    (Measure::Earned, Some(sum)) if sum.has_estimate() => hatched(who),
                    _ => ink(who),
                }),
                Html::from(&who.title),
            ]);
            let rentals = match who.rentals {
                0 => "No rental was recorded.".to_owned(),
                count => format!(
                    "Rentals: {count}. Median {}. Longest {}.",
                    length(who.median_s),
                    length(who.longest_s)
                ),
            };
            let inside = [
                el("dt", &[], words),
                el("dd", &[], big),
                el("dd", &[("class", "hint")], rentals),
            ];
            el("div", &[], Html::from(inside))
        });
        let money = (self.asked.measure == Measure::Earned).then(|| {
            let says = "The strips show time in both measures. No marketplace says what a single \
                        rental or GPU earned.";
            el("p", &[("class", "hint")], says)
        });
        let name = "Each GPU along the time";
        Html::from([
            title(name),
            left_out.into(),
            Self::legend_of_strips(it),
            self.strips(it, name, &marks, None),
            money.into(),
            el("dl", &[("class", "facts")], totals.collect::<Html>()),
            more("The rentals as a table", self.table_of_rentals(it, None)),
        ])
    }

    fn table_of_rentals(&self, it: &Figures, on: Option<Day>) -> Html {
        let count = it.answer.rentals.len();
        let left_out = count.saturating_sub(MOST_ROWS);
        let rows = it.answer.rentals.iter().skip(left_out).rev().map(|rental| {
            let gpus = rental.gpus.iter().map(|gpu| self.gpu(gpu.as_str()));
            let gpus: Vec<String> = gpus.collect();
            let lasted = rental
                .ended
                .map(|ended| long(ended.unix().saturating_sub(rental.since.unix())));
            let to = rental.ended.map(|at| moment(at, on));
            vec![
                Html::from(moment(rental.since, on)),
                to.unwrap_or_else(|| it.not_ended().to_owned()).into(),
                it.name_of(it.on(rental)).into(),
                gpus.join(", ").into(),
                lasted.unwrap_or_default().into(),
            ]
        });
        let rows: Vec<Vec<Html>> = rows.collect();
        let head = heads(&["From", "To", "Marketplace", "GPUs", "Lasted"]);
        let says = (left_out > 0).then(|| {
            let csv = match on {
                Some(_) => String::new(),
                None => format!(" The CSV has {count}."),
            };
            let says = format!("These are the latest {MOST_ROWS}.{csv}");
            el("p", &[("class", "hint")], says)
        });
        match rows.is_empty() {
            true => el("p", &[], "No rental was recorded."),
            false => Html::from([says.into(), table_of_words("Rentals", &head, rows)]),
        }
    }

    fn calendar(&self, opened: Option<&Figures>) -> Html {
        let it = self.it;
        let Some(open) = self.asked.day(it) else {
            return Html::default();
        };
        let shown = month_of(open);
        let months = it.months();
        let at = months.iter().position(|month| *month == shown);
        let way = |at: Option<usize>, id: &str, words: &str| {
            let month = at.and_then(|at| months.get(at))?;
            let asked = Asked {
                month: Some(*month),
                day: None,
                ..self.asked
            };
            let words = format!("{words}: {}", figures::month(*month));
            Some(el(
                "a",
                &[
                    ("class", "button quiet"),
                    ("id", id),
                    ("href", &asked.address()),
                ],
                words,
            ))
        };
        let ways = [
            way(
                at.and_then(|at| at.checked_sub(1)),
                "month-before",
                "Before",
            ),
            way(at.map(|at| at + 1), "month-after", "After"),
        ];
        let ways: Vec<Html> = ways.into_iter().flatten().collect();
        let ways = (!ways.is_empty()).then(|| el("div", &[("class", "ways")], Html::from(ways)));
        let head = figures::WEEKDAYS.iter().map(|name| {
            let short = [
                el("span", &[("aria-hidden", "true")], &name[..3]),
                el("span", &[("class", "unseen")], *name),
            ];
            el("th", &[("scope", "col")], Html::from(short))
        });
        let head = el("tr", &[], head.collect::<Html>());
        // From the Monday before the month begins to the Sunday after it ends.
        let first = Day::of(Timestamp::from_unix(shown.start()));
        let last = Day::of(Timestamp::from_unix(shown.end())).back(1);
        let from = first.back(weekday(first) as u64);
        let weeks = (last.number() - from.number()) / 7 + 1;
        let reach = reach_of(&it.days);
        let rows = (0..weeks).map(|week| {
            let days = (0..7).map(|at| Day::from_number(from.number() + week * 7 + at));
            let cells = days.map(|day| {
                let column = it.days.iter().find(|it| it.first == day);
                match column.filter(|_| (first..=last).contains(&day)) {
                    Some(column) => el("td", &[], self.day_of_month(column, day == open, reach)),
                    None => {
                        let is_in_month = (first..=last).contains(&day);
                        let number = is_in_month.then(|| Html::from(figures::number(day)));
                        el("td", &[("class", "out")], number)
                    }
                }
            });
            el("tr", &[], cells.collect::<Html>())
        });
        let name = figures::month(shown);
        let month = el(
            "table",
            &[("class", "month")],
            Html::from([
                el("caption", &[("class", "unseen")], &name),
                el("thead", &[], head),
                el("tbody", &[], rows.collect::<Html>()),
            ]),
        );
        let legend = match self.asked.measure {
            Measure::Hours => self.legend(&it.days),
            Measure::Earned => {
                Html::from([self.legend(&it.days), self.nothing_in_dollars().into()])
            }
        };
        let (columns, is_weeks) = (&it.days, false);
        let month = el(
            "div",
            &[("class", "part")],
            Html::from([
                title(&name),
                legend,
                month,
                ways.into(),
                self.below_zero(
                    &it.days,
                    "An amount below zero goes to the left of the line.",
                )
                .into(),
                self.beside().into(),
                more(
                    "Each day as a table",
                    self.table_of_columns(columns, is_weeks),
                ),
            ]),
        );
        let opened = opened.map(|opened| self.opened(open, opened));
        el(
            "div",
            &[("class", "beside")],
            Html::from([month, opened.into()]),
        )
    }

    fn nothing_in_dollars(&self) -> Option<Html> {
        let says = "There is no figure in dollars for this period.";
        self.it.earned().is_none().then(|| sentence(says))
    }

    /// A day in the month, which leads to all of it.
    fn day_of_month(&self, column: &Column, is_open: bool, reach: (f64, f64)) -> Html {
        let day = column.first;
        let asked = Asked {
            month: None,
            day: Some(day),
            ..self.asked
        };
        let mut parts = Vec::new();
        let says = match self.asked.measure {
            Measure::Hours => {
                let all = real(column.all_s() + column.missing_gpu_s).max(1.0);
                for (place, who) in self.it.who.iter().enumerate() {
                    parts.push((ink(who), real(column.rented_s[place]) / all));
                }
                parts.push((Ink::Kept, real(column.kept_s) / all));
                parts.push((Ink::Idle, real(column.idle_s) / all));
                parts.push((Ink::NotRecorded, real(column.missing_gpu_s) / all));
                let says = column.hours(column.taken_s());
                if !says.is_there() && column.record.missing_s > 0 {
                    parts = vec![(Ink::NotRecorded, 1.0)];
                }
                says.alone()
            }
            Measure::Earned => {
                for (place, who) in self.it.who.iter().enumerate() {
                    if let Some(size) = column.size(place, Measure::Earned) {
                        parts.push((ink(who), size.solid));
                        parts.push((hatched(who), size.estimated));
                    }
                }
                let sum = column.earned_together();
                let days = u64::from(column.lacks_figures());
                Said::money(sum.as_ref(), days, Sum::about_so_much).alone()
            }
        };
        let is_known = column.earned.iter().any(Option::is_some);
        let bar = match self.asked.measure {
            Measure::Hours => charts::bar(&parts, 8),
            Measure::Earned if is_known => {
                charts::balance(&parts, reach, column.lacks_figures(), 8)
            }
            Measure::Earned if column.lacks_figures() => charts::bar(&[(Ink::NotRecorded, 1.0)], 8),
            Measure::Earned => charts::bar(&[], 8),
        };
        let id = format!("day-{day}");
        let path = asked.address();
        let mut about = vec![("id", id.as_str()), ("class", "day"), ("href", &path)];
        if is_open {
            about.push(("aria-current", "date"));
        }
        let today = column
            .is_open
            .then(|| el("span", &[("class", "unseen")], ", today"));
        let inside = [
            el("strong", &[], figures::number(day)),
            today.into(),
            el("span", &[("class", "hint")], says),
            bar,
        ];
        el("a", &about, Html::from(inside))
    }

    /// One day, as the coordinator answers for it alone.
    fn opened(&self, day: Day, it: &Figures) -> Html {
        // Only the answer for the period says when the record began.
        let own = self.it.days.iter().find(|its| its.first == day);
        let taken = match own {
            Some(own) if !it.has_record() => own.hours(own.taken_s()),
            _ => it.hours(it.taken_s()),
        };
        let mut words = Vec::new();
        if taken.is_there() {
            let brief = taken.brief();
            // A zero that is only of a part says so itself.
            let (rented, of_a_part) = brief.split_once(" h").unwrap_or((&brief, ""));
            words.push(format!(
                "{rented} of {}{of_a_part} GPU-hours rented, {}.",
                hours(it.all_s()).trim_end_matches(" h"),
                percent(it.taken_s(), it.all_s())
            ));
        }
        words.extend(taken.lacks().map(|lacks| format!("{lacks}.")));
        // Whoever has a figure for another day of the period and none for this one.
        let without = self.it.who.iter().filter(|who| who.charted().is_some());
        let without = without.filter(|who| {
            let its = it.who.iter().find(|it| it.name == who.name);
            its.is_none_or(|its| its.sum().is_none())
        });
        let without: Vec<&str> = without.map(|who| who.title.as_str()).collect();
        match it.earned() {
            Some(sum) => {
                words.push(format!("Earned {}.", it.dollars_as(&sum)));
                if !without.is_empty() {
                    words.push(format!("No figure of {}.", without.join(", ")));
                }
            }
            None if self.reads().next().is_some() => words.push("No figure in dollars.".to_owned()),
            None => {}
        }
        let marks = [0, 6, 12, 18].map(|hour| (real(hour) / 24.0, format!("{hour:02}:00")));
        let who = it.who.iter().filter_map(|who| match self.asked.measure {
            Measure::Hours if who.rented_s > 0 => {
                let rented = it.hours(who.rented_s).brief();
                Some((ink(who), format!("{} {rented}", who.title)))
            }
            Measure::Hours => None,
            Measure::Earned => who.sum().map(|sum| {
                let ink = if sum.has_estimate() {
                    hatched(who)
                } else {
                    ink(who)
                };
                (ink, format!("{} {}", who.title, sum.in_words()))
            }),
        });
        let who: Vec<(Ink, String)> = who.collect();
        let who = (!who.is_empty()).then(|| legend(who));
        let name = full(day);
        let strips = it
            .has_record()
            .then(|| self.strips(it, &format!("Each GPU on {name}"), &marks, Some(day)));
        let notes = it.notes.iter().map(|text| said(text));
        let notes: Vec<Html> = notes.collect();
        let notes = (!notes.is_empty()).then(|| list("notes hint", notes));
        el(
            "section",
            &[("class", "card opened"), ("aria-labelledby", "opened")],
            Html::from([
                el("h2", &[("id", "opened")], &name),
                el("p", &[], words.join(" ")),
                who.into(),
                strips.into(),
                notes.into(),
                self.table_of_rentals(it, Some(day)),
            ]),
        )
    }

    fn payouts(&self) -> Html {
        let it = self.it;
        let together = |all: &[Sum]| {
            let all: Vec<String> = all.iter().map(Sum::text).collect();
            all.join("; ")
        };
        let owed = it.owed();
        // Whoever does not say it could owe more.
        let silent = self.reads().any(|(_, read)| read.balance.is_none());
        let owes = |sum: &Sum| Said::money(Some(sum), u64::from(silent), Sum::text).brief();
        let owes: Vec<String> = owed.iter().map(owes).collect();
        let paid = it.paid();
        let states = paid
            .iter()
            .map(|(state, all)| format!("{}: {state}", together(all)));
        let states: Vec<String> = states.collect();
        let lists = self.reads().any(|(_, read)| read.payouts.is_some());
        let fact = |what: &str, big: String, says: &str| {
            let inside = [
                el("dt", &[], what),
                el("dd", &[], big),
                el("dd", &[("class", "hint")], says),
            ];
            el("div", &[], Html::from(inside))
        };
        let no_figure = || "No figure".to_owned();
        let facts = [
            fact(
                "Owed to you now",
                if owed.is_empty() {
                    no_figure()
                } else {
                    owes.join("; ")
                },
                match self.reads().any(|(_, read)| {
                    let balance = read.balance.as_ref();
                    balance.is_some_and(|sum| sum.amount.size() < 0.0)
                }) {
                    true => {
                        "For your whole account at each marketplace, which can be more than this \
                         machine. An amount below zero is one that you owe."
                    }
                    false => {
                        "For your whole account at each marketplace, which can be more than this \
                         machine."
                    }
                },
            ),
            fact(
                "Can be asked for now",
                no_figure(),
                "hostmux reads this from no marketplace, and never asks for a payout.",
            ),
            fact(
                "Payouts in this period",
                match (states.is_empty(), lists) {
                    (false, _) => states.join("; "),
                    (true, true) => "None listed".to_owned(),
                    (true, false) => no_figure(),
                },
                "As each marketplace lists them, in its own words.",
            ),
        ];
        let rows = it.who.iter().map(|who| {
            let (owes, lists) = match &who.money {
                Money::Off => ("not turned on".to_owned(), "not turned on".to_owned()),
                Money::Never => ("not read".to_owned(), "not read".to_owned()),
                Money::Read(read) => (
                    match &read.balance {
                        Some(sum) => sum.text(),
                        None => "It does not say".to_owned(),
                    },
                    match &read.payouts {
                        None => "It gives no list. They are only on its own page".to_owned(),
                        Some(all) if all.is_empty() => "None in this period".to_owned(),
                        Some(all) => all.len().to_string(),
                    },
                ),
            };
            let pays = match who.pays {
                Some(pays) => told(pays),
                None => Html::from("hostmux does not know"),
            };
            vec![Html::from(&who.title), owes.into(), lists.into(), pays]
        });
        let head = heads(&["Marketplace", "Owed", "Payouts", "How it pays"]);
        let by_marketplace = table_of(
            "grid figures words long",
            "Payouts by marketplace",
            &head,
            rows,
        );
        let mut all: Vec<_> = self
            .reads()
            .flat_map(|(who, read)| read.payouts.iter().flatten().map(move |it| (who, it)))
            .collect();
        all.sort_by_key(|(_, (payout, _))| std::cmp::Reverse(payout.day));
        let rows = all.iter().map(|(who, (payout, sum))| {
            vec![
                Html::from(payout.day.to_string()),
                Html::from(&who.title),
                sum.text().into(),
                crate::text::printable(&payout.state).into(),
            ]
        });
        let head = heads(&["Day", "Marketplace", "Amount", "How it stands"]);
        let listed = (!all.is_empty()).then(|| {
            Html::from([
                title("Payouts in this period"),
                table_of_words("Payouts", &head, rows),
            ])
        });
        let off = it.who.iter().filter(|who| who.money == Money::Off);
        let off: Html = match self.desk.cannot_change {
            Some(_) => Html::default(),
            None => off.map(|who| self.turns(who, "on", "quiet")).collect(),
        };
        Html::from([
            el("dl", &[("class", "facts")], Html::from(facts)),
            title("By marketplace"),
            by_marketplace,
            off,
            listed.into(),
        ])
    }
}

/// Where amounts below zero are in a chart with columns.
const BELOW: &str = "An amount below zero is drawn under the line of zero.";

/// How far one column goes above zero and another one below it, at the most.
fn reach_of(columns: &[Column]) -> (f64, f64) {
    let all = columns.iter().map(Column::reach);
    all.fold((0.0, 0.0), |all: (f64, f64), it| {
        (all.0.max(it.0), all.1.max(it.1))
    })
}

/// An amount for a hint, with what is not known of it under it.
fn in_lines(said: &Said) -> String {
    let brief = said.is_there().then(|| said.brief());
    let lines = brief.into_iter().chain(said.lacks().map(str::to_owned));
    lines.collect::<Vec<_>>().join("\n")
}

/// Since when and until when a block goes.
fn times(block: &Block, on: Option<Day>, not_ended: &str) -> String {
    let since = moment(block.since, on);
    match block.ended {
        Some(ended) => {
            // The day is not said twice.
            let on = on.or(Some(Day::of(block.since)));
            format!("{since} to {}", moment(ended, on))
        }
        None => format!("since {since}, {not_ended}"),
    }
}

/// The month's short name, and its year.
fn month_name(day: Day) -> (String, String) {
    let name = short(day);
    let name = name.split(' ').nth(1).unwrap_or_default().to_owned();
    (name, day.to_string()[..4].to_owned())
}
