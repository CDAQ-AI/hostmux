use std::path::Path;

use serde_json::json;

use super::{Meter, Server};
use crate::clock::Timestamp;
use crate::usage::earnings::{Earnings, Source};
use crate::usage::{DIRECTORY, Day};

/// 2026-01-01T00:00:00Z.
const START: u64 = 1_767_225_600;
const DAY: u64 = 86_400;
const HOUR: u64 = 3600;

fn server(status: u64, tenants: &[(&str, f64)]) -> Server {
    let tenants: Vec<_> = tenants
        .iter()
        .map(|(currency, price)| json!({"currency": currency, "price": price, "gpu_count": 1}))
        .collect();
    let server = json!({"id": 5100, "rental_status": status, "tenants": tenants});
    serde_json::from_value(server).expect("a server")
}

fn see(meter: &Meter, server: &Server, seconds: u64) {
    meter.see(server, Timestamp::from_unix(START + seconds));
}

/// The unit, and the amount of each day.
fn said(meter: &Meter) -> (String, Vec<String>) {
    let first = Day::of(Timestamp::from_unix(START));
    let last = Day::of(Timestamp::from_unix(START + 9 * DAY));
    let said = meter.read(first, last).expect("a statement");
    assert!(said.days.values().all(|it| it.source == Source::Estimated));
    assert!(said.net_of.is_some_and(|it| it.contains("5% on demand")));
    let days = said.days.values().map(|it| it.amount.to_string());
    (said.unit, days.collect())
}

/// The price for the time, less the fee, in each way that Clore.ai publishes it.
#[test]
fn what_is_paid_is_the_price_for_the_time_less_the_fee() {
    for (status, currency, unit, amount) in [
        (2, "CLORE-Blockchain", "CLORE", "9.50"),
        (1, "CLORE-Blockchain", "CLORE", "9.875"),
        (2, "USD-Blockchain", "USD", "8.00"),
        (1, "bitcoin", "BTC", "8.375"),
    ] {
        let meter = Meter::new(5100, None);
        let there = server(status, &[(currency, 120.0), (currency, 120.0)]);
        see(&meter, &there, 0);
        see(&meter, &there, HOUR);
        let amounts = vec![amount.to_owned()];
        assert_eq!(said(&meter), (unit.to_owned(), amounts));
    }
}

/// Time that nobody looked at counts only if the same renters were there before and after, and
/// not for long. A day gets its own part.
#[test]
fn a_break_counts_only_if_it_is_clear() {
    let there = server(2, &[("CLORE-Blockchain", 2400.0)]);
    let gone = server(0, &[]);
    let meter = Meter::new(5100, None);
    see(&meter, &there, DAY - HOUR / 2);
    see(&meter, &there, DAY + HOUR / 2);
    assert_eq!(said(&meter).1, ["47.50", "47.50"]);
    see(&meter, &gone, DAY + HOUR);
    see(&meter, &there, DAY + 2 * HOUR);
    see(&meter, &there, DAY + 4 * HOUR);
    assert_eq!(said(&meter).1, ["47.50", "47.50"]);

    // Someone is there, and it does not show what they pay.
    let meter = Meter::new(5100, None);
    for seconds in [0, 60] {
        see(&meter, &server(2, &[]), seconds);
    }
    assert!(said(&meter).1.is_empty(), "no figure, which is not zero");
    see(&meter, &gone, 120);
    see(&meter, &gone, 180);
    assert_eq!(said(&meter).1, ["0.00"]);
}

/// No unit is turned into another, and no day is told with a part of it missing.
#[test]
fn a_day_with_two_currencies_has_no_figure() {
    let meter = Meter::new(5100, None);
    let clore = server(2, &[("CLORE-Blockchain", 2400.0)]);
    let dollars = server(2, &[("USD-Blockchain", 24.0)]);
    for (there, seconds) in [
        (&clore, 0),
        (&clore, HOUR),
        (&dollars, HOUR + 60),
        (&dollars, 2 * HOUR),
        (&dollars, DAY + HOUR),
        (&dollars, DAY + 2 * HOUR),
    ] {
        see(&meter, there, seconds);
    }
    assert_eq!(said(&meter), ("USD".to_owned(), vec!["0.80".to_owned()]));
    // The host is told of the days that are left out, also of those before the ones asked for.
    let last = Day::of(Timestamp::from_unix(START + DAY));
    let words = meter.read(last, last).expect("a statement").net_of;
    let words = words.expect("words");
    assert!(words.contains("On 1 of the days"), "{words}");
    assert!(words.contains("renters paid in CLORE"), "{words}");
}

/// It goes on after a restart, is about one server alone, and is forgotten when the host clears
/// the record.
#[test]
fn it_is_kept_and_forgotten() {
    let directory = crate::temp::TempDir::new();
    let state = directory.path().join("state");
    let there = server(2, &[("CLORE-Blockchain", 2400.0)]);
    let meter = Meter::new(5100, Some(state.clone()));
    see(&meter, &there, 0);
    see(&meter, &there, HOUR);
    drop(meter);
    let meter = Meter::new(5100, Some(state.clone()));
    see(&meter, &there, 2 * HOUR);
    assert_eq!(said(&meter).1, ["190.00"]);
    assert!(said(&Meter::new(5200, Some(state.clone()))).1.is_empty());

    meter.forget();
    crate::usage::clear(&state.join(DIRECTORY)).expect("cleared");
    assert!(said(&meter).1.is_empty());
    let left = |path: &Path| std::fs::read_dir(path).expect("a directory").count();
    assert_eq!(left(&state.join(DIRECTORY)), 0);
}
