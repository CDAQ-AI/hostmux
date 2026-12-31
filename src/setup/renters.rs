//! `usage`: which marketplace had the GPUs and when, and what that earned.
//!
//! The coordinator answers it, from its own record, as it does for `status`. Nothing here is
//! worked out twice: what is shown is what the coordinator says, with names and units.

use std::collections::BTreeMap;
use std::io::{self, Write};

use serde_json::{Value, json};

use super::figures::Sum;
use super::known::{self, Known, Recorded, Said};
use super::repair::does_not_run;
use super::status::{list, socket, text, time, title};
use super::{attention, earnings, failed, says_yes, show, to_change, usage};
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::coordinator::TICK;
use crate::engine::host::Look;
use crate::local::client::Silence;
use crate::recipe::Kit;
use crate::recipe::machine::NAME;
use crate::text::printable;
use crate::usage::money::Amount;
use crate::usage::{Day, KEPT_DAYS};

/// How many days are shown if nobody says it.
const DAYS: u64 = 30;

/// Which table is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rows {
    /// One for each marketplace.
    Marketplaces,
    /// One for each day.
    Days,
    /// One for each rental.
    Rentals,
}

/// How it is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Text,
    Json,
    Csv,
}

struct Wanted {
    first: Day,
    last: Day,
    rows: Rows,
    form: Form,
    follow: bool,
}

/// Reads the options. `None` if they do not go together.
fn wanted(args: &[&str], today: Day) -> Option<Wanted> {
    let (mut days, mut from, mut to) = (None, None, None);
    let (mut rows, mut form, mut follow) = (None, None, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let day = |text: Option<&&str>| Day::try_from((*text?).to_owned()).ok();
        let is_twice = match *arg {
            "--days" => {
                let count: u64 = args.next()?.parse().ok()?;
                let count = Some(count).filter(|it| (1..=KEPT_DAYS).contains(it))?;
                days.replace(count).is_some()
            }
            "--from" => from.replace(day(args.next())?).is_some(),
            "--to" => to.replace(day(args.next())?).is_some(),
            "--by-day" => rows.replace(Rows::Days).is_some(),
            "--rentals" => rows.replace(Rows::Rentals).is_some(),
            "--json" => form.replace(Form::Json).is_some(),
            "--csv" => form.replace(Form::Csv).is_some(),
            "--follow" => std::mem::replace(&mut follow, true),
            _ => return None,
        };
        if is_twice {
            return None;
        }
    }
    let last = to.unwrap_or(today);
    let first = from.unwrap_or_else(|| last.back(days.unwrap_or(DAYS) - 1));
    let is_clear = (from.is_none() || days.is_none())
        && first <= last
        && last.number() - first.number() < KEPT_DAYS;
    let has_period = days.is_some() || from.is_some() || to.is_some();
    let is_alone = !has_period && rows.is_none() && form != Some(Form::Csv);
    (is_clear && (!follow || is_alone)).then_some(Wanted {
        first,
        last,
        rows: rows.unwrap_or(Rows::Marketplaces),
        form: form.unwrap_or(Form::Text),
        follow,
    })
}

/// `hostmux usage`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn renters(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    match args {
        ["clear"] => return clear(kit, session),
        ["earnings", args @ ..] => return earnings::set(args, kit, session),
        _ => {}
    }
    let own = SystemClock::default();
    let clock = session.clock.unwrap_or(&own);
    let Some(wanted) = wanted(args, Day::of(clock.now())) else {
        return usage(session, "usage");
    };
    let look = session.hosts.look();
    if wanted.follow {
        return follow(&*look, kit, clock, wanted.form == Form::Json, session);
    }
    let answer = match ask(&*look, kit, wanted.first, wanted.last) {
        Ok(answer) => answer,
        Err((exit, why)) => return refuse(exit, &why, session),
    };
    match (wanted.form, wanted.rows) {
        (Form::Json, _) => {
            let mut answer = answer;
            answer["format"] = json!(1);
            answer["hostmux"] = json!(crate::VERSION);
            writeln!(session.out, "{answer}")?;
        }
        (Form::Csv, rows) => csv(session.out, &answer, rows, clock.now())?,
        (Form::Text, rows) => write(session.out, kit, &answer, rows, clock.now())?,
    }
    Ok(Exit::Ok)
}

