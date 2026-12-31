//! Works out from the record who had the GPUs for how long.
//!
//! Each second of each GPU counts once. If two renters were on one, which hostmux is there to
//! prevent, it counts for the one who had it first.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use super::lines::{self, Line, Span};
use super::record::Extent;
use super::{DAY, Day, Files, Month, Why};
use crate::clock::Timestamp;
use crate::coordinator::book::Kind;
use crate::names::{GpuId, Marketplace};

/// Seconds of GPUs, by what they were.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Time {
    /// How long the machine was watched. One second is one, however many GPUs it has.
    pub recorded: u64,
    /// A renter had them, by marketplace.
    pub rented: BTreeMap<Marketplace, u64>,
    /// They were kept for a marketplace, and nobody was on them.
    pub kept: u64,
    /// hostmux tested sharing with them.
    pub tested: u64,
    /// Nobody had them.
    pub idle: u64,
}

impl Time {
    /// All of them together.
    #[must_use]
    pub fn all(&self) -> u64 {
        self.taken() + self.kept + self.tested + self.idle
    }

    /// Those that a renter had.
    #[must_use]
    pub fn taken(&self) -> u64 {
        self.rented.values().sum()
    }

    fn add(&mut self, other: &Self) {
        self.recorded += other.recorded;
        self.kept += other.kept;
        self.tested += other.tested;
        self.idle += other.idle;
        for (name, seconds) in &other.rented {
            *self.rented.entry(name.clone()).or_default() += seconds;
        }
    }
}

/// Somebody who had GPUs in the period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Had {
    /// Who.
    pub span: Span,
    /// Until when. `None` if they had them still at the end of what was counted.
    pub ended: Option<Timestamp>,
}

/// What the record says of a period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// The first moment that counts: the period's, or that of the whole record if it is later.
    /// Nothing if the record has nothing of the period.
    pub since: Option<Timestamp>,
    /// Where the count ends.
    pub until: Option<Timestamp>,
    /// Every GPU that counts in it, with when it did.
    pub gpus: BTreeMap<GpuId, Vec<(Timestamp, Timestamp)>>,
    /// Everything together.
    pub total: Time,
    /// By day, for each day of which something was recorded.
    pub days: BTreeMap<Day, Time>,
    /// When nothing was recorded between the two.
    pub gaps: Vec<(Timestamp, Timestamp)>,
    /// Everybody, in the order in which they began.
    pub had: Vec<Had>,
    /// The months whose file was set aside, each with why, and when the record goes on after one
    /// that was damaged.
    pub aside: Vec<(Month, Why, Option<Timestamp>)>,
    /// The months whose file turned out not to be readable now.
    pub unreadable: Vec<Month>,
}

/// One GPU while the record is read.
#[derive(Default)]
struct Seat {
    is_there: bool,
    /// Who is on it, by their place in the list, the first who came first.
    on: Vec<usize>,
}

/// What a second of a GPU counts as.
#[derive(Clone, Copy)]
enum As {
    Rented(usize),
    Kept,
    Tested,
    Idle,
}

struct Sweep {
    from: u64,
    to: u64,
    /// How far it has come, while something is recorded.
    at: Option<u64>,
    /// Where the last recorded stretch ended.
    left_at: Option<u64>,
    seats: BTreeMap<GpuId, Seat>,
    /// Every GPU that was counted, with when.
    gpus: BTreeMap<GpuId, Vec<(u64, u64)>>,
    /// Everybody so far, with where their marketplace is in `names`.
    had: Vec<(Had, usize)>,
    places: BTreeMap<String, usize>,
    names: Vec<Marketplace>,
    days: BTreeMap<u64, Counted>,
    gaps: Vec<(u64, u64)>,
    first: Option<u64>,
    /// When the record began to say something again, in this order.
    begun: Vec<u64>,
}

#[derive(Default)]
struct Counted {
    recorded: u64,
    rented: Vec<u64>,
    kept: u64,
    tested: u64,
    idle: u64,
}

impl Sweep {
    /// Counts everything up to this moment as it is now.
    fn advance(&mut self, to: u64) {
        let Some(at) = self.at else { return };
        if to <= at {
            return;
        }
        self.at = Some(to);
        let (mut from, to) = (at.max(self.from), to.min(self.to));
        if from >= to {
            return;
        }
        self.first.get_or_insert(from);
        let mut kinds: Vec<As> = Vec::with_capacity(self.seats.len());
        for (gpu, seat) in &self.seats {
            if seat.is_there || !seat.on.is_empty() {
                kinds.push(self.kind_of(seat));
                match self.gpus.get_mut(gpu) {
                    Some(there) => match there.last_mut() {
                        Some(last) if last.1 == from => last.1 = to,
                        _ => there.push((from, to)),
                    },
                    None => drop(self.gpus.insert(gpu.clone(), vec![(from, to)])),
                }
            }
        }
        while from < to {
            let day = from / DAY;
            let end = to.min((day + 1) * DAY);
            let long = end - from;
            let counted = self.days.entry(day).or_default();
            counted.recorded += long;
            counted.rented.resize(self.names.len(), 0);
            for kind in &kinds {
                *match kind {
                    As::Rented(name) => &mut counted.rented[*name],
                    As::Kept => &mut counted.kept,
                    As::Tested => &mut counted.tested,
                    As::Idle => &mut counted.idle,
                } += long;
            }
            from = end;
        }
    }

