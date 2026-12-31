//! The drawings of the page on usage, as SVG that the server writes.
//!
//! Each one stands in a box that the keyboard can reach. What there is to say of a mark is its
//! `<title>`, which a browser shows by itself, and `usage.js` shows it for the arrow keys too. A
//! drawing has no text that is not also in a table beside it. Widths are parts of whatever room
//! there is, so that nothing is stretched, and a hue is a class of `usage.css`.

use super::html::{Attribute, Html, el};

/// How something is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ink {
    /// A marketplace, by its place in the list.
    Of(Option<usize>),
    /// The same where the figure is an estimate.
    Estimate(Option<usize>),
    /// Kept for a marketplace, or tested with.
    Kept,
    /// Nobody had it.
    Idle,
    /// Nothing was recorded.
    NotRecorded,
}

/// How many marketplaces have a hue. The next ones are drawn in the ink of the text, because no
/// further hue of the design system can be told from these by everybody.
const HUES: usize = 2;

const HUE: [&str; HUES + 1] = ["hue-0", "hue-1", "hue-none"];
const HATCH: [&str; HUES + 1] = ["url(#hatch-0)", "url(#hatch-1)", "url(#hatch-none)"];

impl Ink {
    fn hue(place: Option<usize>) -> usize {
        place.unwrap_or(HUES).min(HUES)
    }

    const fn class(self) -> &'static str {
        match self {
            Self::Of(place) | Self::Estimate(place) => {
                let place = match place {
                    Some(place) if place < HUES => place,
                    _ => HUES,
                };
                HUE[place]
            }
            Self::Kept => "kept",
            Self::Idle => "idle",
            Self::NotRecorded => "gap",
        }
    }

    /// A pattern, for what is not a plain figure.
    fn fill(self) -> Attribute<'static> {
        match self {
            Self::Estimate(place) => ("fill", HATCH[Self::hue(place)]),
            Self::Kept => ("fill", "url(#hatch-kept)"),
            Self::NotRecorded => ("fill", "url(#hatch-gap)"),
            _ => ("", ""),
        }
    }
}

/// The patterns that the drawings of a page use, once.
pub(super) fn patterns() -> Html {
    let lines = |id: &'static str, class: &'static str, d: &'static str| {
        let about = [
            ("id", id),
            ("class", class),
            ("width", "6"),
            ("height", "6"),
            ("patternUnits", "userSpaceOnUse"),
        ];
        let ground = el("rect", &[("width", "6"), ("height", "6")], "");
        let lines = el("path", &[("d", d)], "");
        el("pattern", &about, Html::from([ground, lines]))
    };
    let up = "M-1 1L1 -1M0 6L6 0M5 7L7 5";
    let down = "M-1 5L1 7M0 0L6 6M5 -1L7 1";
    let all = [
        lines("hatch-0", "hatch hue-0", up),
        lines("hatch-1", "hatch hue-1", up),
        lines("hatch-none", "hatch hue-none", up),
        // A solid grey would be taken for the ink of the text where contrast is high.
        lines("hatch-kept", "hatch kept", "M0 1H6M0 4H6"),
        lines("hatch-gap", "hatch gap", down),
    ];
    let about = [
        ("class", "patterns"),
        ("aria-hidden", "true"),
        ("width", "0"),
        ("height", "0"),
    ];
    el("svg", &about, el("defs", &[], Html::from(all)))
}

/// A part of 1 as a width.
fn part(size: f64) -> String {
    format!("{:.3}%", size.clamp(0.0, 1.0) * 100.0)
}

fn pixels(size: f64) -> String {
    format!("{size:.1}")
}

fn rect(class: &str, ink: Ink, at: [&str; 4], round: &str) -> Html {
    let class = format!("{class} {}", ink.class());
    let [x, y, width, height] = at;
    let about = [
        ("class", class.trim()),
        ("x", x),
        ("y", y),
        ("width", width),
        ("height", height),
        ("rx", round),
        ink.fill(),
    ];
    el("rect", &about, "")
}