fn refuse(exit: Exit, why: &str, session: &mut Session<'_>) -> io::Result<Exit> {
    show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
    Ok(exit)
}

/// Has the coordinator answer. Otherwise it says why it does not, and what to exit with.
pub(super) fn ask(
    look: &dyn Look,
    kit: &Kit,
    first: Day,
    last: Day,
) -> Result<Value, (Exit, String)> {
    let path = format!("/v1/usage?from={first}&to={last}");
    match look.read_coordinator(&socket(look), &path) {
        Ok((200, answer)) if answer["marketplaces"].is_array() => Ok(answer),
        Ok((403, _)) => {
            let why = "the coordinator tells this to root alone. Run this with `sudo`";
            Err((Exit::Failed, why.to_owned()))
        }
        Ok((404, _)) => Err((Exit::Failed, no_record())),
        Ok((_, answer)) => Err((Exit::Failed, said(&answer))),
        Err(Silence::NotAsked(why) | Silence::Unclear(why)) => match look.service(NAME) {
            Ok(service) if !service.is_active => {
                let why = does_not_run(kit, look, service.is_changing);
                Err((Exit::Attention, why))
            }
            _ if !look.is_root() => Err((Exit::Failed, format!("{why}. Run this with `sudo`"))),
            _ => Err((Exit::Failed, why)),
        },
    }
}

fn no_record() -> String {
    format!(
        "the coordinator that runs keeps no rental record. It may be of another version of hostmux: \
         `systemctl restart {NAME}` starts the one that is installed, and keeps every hold"
    )
}

/// What the coordinator says went wrong.
fn said(answer: &Value) -> String {
    let why = answer["error"]["message"].as_str();
    printable(why.unwrap_or("the coordinator did not say why it has no answer"))
}

/// `hostmux usage clear`: removes the record, after a typed yes.
fn clear(kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let look = act.as_look();
    let own = SystemClock::default();
    let today = Day::of(session.clock.unwrap_or(&own).now());
    let answer = match ask(look, kit, today.back(KEPT_DAYS - 1), today) {
        Ok(answer) => answer,
        Err((exit, why)) => return refuse(exit, &why, session),
    };
    let since = match answer["since"].as_str() {
        Some(since) => format!(", which goes back to {}", printable(since)),
        None => String::new(),
    };
    let what = format!(
        "This removes the rental record{since}, whatever of it was set aside, and the earnings that \
         are kept from the marketplaces. It cannot be undone. Holds, rentals and blocks stay as \
         they are, and a new record begins at once."
    );
    show::wrapped(session.out, "", &what)?;
    if answer["earnings"]
        .as_array()
        .is_some_and(|all| !all.is_empty())
    {
        let text = "Earnings are read, so the marketplace is asked for them again within the hour. \
                    To end that, turn them off first: `hostmux usage earnings off <marketplace>`.";
        show::wrapped(session.out, "", text)?;
    }
    if !session.person.is_there() {
        return attention(session, "nobody is at a terminal to say yes to this");
    }
    if !says_yes(session, "Remove the record?")? {
        return attention(session, "there was no yes");
    }
    match act.ask_coordinator(&socket(look), "POST", "/v1/usage/clear", None) {
        Ok((200, _)) => {
            writeln!(session.out, "The record is removed, and a new one begins.")?;
            Ok(Exit::Ok)
        }
        Ok((_, answer)) => failed(session, &said(&answer)),
        Err(Silence::NotAsked(why)) => failed(session, &why),
        Err(Silence::Unclear(why)) => {
            let why = format!("{why}. Whether the record is removed, `hostmux usage` says");
            refuse(Exit::Failed, &why, session)
        }
    }
}