    fn kind_of(&self, seat: &Seat) -> As {
        let of = |kind: Kind| {
            let mut on = seat.on.iter().map(|place| &self.had[*place]);
            on.find(|(had, _)| had.span.kind == kind)
        };
        match (of(Kind::Renter), of(Kind::Rehearsal), of(Kind::Standing)) {
            (Some((_, name)), _, _) => As::Rented(*name),
            (None, Some(_), _) => As::Tested,
            (None, None, Some(_)) => As::Kept,
            (None, None, None) => As::Idle,
        }
    }

    /// Notes somebody as there, also one who was there before.
    fn seat(&mut self, span: Span) {
        // A coordinator whose holds were lost counts them from one again.
        let known = self.places.get(&span.id).copied();
        let known = known.filter(|place| self.had[*place].0.span.since == span.since);
        let place = match known {
            Some(place) => {
                let had = &mut self.had[place].0;
                (had.span, had.ended) = (span, None);
                place
            }
            None => {
                let known = self.names.iter().position(|it| *it == span.marketplace);
                let name = known.unwrap_or_else(|| {
                    self.names.push(span.marketplace.clone());
                    self.names.len() - 1
                });
                let place = self.had.len();
                self.places.insert(span.id.clone(), place);
                self.had.push((Had { span, ended: None }, name));
                place
            }
        };
        for gpu in &self.had[place].0.span.gpus {
            let on = &mut self.seats.entry(gpu.clone()).or_default().on;
            if !on.contains(&place) {
                on.push(place);
                on.sort_by_key(|place| (self.had[*place].0.span.since, *place));
            }
        }
    }

    fn take(&mut self, line: Line, is_first: bool) {
        match line {
            Line::Record { .. } => {}
            Line::State { at, gpus, open } => {
                // Nothing is counted twice, whatever a file says.
                let now = match self.at {
                    Some(_) => at.unix(),
                    None => at.unix().max(self.left_at.unwrap_or(0)),
                };
                if self.at.is_some_and(|before| is_first && now > before) {
                    // Whatever was between the two files is not known.
                    self.left_at = self.at.take();
                }
                // Those who are not named ended where the last thing was known of them.
                let end = self.left_at.filter(|_| self.at.is_none()).unwrap_or(now);
                self.advance(now);
                if self.at.is_none() {
                    if let Some(left_at) = self.left_at.filter(|left_at| *left_at < now) {
                        self.gaps.push((left_at, now));
                    }
                    self.at = Some(now);
                    self.begun.push(now);
                }
                self.seats.clear();
                for gpu in gpus.into_keys() {
                    self.seats.entry(gpu).or_default().is_there = true;
                }
                let still: Vec<&String> = open.iter().map(|span| &span.id).collect();
                for (id, place) in &self.places {
                    let had = &mut self.had[*place].0;
                    if had.ended.is_none() && !still.contains(&id) {
                        had.ended = Some(Timestamp::from_unix(end).max(had.span.since));
                    }
                }
                for span in open {
                    self.seat(span);
                }
            }
            Line::Began { at, hold } => {
                self.advance(at.unix());
                self.seat(hold);
            }
            Line::Ended { at, id } => {
                self.advance(at.unix());
                if let Some(place) = self.places.get(&id) {
                    let had = &mut self.had[*place].0;
                    had.ended = Some(at.max(had.span.since));
                    for gpu in &had.span.gpus {
                        if let Some(seat) = self.seats.get_mut(gpu) {
                            seat.on.retain(|on| on != place);
                        }
                    }
                }
            }
            Line::Stopped { at } => {
                self.advance(at.unix());
                self.left_at = Some(at.unix());
                self.at = None;
            }
        }
    }