/// The sign of a series beside its name.
pub(super) fn swatch(ink: Ink) -> Html {
    let about = [
        ("class", "swatch"),
        ("aria-hidden", "true"),
        ("width", "14"),
        ("height", "14"),
    ];
    el("svg", &about, rect("", ink, ["1", "1", "12", "12"], "3"))
}

/// Parts of a whole beside each other, from 0 to 1.
pub(super) fn bar(parts: &[(Ink, f64)], height: u32) -> Html {
    let height = height.to_string();
    let mut at = 0.0;
    let rects = parts.iter().filter(|it| it.1 > 0.0).map(|(ink, size)| {
        let x = part(at);
        at += size;
        rect("cut", *ink, [&x, "0", &part(*size), &height], "2")
    });
    let rects: Html = rects.collect();
    let about = [
        ("class", "bar"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", height.as_str()),
    ];
    el("svg", &about, rects)
}

/// Amounts beside each other on a line that has zero in it, for a day of the calendar. Those above
/// zero go to the right of it, and those below to the left. The whole width goes from `below` to
/// `above`. All of it is hatched if something of the day is not known.
pub(super) fn balance(
    parts: &[(Ink, f64)],
    (above, below): (f64, f64),
    is_partly_known: bool,
    height: u32,
) -> Html {
    let height = height.to_string();
    let whole = (above + below).max(f64::MIN_POSITIVE);
    let zero = below / whole;
    let (mut right, mut left) = (zero, zero);
    let rects = parts.iter().filter(|it| it.1 != 0.0).map(|(ink, size)| {
        let long = size.abs() / whole;
        let x = if *size > 0.0 {
            right += long;
            right - long
        } else {
            left -= long;
            left
        };
        rect("cut", *ink, [&part(x), "0", &part(long), &height], "2")
    });
    let rects: Html = rects.collect();
    let whole = ["0", "0", "100%", &height];
    let ground = is_partly_known.then(|| rect("cut", Ink::NotRecorded, whole, "2"));
    let zero = part(zero);
    let zero = [
        ("class", "zero"),
        ("x1", zero.as_str()),
        ("x2", zero.as_str()),
        ("y1", "0"),
        ("y2", height.as_str()),
    ];
    let zero = (below > 0.0).then(|| el("line", &zero, ""));
    let about = [
        ("class", "bar"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", height.as_str()),
    ];
    el(
        "svg",
        &about,
        Html::from([ground.into(), rects, zero.into()]),
    )
}

/// What part of a column is not known, from 0 to 1. Its ground is hatched for it.
#[derive(Clone, Copy)]
pub(super) enum Unknown {
    /// A part of the time, as high.
    High(f64),
    /// A part of the days, as wide and over the whole height. An amount can be below zero, and a
    /// part of the height would look like one.
    Wide(f64),
}

/// One column: what is on it from zero on, up or down, what is said of it, and what stands under
/// it.
pub(super) struct Column {
    pub(super) parts: Vec<(Ink, f64)>,
    /// What is not known of it.
    pub(super) unknown: Unknown,
    pub(super) says: String,
    pub(super) label: String,
    pub(super) under: String,
    pub(super) is_open: bool,
}

/// What a chart is measured by: its top, how far it goes below zero, and the lines with their
/// names.
pub(super) struct Scale {
    pub(super) top: f64,
    pub(super) below: f64,
    pub(super) ticks: Vec<(f64, String)>,
    /// A line that is no tick, with its name.
    pub(super) limit: Option<(f64, String)>,
}

impl Scale {
    /// One without lines.
    pub(super) const fn plain(top: f64, below: f64) -> Self {
        Self {
            top,
            below,
            ticks: Vec::new(),
            limit: None,
        }
    }

    /// How far under the top this is, in a chart that is so high.
    fn y(&self, at: f64, height: f64) -> f64 {
        height * (self.top - at) / (self.top + self.below)
    }
}

/// The box around a drawing. `usage.js` goes through its marks with the arrow keys.
fn chart(class: &str, name: &str, inside: impl Into<Html>) -> Html {
    let class = format!("chart {class}");
    let tip = el("p", &[("class", "tip"), ("role", "status")], "");
    let about = [
        ("class", class.as_str()),
        ("role", "group"),
        ("aria-label", name),
        ("tabindex", "0"),
    ];
    el("div", &about, Html::from([inside.into(), tip]))
}

fn drawing(name: &str, height: f64, inside: Html) -> Html {
    let height = pixels(height);
    let about = [
        ("class", "marks"),
        ("role", "img"),
        ("aria-label", name),
        ("width", "100%"),
        ("height", height.as_str()),
    ];
    el("svg", &about, inside)
}

fn line(class: &str, y: f64) -> Html {
    let y = pixels(y);
    let about = [
        ("class", class),
        ("x1", "0"),
        ("x2", "100%"),
        ("y1", y.as_str()),
        ("y2", y.as_str()),
    ];
    el("line", &about, "")
}

fn text(class: &str, x: &str, y: f64, anchor: &str, words: &str) -> Html {
    let y = pixels(y);
    let about = [
        ("class", class),
        ("x", x),
        ("y", y.as_str()),
        ("text-anchor", anchor),
    ];
    el("text", &about, words)
}

/// Room above the top line for its name.
const ABOVE: f64 = 20.0;

/// The names of the ticks, at the left of a chart.
fn axis(scale: &Scale, height: f64) -> Html {
    let names = scale.ticks.iter().map(|(at, name)| {
        let y = ABOVE + scale.y(*at, height) + 4.0;
        text("", "100%", y, "end", name)
    });
    let about = [
        ("class", "axis"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", &pixels(height + ABOVE + 1.0)),
    ];
    el("svg", &about, names.collect::<Html>())
}

fn lines(scale: &Scale, height: f64) -> Html {
    let y = |at: f64| ABOVE + scale.y(at, height);
    let ticks = scale.ticks.iter().map(|(at, _)| {
        let is_zero = *at == 0.0 && scale.below > 0.0;
        line(if is_zero { "zero" } else { "tick" }, y(*at))
    });
    let limit = scale.limit.as_ref().map(|(at, name)| {
        let name = text("", "0", y(*at) - 6.0, "start", name);
        Html::from([line("limit", y(*at)), name])
    });
    Html::from([ticks.collect(), limit.into()])
}

/// What stands under the columns. With many of them, only some have a name.
fn names(columns: &[Column]) -> Html {
    let count = columns.len().max(1);
    let step = if count <= 14 { 1 } else { count.div_ceil(6) };
    let mut before = "";
    let names = columns.iter().enumerate().step_by(step).map(|(at, it)| {
        let x = part(middle(at, count));
        let name = text("", &x, 14.0, "middle", &it.label);
        let is_new = it.under != before;
        before = &it.under;
        let under = is_new.then(|| text("", &x, 30.0, "middle", &it.under));
        Html::from([name, under.into()])
    });
    let about = [
        ("class", "names"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", "34"),
    ];
    el("svg", &about, names.collect::<Html>())
}

#[allow(clippy::cast_precision_loss)]
fn middle(at: usize, count: usize) -> f64 {
    (at as f64 + 0.5) / count as f64
}

/// The slot of a column, over the whole height, so that it is easy to hit.
fn slot(at: usize, count: usize, height: f64, class: &str, says: &str, inside: Html) -> Html {
    let half = middle(0, count);
    let (x, width) = (part(middle(at, count) - half), part(half * 2.0));
    let about = [
        ("class", class),
        ("x", x.as_str()),
        ("width", width.as_str()),
        ("height", &pixels(height)),
    ];
    let hit = [("class", "hit"), ("width", "100%"), ("height", "100%")];
    let hit = el("rect", &hit, "");
    el(
        "svg",
        &about,
        Html::from([el("title", &[], says), hit, inside]),
    )
}

/// The ground of a slot, hatched for the part of which nothing is known.
fn unknown(size: Unknown, whole: f64, above: f64) -> Option<Html> {
    let (long, wide) = match size {
        Unknown::High(size) => (whole * size.clamp(0.0, 1.0), 1.0),
        Unknown::Wide(size) => (whole, size.clamp(0.0, 1.0)),
    };
    (long > 0.0 && wide > 0.0).then(|| {
        let at = [
            "0",
            &pixels(above + whole - long),
            &part(wide),
            &pixels(long),
        ];
        rect("unknown", Ink::NotRecorded, at, "0")
    })
}

/// What is stacked in a slot, from zero up and from zero down. Only the ends are round.
fn stack(parts: &[(Ink, f64)], scale: &Scale, height: f64, above: f64) -> Html {
    let both = [true, false].map(|is_up| {
        let mut pieces = Vec::new();
        let its = |it: &&(Ink, f64)| if is_up { it.1 > 0.0 } else { it.1 < 0.0 };
        let parts: Vec<&(Ink, f64)> = parts.iter().filter(its).collect();
        let mut sum = 0.0;
        for (at, (ink, size)) in parts.iter().enumerate() {
            let is_last = at + 1 == parts.len();
            let near = above + scale.y(sum, height);
            sum += size;
            let far = above + scale.y(sum, height);
            // The ground is seen between two of them.
            let gap = if at == 0 { 0.0 } else { 2.0 };
            let long = ((near - far).abs() - gap).max(1.0);
            let y = if is_up { far } else { far - long };
            let is_round = is_last && long > 6.0;
            let piece = |y: f64, long: f64, round: &str| {
                let at = ["19%", &pixels(y), "62%", &pixels(long)];
                rect("column", *ink, at, round)
            };
            pieces.push(piece(y, long, if is_round { "4" } else { "0" }));
            // The corners at the other end are square again. A paler one has an edge, which this
            // would cut.
            if is_round && *ink != Ink::Idle {
                let y = if is_up { y + 4.0 } else { y };
                pieces.push(piece(y, long - 4.0, "0"));
            }
        }
        // As a whole it can grow from zero.
        let class = if is_up { "stack" } else { "stack down" };
        (!pieces.is_empty()).then(|| el("g", &[("class", class)], Html::from(pieces)))
    });
    both.into_iter().flatten().collect()
}

/// A column for each day or week.
pub(super) fn columns(name: &str, columns: &[Column], scale: &Scale, height: f64) -> Html {
    let count = columns.len();
    let whole = height + ABOVE;
    let marks = columns.iter().enumerate().map(|(at, it)| {
        let class = if it.is_open { "spot open" } else { "spot" };
        let ground = unknown(it.unknown, height, ABOVE).into();
        let stack = stack(&it.parts, scale, height, ABOVE);
        let inside = Html::from([ground, stack]);
        slot(at, count, whole, class, &it.says, inside)
    });
    let marks = Html::from([lines(scale, height), marks.collect()]);
    let inside = [
        axis(scale, height),
        drawing(name, whole + 1.0, marks),
        names(columns),
    ];
    chart("with-axis", name, inside)
}

/// The same without lines and names, for a row of its own.
pub(super) fn small_columns(name: &str, columns: &[Column], scale: &Scale) -> Html {
    let height = 44.0;
    let count = columns.len();
    let marks = columns.iter().enumerate().map(|(at, it)| {
        let class = if it.is_open { "spot open" } else { "spot" };
        let ground = unknown(it.unknown, height, 0.0).into();
        let stack = stack(&it.parts, scale, height, 0.0);
        slot(
            at,
            count,
            height,
            class,
            &it.says,
            Html::from([ground, stack]),
        )
    });
    let zero = if scale.below > 0.0 { "zero" } else { "tick" };
    let ground = line(zero, scale.y(0.0, height) + 0.5);
    let marks = Html::from([marks.collect(), ground]);
    chart("small", name, drawing(name, height + 1.0, marks))
}

/// A line of a running total: its ink, its name, and where it is at the end of each column, from
/// when something is known.
pub(super) struct Running {
    pub(super) ink: Ink,
    pub(super) name: String,
    pub(super) points: Vec<Option<f64>>,
}

/// Lines over the same columns. Of those, what is said, what is not known and the names are used.
pub(super) fn running(
    name: &str,
    all: &[Running],
    columns: &[Column],
    scale: &Scale,
    height: f64,
) -> Html {
    let count = columns.len();
    let y = |size: f64| ABOVE + scale.y(size, height);
    let paths = all.iter().map(|it| {
        let points = it.points.iter().enumerate();
        let points = points.filter_map(|(at, size)| {
            let is_first = at == 0 || it.points[at - 1].is_none();
            let sign = if is_first { 'M' } else { 'L' };
            let x = middle(at, count) * 1000.0;
            Some(format!("{sign}{x:.1} {:.1}", y((*size)?)))
        });
        let class = match it.ink {
            Ink::Estimate(_) => format!("line about {}", it.ink.class()),
            _ => format!("line {}", it.ink.class()),
        };
        let path = points.collect::<String>();
        el("path", &[("class", class.as_str()), ("d", &path)], "")
    });
    let whole = pixels(height + ABOVE);
    let room = format!("0 0 1000 {whole}");
    let about = [
        ("class", "lines"),
        ("viewBox", room.as_str()),
        ("preserveAspectRatio", "none"),
        ("width", "100%"),
        ("height", whole.as_str()),
    ];
    let paths = el("svg", &about, paths.collect::<Html>());
    let dot = |it: &Running, x: &str, size: f64| {
        let class = format!("dot {}", it.ink.class());
        let about = [
            ("class", class.as_str()),
            ("cx", x),
            ("cy", &pixels(y(size))),
            ("r", "4"),
        ];
        el("circle", &about, "")
    };
    let end = part(middle(count.saturating_sub(1), count));
    let ends = all
        .iter()
        .filter_map(|it| Some(dot(it, &end, (*it.points.last()?)?)));
    let marks = columns.iter().enumerate().map(|(at, it)| {
        let there = [
            ("class", "cross"),
            ("x1", "50%"),
            ("x2", "50%"),
            ("y1", &pixels(ABOVE)),
            ("y2", &whole),
        ];
        let dots = all
            .iter()
            .filter_map(|line| Some(dot(line, "50%", line.points[at]?)));
        let there = Html::from([el("line", &there, ""), dots.collect()]);
        slot(at, count, height + ABOVE, "spot moment", &it.says, there)
    });
    let grounds = columns.iter().enumerate().map(|(at, it)| {
        let half = middle(0, count);
        let (x, width) = (part(middle(at, count) - half), part(half * 2.0));
        let about = [("x", x.as_str()), ("width", width.as_str())];
        unknown(it.unknown, height, ABOVE).map(|ground| el("svg", &about, ground))
    });
    let grounds: Html = grounds.flatten().collect();
    let inside = Html::from([
        grounds,
        lines(scale, height),
        paths,
        ends.collect(),
        marks.collect(),
    ]);
    // Two names never stand on each other. Each keeps a line to its own end.
    let mut ends: Vec<(&Running, f64)> = all
        .iter()
        .filter_map(|it| Some((it, y((*it.points.last()?)?))))
        .collect();
    ends.sort_by(|one, other| one.1.total_cmp(&other.1));
    let mut places: Vec<f64> = Vec::new();
    for (_, y) in &ends {
        let least = places.last().map_or(ABOVE, |before| before + 18.0);
        places.push(y.max(least));
    }
    let mut most = ABOVE + height;
    for place in places.iter_mut().rev() {
        *place = place.min(most);
        most = *place - 18.0;
    }
    let named = ends.iter().zip(&places).map(|((it, y), place)| {
        let about = [
            ("class", "tick"),
            ("x1", "2"),
            ("x2", "14"),
            ("y1", &pixels(*y)),
            ("y2", &pixels(*place)),
        ];
        let name = text("", "18", place + 4.0, "start", &it.name);
        Html::from([el("line", &about, ""), name])
    });
    let about = [
        ("class", "ends"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", whole.as_str()),
    ];
    let inside = [
        axis(scale, height),
        drawing(name, height + ABOVE + 1.0, inside),
        el("svg", &about, named.collect::<Html>()),
        names(columns),
    ];
    chart("with-axis with-ends", name, inside)
}

/// A stretch of a strip, from 0 to 1.
pub(super) struct Block {
    pub(super) ink: Ink,
    pub(super) at: (f64, f64),
    /// Nothing for the ground on which the others are.
    pub(super) says: Option<String>,
}

/// A strip for each GPU, and the names of the times under them.
pub(super) fn strips(name: &str, strips: &[(String, Vec<Block>)], times: &[(f64, String)]) -> Html {
    let rows = strips.iter().map(|(gpu, blocks)| {
        let blocks = blocks.iter().map(|it| {
            let (from, to) = it.at;
            // One that is thinner than its edge would not be seen.
            let class = match (&it.says, to - from < 0.004) {
                (None, _) => "ground",
                (Some(_), true) => "spot cut thin",
                (Some(_), false) => "spot cut",
            };
            let (x, width) = (part(from), part(to - from));
            let class = format!("{class} {}", it.ink.class());
            let about = [
                ("class", class.as_str()),
                ("x", x.as_str()),
                ("width", width.as_str()),
                ("height", "26"),
                ("rx", "3"),
                it.ink.fill(),
            ];
            let says = it.says.as_ref().map(|says| el("title", &[], says));
            el("rect", &about, says)
        });
        let name = el("span", &[("class", "gpu")], gpu);
        let strip = drawing(gpu, 26.0, blocks.collect());
        Html::from([name, strip])
    });
    let mut free = 0.0;
    let times = times.iter().map(|(at, name)| {
        // In a narrow window a letter takes this part of a strip. A time that would touch the one
        // before it is left out there.
        let wide = 0.06 * f64::from(u32::try_from(name.chars().count()).unwrap_or(0));
        let (anchor, from) = match *at < 0.02 {
            true => ("start", *at),
            false => ("middle", *at - wide / 2.0),
        };
        let has_room = from >= free;
        if has_room {
            free = from + wide;
        }
        let class = if has_room { "" } else { "less" };
        text(class, &part(*at), 14.0, anchor, name)
    });
    let about = [
        ("class", "names"),
        ("aria-hidden", "true"),
        ("width", "100%"),
        ("height", "18"),
    ];
    let times = el("svg", &about, times.collect::<Html>());
    chart("strips", name, [rows.collect(), times])
}

/// Lines at round numbers from a little less than the least, if that is below zero, up to a little
/// more than the most.
pub(super) fn round_scale(least: f64, most: f64) -> Scale {
    let (least, most) = (least.min(0.0), most.max(0.0));
    let most = if most > least { most } else { 1.0 };
    let power = 10_f64.powf(((most - least) / 4.0).log10().floor());
    // How many lines there are above zero and below it. A hair more needs none.
    let count = |size: f64, step: f64| (size / step - 1e-9).ceil().max(0.0);
    let steps = [1.0, 2.0, 2.5, 5.0, 10.0, 20.0, 25.0, 50.0].map(|it| it * power);
    let is_enough = |step: &f64| count(most, *step) + count(-least, *step) <= 4.0;
    let step = steps.into_iter().find(is_enough);
    let step = step.unwrap_or(power * 100.0);
    let down = count(-least, step);
    let up = if down > 0.0 { count(most, step) } else { 4.0 };
    // As many decimals as tell each line from the next.
    let is_whole = |decimals: &i32| {
        let step = step * 10_f64.powi(*decimals);
        (step - step.round()).abs() < 1e-6
    };
    // A part of an amount has two at least, as money is written.
    let decimals = match (0..9).find(is_whole).unwrap_or(9) {
        0 => 0,
        more => usize::try_from(more).unwrap_or(0).max(2),
    };
    let ticks = (-4_i32..=4).map(f64::from);
    let ticks = ticks.filter(|at| (-down..=up).contains(at)).map(|at| {
        let at = at * step;
        (at, format!("{at:.decimals$}"))
    });
    Scale {
        top: up * step,
        below: down * step,
        ticks: ticks.collect(),
        limit: None,
    }
}