/// Shows each change as the coordinator records it, until it does not answer any more.
fn follow(
    look: &dyn Look,
    kit: &Kit,
    clock: &dyn Clock,
    is_json: bool,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let mut since = Day::of(clock.now());
    // Who is known, and whether they still have their GPUs.
    let mut known: BTreeMap<String, bool> = BTreeMap::new();
    let mut is_first = true;
    loop {
        // From the day of the last look, so that a change at midnight is not missed.
        let today = Day::of(clock.now());
        let answer = match ask(look, kit, since.min(today), today) {
            Ok(answer) => answer,
            Err((exit, why)) => return refuse(exit, &why, session),
        };
        since = today;
        let mut seen = BTreeMap::new();
        for it in list(&answer["rentals"]) {
            // The same name can come again after the holds were lost.
            let id = format!("{} {}", it["id"], it["since"]);
            let is_open = it["ended"].is_null();
            let before = known.get(&id).copied();
            let is_news = match before {
                None if is_first => is_open,
                None => true,
                Some(before) => before != is_open,
            };
            if is_news && before.is_none() {
                write_change(session.out, kit, &it, "since", is_json)?;
            }
            if is_news && !is_open {
                write_change(session.out, kit, &it, "ended", is_json)?;
            } else if is_news && before.is_some() {
                write_change(session.out, kit, &it, "is_back", is_json)?;
            }
            seen.insert(id, is_open);
        }
        known = seen;
        if is_first && !is_json {
            let text = "Each change is shown as the coordinator records it. Ctrl-C ends this, and \
                        nothing else.";
            show::wrapped(session.out, "", text)?;
        }
        session.out.flush()?;
        is_first = false;
        clock.sleep(TICK);
    }
}

fn write_change(
    out: &mut dyn Write,
    kit: &Kit,
    rental: &Value,
    what: &str,
    is_json: bool,
) -> io::Result<()> {
    let event = match what {
        "since" => "began",
        other => other,
    };
    if is_json {
        return writeln!(out, "{}", json!({ "event": event, "rental": rental }));
    }
    let at = match what {
        "ended" => text(&rental["ended"]),
        _ => text(&rental["since"]),
    };
    let says = match event {
        "began" => "has",
        "ended" => "had",
        _ => "was not gone, and still has",
    };
    let gpus: Vec<String> = list(&rental["gpus"]).iter().map(text).collect();
    writeln!(out, "{at}  {} {says} {}", who(kit, rental), gpus.join(", "))
}

/// Who had GPUs, in words.
fn who(kit: &Kit, rental: &Value) -> String {
    let title = title(kit, &text(&rental["marketplace"]));
    match rental["kind"].as_str() {
        Some("standing") => format!("{title} (kept)"),
        Some("rehearsal") => "A test of hostmux's".to_owned(),
        _ => title,
    }
}

/// Seconds as hours with one decimal.
fn hours(seconds: &Value) -> String {
    hours_of(seconds.as_u64().unwrap_or(0))
}

pub(super) fn hours_of(seconds: u64) -> String {
    let tenths = (seconds + 180) / 360;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// A length of time for a person.
pub(super) fn long(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, _) => format!("{minutes} min"),
        (0, _, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    }
}

fn percent(share: &Value) -> String {
    share
        .as_f64()
        .map_or_else(|| "-".to_owned(), |share| format!("{:.1}%", share * 100.0))
}

/// An amount with its unit, and a mark if some of it is an estimate.
fn money(amount: &Value, unit: &Value, estimated: &Value) -> String {
    let Some(amount) = amount_of(amount) else {
        return "-".to_owned();
    };
    let has_estimate = amount_of(estimated).is_some_and(|it| it != Amount::default());
    let mark = if has_estimate { "~" } else { "" };
    format!("{mark}{} {}", amount.shown(), text(unit))
}

fn amount_of(value: &Value) -> Option<Amount> {
    Amount::try_from(value.as_str()?.to_owned()).ok()
}

/// Writes rows under a head. The first column stands at the left, the others at the right.
fn table(out: &mut dyn Write, head: &[&str], rows: &[Vec<String>], left: usize) -> io::Result<()> {
    let width = |column: usize| {
        let cells = rows.iter().map(|row| row[column].chars().count());
        cells
            .chain([head[column].chars().count()])
            .max()
            .unwrap_or(0)
    };
    let widths: Vec<usize> = (0..head.len()).map(width).collect();
    let head: Vec<String> = head.iter().map(|&text| text.to_owned()).collect();
    for row in std::iter::once(&head).chain(rows) {
        let cells = row.iter().zip(&widths).enumerate();
        let cells = cells.map(|(column, (cell, width))| match column < left {
            true => format!("{cell:<width$}"),
            false => format!("{cell:>width$}"),
        });
        let line = cells.collect::<Vec<_>>().join("  ");
        writeln!(out, "{}", line.trim_end())?;
    }
    Ok(())
}

/// The earnings of a marketplace, if they are read.
fn earnings_of<'a>(answer: &'a Value, marketplace: &Value) -> Option<&'a Value> {
    let all = answer["earnings"].as_array()?;
    all.iter().find(|it| it["marketplace"] == *marketplace)
}