    fn tally(self, begins: Option<u64>, end: u64) -> Tally {
        let moment = Timestamp::from_unix;
        let mut days = BTreeMap::new();
        let mut total = Time::default();
        for (day, counted) in self.days {
            let rented = self.names.iter().cloned().zip(counted.rented);
            let time = Time {
                recorded: counted.recorded,
                rented: rented.filter(|(_, seconds)| *seconds > 0).collect(),
                kept: counted.kept,
                tested: counted.tested,
                idle: counted.idle,
            };
            total.add(&time);
            days.insert(Day::from_number(day), time);
        }
        let since = begins.map(|begins| begins.max(self.from));
        let gaps = self.gaps.iter().filter_map(|(from, to)| {
            let (from, to) = ((*from).max(since?), (*to).min(end));
            (from < to).then(|| (moment(from), moment(to)))
        });
        let mut had: Vec<Had> = self.had.into_iter().map(|(had, _)| had).collect();
        for it in &mut had {
            // Whoever left later had them still when the period ended.
            it.ended = it.ended.filter(|ended| ended.unix() <= end);
        }
        had.retain(|it| {
            let is_over = it.ended.is_some_and(|ended| ended.unix() <= self.from);
            it.span.since.unix() < end && !is_over
        });
        had.sort_by_key(|it| it.span.since);
        Tally {
            since: since.map(moment),
            until: since.map(|_| moment(end)),
            gpus: self
                .gpus
                .into_iter()
                .map(|(gpu, there)| {
                    let there = there.into_iter();
                    let there = there.map(|(from, to)| (moment(from), moment(to)));
                    (gpu, there.collect())
                })
                .collect(),
            total,
            days,
            gaps: gaps.collect(),
            had,
            ..Tally::default()
        }
    }
}

/// Counts the days from `first` to `last`, both of them whole. Only the files of their months are
/// read, and of the one that `live` names only what is whole.
///
/// # Errors
///
/// Fails if the directory or a file cannot be read. A file that makes no sense is named in the
/// answer instead.
pub fn tally(directory: &Path, first: Day, last: Day, live: Option<Extent>) -> io::Result<Tally> {
    let mut files = Files::of(directory)?;
    if let Some(live) = live {
        // A month that began since is not whole yet.
        files.months.retain(|month| *month <= live.month);
    }
    let moment = |day: Day| Timestamp::from_unix(day.start());
    let (from, to) = (first.start(), last.start() + DAY);
    let months = Month::of(moment(first))..=Month::of(moment(last));
    let mut sweep = Sweep {
        from,
        to,
        at: None,
        left_at: None,
        seats: BTreeMap::new(),
        gpus: BTreeMap::new(),
        had: Vec::new(),
        places: BTreeMap::new(),
        names: Vec::new(),
        days: BTreeMap::new(),
        gaps: Vec::new(),
        first: None,
        begun: Vec::new(),
    };
    let mut unreadable = Vec::new();
    // If there is an older one, the record did not begin in this period.
    let is_older = |month: &Month| *month < *months.start();
    let has_older = files.months.iter().any(is_older);
    let has_older = has_older || files.aside.iter().any(|(month, ..)| is_older(month));
    if has_older {
        sweep.left_at = Some(months.start().start());
    }
    let newest = files.months.last().copied();
    for month in files.months.iter().filter(|month| months.contains(month)) {
        let mut bytes = match fs::read(directory.join(month.file())) {
            Ok(bytes) => bytes,
            // It was cleared or set aside just now.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let live = live.filter(|live| live.month == *month);
        if let Some(live) = live {
            bytes.truncate(usize::try_from(live.length).unwrap_or(usize::MAX));
        }
        let mut read = Vec::new();
        if lines::read(&bytes, *month, |line, _| read.push(line)).is_err() {
            unreadable.push(*month);
            continue;
        }
        for (place, line) in read.into_iter().enumerate() {
            sweep.take(line, place == 0);
        }
        match live {
            Some(live) => sweep.advance(live.until.unix()),
            // It was written to its end, or `stopped` says where that was.
            None if Some(*month) != newest => sweep.advance(month.end()),
            None => {}
        }
    }
    let known = [sweep.at, sweep.left_at].into_iter().flatten().max();
    let known = known.filter(|_| sweep.first.is_some() || !sweep.begun.is_empty());
    let begins = match has_older {
        true => known.map(|_| from),
        false => sweep.begun.first().copied(),
    };
    let begins = begins.filter(|begins| *begins < to);
    let end = known.unwrap_or(from).clamp(from, to);
    let begun = std::mem::take(&mut sweep.begun);
    let mut tally = sweep.tally(begins, end);
    let aside = files.aside.iter().map(|(month, why, _)| (*month, *why));
    let mut aside: Vec<(Month, Why)> = aside.filter(|(it, _)| months.contains(it)).collect();
    aside.dedup();
    let goes_on = |month: &Month| begun.iter().find(|at| **at >= month.start());
    tally.aside = aside
        .into_iter()
        .map(|(month, why)| {
            let again = goes_on(&month).filter(|_| why == Why::Damaged);
            (month, why, again.map(|at| Timestamp::from_unix(*at)))
        })
        .collect();
    tally.unreadable = unreadable;
    Ok(tally)
}