fn write(
    out: &mut dyn Write,
    kit: &Kit,
    answer: &Value,
    rows: Rows,
    now: Timestamp,
) -> io::Result<()> {
    let (from, to) = (text(&answer["from"]), text(&answer["to"]));
    writeln!(out, "{from} to {to}, in days of UTC")?;
    if is_to_come(answer, now) {
        return writeln!(out, "This period has not begun yet.");
    }
    let Some(since) = time(&answer["since"]) else {
        writeln!(out, "Nothing was recorded in this period.")?;
        for says in set_aside(answer) {
            show::wrapped(out, "", &says)?;
        }
        return write_earnings(out, kit, answer, now);
    };
    writeln!(out)?;
    match rows {
        Rows::Marketplaces => write_marketplaces(out, kit, answer)?,
        Rows::Days => write_days(out, kit, answer, now)?,
        Rows::Rentals => write_rentals(out, kit, answer)?,
    }
    writeln!(out)?;
    let recorded = answer["total"]["recorded_s"].as_u64().unwrap_or(0);
    let until = text(&answer["until"]);
    let says = format!("Recorded: {}, from {since} to {until}.", long(recorded));
    show::wrapped(out, "", &says)?;
    for says in not_recorded(answer, now).iter().chain(&set_aside(answer)) {
        show::wrapped(out, "", says)?;
    }
    if let Some(says) = cannot_be_written(answer) {
        show::wrapped(out, "", &says)?;
    }
    write_earnings(out, kit, answer, now)
}

/// For how long and when nothing was recorded, if so.
pub(super) fn not_recorded(answer: &Value, now: Timestamp) -> Option<String> {
    let gaps = list(&answer["not_recorded"]);
    let gaps = gaps.iter().filter_map(|gap| {
        let (from, until) = (time(&gap["from"])?, time(&gap["until"])?);
        Some((until.unix() - from.unix(), from, until))
    });
    // Nor was anything since it cannot be written any more.
    let to = Day::try_from(text(&answer["to"])).ok();
    let since = time(&answer["until"]).zip(to);
    let since = since.and_then(|(until, to)| known::unwritten(until, to, now));
    let since = since.map(|(from, until)| (until.unix() - from.unix(), from, until));
    let gaps: Vec<(u64, Timestamp, Timestamp)> = gaps.chain(since).collect();
    let (longest, from, until) = gaps.iter().max_by_key(|gap| gap.0)?;
    let sum: u64 = gaps.iter().map(|gap| gap.0).sum();
    let which = match gaps.len() {
        1 => format!("from {from} to {until}"),
        count => format!(
            "{count} times, the longest {} from {from} to {until}",
            long(*longest)
        ),
    };
    Some(format!(
        "Not recorded: {}, {which}. The coordinator did not run then, could not write, or had a \
         wrong clock. Who had the GPUs is not known, so this is in no hour and no share above.",
        long(sum)
    ))
}

/// What became of each month whose file was set aside.
pub(super) fn set_aside(answer: &Value) -> Vec<String> {
    let all = list(&answer["set_aside"]).into_iter().map(|aside| {
        if aside["why"] == "clock" {
            return format!(
                "The record of {} went further than the machine's clock, which was wrong then or \
                 before. What lay ahead of the clock is in no figure here. It was not deleted: a \
                 file with all of it is set aside.",
                text(&aside["month"])
            );
        }
        let again = match aside["goes_on_at"].as_str() {
            Some(at) => format!("The record goes on at {}.", printable(at)),
            None => "The record does not go on in this period.".to_owned(),
        };
        format!(
            "The record of {} could not be used, and its file was set aside. What was in it is not \
             in any figure here. {again}",
            text(&aside["month"])
        )
    });
    all.collect()
}

/// That the record cannot be written now, if so.
pub(super) fn cannot_be_written(answer: &Value) -> Option<String> {
    let why = answer["record_error"].as_str()?;
    Some(format!(
        "THE RECORD CANNOT BE WRITTEN NOW: {}. Holds go on as before.",
        printable(why)
    ))
}

fn write_marketplaces(out: &mut dyn Write, kit: &Kit, answer: &Value) -> io::Result<()> {
    let has_earnings = !list(&answer["earnings"]).is_empty();
    let mut rows = Vec::new();
    for row in list(&answer["marketplaces"]) {
        let median = row["median_s"].as_u64().map_or("-".to_owned(), long);
        let mut cells = vec![
            title(kit, &text(&row["marketplace"])),
            hours(&row["rented_s"]),
            percent(&row["share"]),
            row["rentals"].to_string(),
            median,
        ];
        if has_earnings {
            let said = earnings_of(answer, &row["marketplace"]).unwrap_or(&Value::Null);
            cells.push(money(&said["amount"], &said["unit"], &said["estimated"]));
            let hour = &said["per_rented_hour"];
            cells.push(money(hour, &said["unit"], &said["estimated"]));
        }
        rows.push(cells);
    }
    let total = &answer["total"];
    let taken: u64 = rented(total).values().sum();
    let count = |name: &str| total[name].as_u64().unwrap_or(0);
    let all = taken + count("kept_s") + count("tested_s") + count("idle_s");
    for (name, field) in [
        ("Kept, no renter", "kept_s"),
        ("Tested by hostmux", "tested_s"),
        ("Idle", "idle_s"),
    ] {
        if count(field) == 0 && field != "idle_s" {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let share = (all > 0).then(|| count(field) as f64 / all as f64);
        let mut cells = vec![
            name.to_owned(),
            hours_of(count(field)),
            percent(&json!(share)),
        ];
        cells.resize(if has_earnings { 7 } else { 5 }, String::new());
        rows.push(cells);
    }
    let head = [
        "Marketplace",
        "GPU hours",
        "Share",
        "Rentals",
        "Median",
        "Earned",
        "Per rented hour",
    ];
    let head = if has_earnings { &head[..] } else { &head[..5] };
    table(out, head, &rows, 1)
}

/// The seconds that renters had, by marketplace.
fn rented(seconds: &Value) -> BTreeMap<String, u64> {
    let all = seconds["rented_s"].as_object().into_iter().flatten();
    all.map(|(name, it)| (name.clone(), it.as_u64().unwrap_or(0)))
        .collect()
}

/// The first and the last day that was asked for.
fn period(answer: &Value) -> Option<(Day, Day)> {
    let day = |name: &str| Day::try_from(text(&answer[name])).ok();
    day("from").zip(day("to"))
}

/// Whether not one of the days that were asked for has begun.
fn is_to_come(answer: &Value, now: Timestamp) -> bool {
    period(answer).is_some_and(|(from, _)| from > Day::of(now))
}

/// Each day that was asked for and has begun, with what the record has of it, which can be nothing.
fn days(answer: &Value, now: Timestamp) -> Vec<(Day, Value, Recorded)> {
    let Some((from, to)) = period(answer) else {
        return Vec::new();
    };
    let ends = (time(&answer["since"]), time(&answer["until"]));
    let known = list(&answer["days"]).into_iter();
    let known: BTreeMap<String, Value> = known.map(|it| (text(&it["day"]), it)).collect();
    let days = from.number()..=to.min(Day::of(now)).number();
    let days = days.map(Day::from_number).map(|day| {
        let row = known.get(&day.to_string()).cloned().unwrap_or_default();
        let recorded = row["recorded_s"].as_u64().unwrap_or(0);
        (day, row, Recorded::of_day(day, recorded, ends, now))
    });
    days.collect()
}

fn write_days(out: &mut dyn Write, kit: &Kit, answer: &Value, now: Timestamp) -> io::Result<()> {
    let names = list(&answer["marketplaces"]);
    let names: Vec<Value> = names.iter().map(|row| row["marketplace"].clone()).collect();
    let earnings = list(&answer["earnings"]);
    let titles: Vec<String> = names.iter().map(|name| title(kit, &text(name))).collect();
    let earned: Vec<String> = earnings
        .iter()
        .map(|it| format!("{} earned", title(kit, &text(&it["marketplace"]))))
        .collect();
    let mut head = vec!["Day"];
    head.extend(titles.iter().map(String::as_str));
    head.extend(["Kept", "Idle", "Not recorded"]);
    head.extend(earned.iter().map(String::as_str));
    let rows = days(answer, now).into_iter().map(|(date, day, record)| {
        let had = rented(&day);
        // Of a day of which nothing was recorded, no hours are known.
        let hours_of = |seconds: u64| match record.known() {
            Known::Nothing(_) => "-".to_owned(),
            Known::AllBut { .. } => hours_of(seconds),
        };
        let hours_there = names.iter().map(|name| {
            let seconds = name.as_str().and_then(|name| had.get(name));
            hours_of(seconds.copied().unwrap_or(0))
        });
        let kept = day["kept_s"].as_u64().unwrap_or(0) + day["tested_s"].as_u64().unwrap_or(0);
        let date = date.to_string();
        let mut cells = vec![date.clone()];
        cells.extend(hours_there);
        cells.push(hours_of(kept));
        cells.push(hours_of(day["idle_s"].as_u64().unwrap_or(0)));
        cells.push(record.missing());
        cells.extend(earnings.iter().map(|it| {
            let said = &it["days"][&date];
            let estimated = match said["source"].as_str() {
                Some("estimated") => &said["amount"],
                _ => &Value::Null,
            };
            money(&said["amount"], &it["unit"], estimated)
        }));
        cells
    });
    table(out, &head, &rows.collect::<Vec<_>>(), 1)
}

fn write_rentals(out: &mut dyn Write, kit: &Kit, answer: &Value) -> io::Result<()> {
    let left_out = answer["rentals_left_out"].as_u64().unwrap_or(0);
    if left_out > 0 {
        let says = format!(
            "{left_out} earlier ones are not listed. They are in every sum. A shorter period lists \
             them."
        );
        show::wrapped(out, "", &says)?;
    }
    let mut rows = Vec::new();
    for rental in list(&answer["rentals"]) {
        let (since, ended) = (time(&rental["since"]), time(&rental["ended"]));
        let lasted = since.zip(ended);
        let lasted = lasted.map(|(since, ended)| long(ended.unix().saturating_sub(since.unix())));
        let gpus: Vec<String> = list(&rental["gpus"]).iter().map(text).collect();
        rows.push(vec![
            text(&rental["since"]),
            ended.map_or("still there".to_owned(), |ended| ended.to_string()),
            who(kit, &rental),
            text(&rental["class"]).replace('_', "-"),
            gpus.join(" "),
            lasted.unwrap_or_default(),
        ]);
    }
    let head = ["From", "To", "Marketplace", "Kind", "GPUs", "Lasted"];
    table(out, &head, &rows, 5)
}

fn write_earnings(
    out: &mut dyn Write,
    kit: &Kit,
    answer: &Value,
    now: Timestamp,
) -> io::Result<()> {
    for row in list(&answer["marketplaces"]) {
        let name = text(&row["marketplace"]);
        if earnings_of(answer, &row["marketplace"]).is_some() {
            continue;
        }
        let title = title(kit, &name);
        let says = match kit.recipe(&name).and_then(|it| it.earnings()) {
            Some(_) => format!(
                "What {title} earned is not read. `hostmux usage earnings on {name}` turns that on."
            ),
            None => format!("This build of hostmux reads no earnings on {title}."),
        };
        writeln!(out)?;
        show::wrapped(out, "", &says)?;
    }
    let all = list(&answer["earnings"]);
    // Of a day that has not come nobody can have a figure.
    let days = period(answer).map_or(0, |(from, to)| {
        let last = to.min(Day::of(now)).number();
        (last + 1).saturating_sub(from.number())
    });
    for said in &all {
        writeln!(out)?;
        show::wrapped(out, "", &in_words(kit, days, said))?;
        for payout in list(&said["payouts"]) {
            let paid = money(&payout["amount"], &said["unit"], &Value::Null);
            let state = text(&payout["state"]);
            writeln!(out, "  Payout {}: {paid}, {state}", text(&payout["day"]))?;
        }
    }
    if all.len() > 1 {
        let sums = list(&answer["earned"]);
        let sums = sums.iter().map(|sum| {
            let estimated = amount_of(&sum["estimated"]).filter(|it| *it != Amount::default());
            let part = estimated.map(|it| format!(", of which {} is estimated", it.shown()));
            let all = money(&sum["amount"], &sum["unit"], &Value::Null);
            format!("{all}{}", part.unwrap_or_default())
        });
        let sums: Vec<String> = sums.collect();
        if !sums.is_empty() {
            writeln!(out)?;
            show::wrapped(out, "", &format!("Earned together: {}.", sums.join("; ")))?;
        }
    }
    Ok(())
}

/// What a marketplace says of the earnings of so many days, and what it does not.
pub(super) fn in_words(kit: &Kit, days: u64, said: &Value) -> String {
    let title = title(kit, &text(&said["marketplace"]));
    let mut words = Vec::new();
    let why = &said["trouble"]["why"];
    let is_known = said["read_at"].is_string();
    match (why["kind"].as_str(), is_known) {
        (Some("not_permitted"), _) => {
            words.push(format!(
                "{title}'s earnings are not turned on for the key: it lacks the permission {}. Make \
                 a new key with it, as `hostmux usage earnings on {}` says",
                text(&why["permission"]),
                text(&said["marketplace"])
            ));
        }
        (Some(_), _) => words.push(format!(
            "{title}'s earnings could not be read at {}: {}. They are asked for again by themselves",
            text(&said["trouble"]["at"]),
            text(&why["message"])
        )),
        (None, false) => words.push(format!("{title}'s earnings have not been read yet")),
        (None, true) => {}
    }
    if !is_known {
        return words.join(". ") + ".";
    }
    let unit = &said["unit"];
    let read_at = text(&said["read_at"]);
    if !said["amount"].is_string() {
        words.push(format!(
            "{title} gave no figure for these days when it was last read, at {read_at}"
        ));
    } else {
        let mut parts: BTreeMap<&str, Amount> = BTreeMap::new();
        for day in said["days"].as_object().into_iter().flatten() {
            for part in ["gpu", "storage", "bandwidth"] {
                if let Some(amount) = amount_of(&day.1[part]) {
                    *parts.entry(part).or_default() += amount;
                }
            }
        }
        let split: Vec<String> = [
            ("gpu", "GPUs"),
            ("storage", "storage"),
            ("bandwidth", "traffic"),
        ]
        .iter()
        .filter_map(|(part, says)| Some(format!("{says} {}", parts.get(part)?.shown())))
        .collect();
        let split = match split.is_empty() {
            true => String::new(),
            false => format!(", {}", split.join(", ")),
        };
        let known = said["days"].as_object().map_or(0, |it| it.len() as u64);
        let sum = amount_of(&said["amount"]).map(|it| Sum::plain(it, &text(unit)));
        let sum = Said::money(sum.as_ref(), days.saturating_sub(known), Sum::text);
        let lacks = sum.lacks().map(|lacks| format!(". {lacks}"));
        words.push(format!(
            "{title} says {} as of {read_at}{split}{}",
            sum.amount(),
            lacks.unwrap_or_default()
        ));
        if let Some(part) = amount_of(&said["estimated"]).filter(|it| *it != Amount::default()) {
            words.push(format!(
                "{} of it, marked ~, is hostmux's estimate, because {title} gives no figure",
                money(&json!(part), unit, &Value::Null)
            ));
        }
        words.push(match said["net_of"].as_str() {
            Some(what) => format!("That is after {}", printable(what)),
            None => format!("{title} does not say whether its fees are taken off"),
        });
        if said["per_rented_hour"].is_string() {
            let days = &said["hour_is_of_days"];
            words.push(format!(
                "The rented hour is of the {days} days that were recorded whole and have a figure"
            ));
        }
    }
    if said["balance"].is_string() {
        words.push(format!(
            "It owes the whole account {} now",
            money(&said["balance"], unit, &Value::Null)
        ));
    }
    if said["payouts"].is_null() {
        words.push(format!("Payouts are only on {title}'s own page"));
    }
    words.join(". ") + "."
}

/// Text as a cell. One that a spreadsheet would run as a formula cannot begin one.
fn cell(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(text) => printable(text),
        other => other.to_string(),
    };
    let text = match text.starts_with(['=', '+', '@', '\t']) {
        true => format!("'{text}"),
        false => text,
    };
    match text.contains([',', '"', '\n']) {
        true => format!("\"{}\"", text.replace('"', "\"\"")),
        false => text,
    }
}

/// What is no marketplace's, with its name in a table for another program.
const NOBODYS: [(&str, &str); 3] = [
    ("(kept)", "kept_s"),
    ("(tested)", "tested_s"),
    ("(idle)", "idle_s"),
];

/// One table for another program. Lengths are in seconds, so nothing is rounded.
pub(super) fn csv(
    out: &mut dyn Write,
    answer: &Value,
    rows: Rows,
    now: Timestamp,
) -> io::Result<()> {
    let mut line = |cells: &[Value]| {
        let cells: Vec<String> = cells.iter().map(cell).collect();
        writeln!(out, "{}", cells.join(","))
    };
    let names = |all: &[&str]| all.iter().map(|name| json!(name)).collect::<Vec<_>>();
    match rows {
        Rows::Marketplaces => {
            line(&names(&[
                "what",
                "gpu_s",
                "share",
                "rentals",
                "median_s",
                "earned",
                "estimated",
                "unit",
                "per_rented_hour",
                "not_recorded_s",
            ]))?;
            let all = days(answer, now).into_iter().map(|it| it.2);
            let record = all.reduce(Recorded::and).unwrap_or_default();
            // Of days to come there is nothing to say at all.
            let missing = match is_to_come(answer, now) {
                true => Value::Null,
                false => json!(record.missing_s),
            };
            // Without a record no hours are known.
            let seconds = |seconds: Value| match record.known() {
                Known::Nothing(_) => Value::Null,
                Known::AllBut { .. } => seconds,
            };
            for row in list(&answer["marketplaces"]) {
                let said = earnings_of(answer, &row["marketplace"]).unwrap_or(&Value::Null);
                line(&[
                    row["marketplace"].clone(),
                    seconds(row["rented_s"].clone()),
                    row["share"].clone(),
                    seconds(row["rentals"].clone()),
                    row["median_s"].clone(),
                    said["amount"].clone(),
                    // Without an amount no part of it is an estimate.
                    match said["amount"].is_null() {
                        true => Value::Null,
                        false => said["estimated"].clone(),
                    },
                    said["unit"].clone(),
                    said["per_rented_hour"].clone(),
                    missing.clone(),
                ])?;
            }
            let total = &answer["total"];
            let count = |field: &str| total[field].as_u64().unwrap_or(0);
            let taken: u64 = rented(total).values().sum();
            let all = taken + NOBODYS.iter().map(|(_, field)| count(field)).sum::<u64>();
            for (what, field) in NOBODYS {
                #[allow(clippy::cast_precision_loss)]
                let share = (all > 0).then(|| count(field) as f64 / all as f64);
                let mut cells = vec![json!(what), seconds(json!(count(field))), json!(share)];
                cells.resize(9, Value::Null);
                cells.push(missing.clone());
                line(&cells)?;
            }
        }
        Rows::Days => {
            line(&names(&[
                "day",
                "what",
                "gpu_s",
                "earned",
                "source",
                "unit",
                "not_recorded_s",
            ]))?;
            for (date, day, record) in days(answer, now) {
                let date = date.to_string();
                let had = rented(&day);
                let missing = json!(record.missing_s);
                // Of a day of which nothing was recorded, no hours are known.
                let seconds = |seconds: u64| match record.known() {
                    Known::Nothing(_) => Value::Null,
                    Known::AllBut { .. } => json!(seconds),
                };
                for row in list(&answer["marketplaces"]) {
                    let name = text(&row["marketplace"]);
                    let said = earnings_of(answer, &row["marketplace"]).unwrap_or(&Value::Null);
                    let earned = &said["days"][&date];
                    line(&[
                        json!(date),
                        json!(name),
                        seconds(had.get(&name).copied().unwrap_or(0)),
                        earned["amount"].clone(),
                        earned["source"].clone(),
                        said["unit"].clone(),
                        missing.clone(),
                    ])?;
                }
                for (what, field) in NOBODYS {
                    let nothing = Value::Null;
                    line(&[
                        json!(date),
                        json!(what),
                        seconds(day[field].as_u64().unwrap_or(0)),
                        nothing.clone(),
                        nothing.clone(),
                        nothing,
                        missing.clone(),
                    ])?;
                }
            }
        }
        Rows::Rentals => {
            line(&names(&[
                "since",
                "ended",
                "marketplace",
                "kind",
                "class",
                "gpus",
                "id",
            ]))?;
            // Whoever is there now is not known to be there on a day to come.
            let rentals = match is_to_come(answer, now) {
                true => Vec::new(),
                false => list(&answer["rentals"]),
            };
            for rental in rentals {
                let gpus: Vec<String> = list(&rental["gpus"]).iter().map(text).collect();
                line(&[
                    rental["since"].clone(),
                    rental["ended"].clone(),
                    rental["marketplace"].clone(),
                    rental["kind"].clone(),
                    rental["class"].clone(),
                    json!(gpus.join(" ")),
                    rental["id"].clone(),
                ])?;
            }
        }
    }
    Ok(())
}
