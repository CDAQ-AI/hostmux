use std::time::Duration;

use super::{Clock, ManualClock, SystemClock, Timestamp};

#[test]
fn moments_are_written_and_read_in_utc() {
    for (seconds, text) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (951_868_799, "2000-02-29T23:59:59Z"),
        (951_868_800, "2000-03-01T00:00:00Z"),
        (1_767_225_599, "2025-12-31T23:59:59Z"),
        (1_767_225_600, "2026-01-01T00:00:00Z"),
        (4_107_542_400, "2100-03-01T00:00:00Z"),
        (253_402_300_799, "9999-12-31T23:59:59Z"),
    ] {
        let moment = Timestamp::from_unix(seconds);
        assert_eq!(moment.to_string(), text);
        assert_eq!(Timestamp::try_from(text.to_owned()), Ok(moment));
    }
    assert_eq!(
        Timestamp::from_unix(u64::MAX),
        Timestamp::from_unix(253_402_300_799)
    );
}

#[test]
fn every_day_of_four_centuries_reads_back() {
    for day in 0..146_097 {
        let moment = Timestamp::from_unix(day * 86_400 + 3723);
        assert_eq!(Timestamp::try_from(moment.to_string()), Ok(moment));
    }
}

#[test]
fn a_moment_written_any_other_way_is_refused() {
    for text in [
        "",
        "2026-01-01",
        "2026-01-01T00:00:00",
        "2026-01-01 00:00:00Z",
        "2026-01-01T00:00:00+00:00",
        "2026-01-01T24:00:00Z",
        "2026-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-00-01T00:00:00Z",
        "1969-12-31T23:59:59Z",
        "2026-01-01T00:00:00Zjunk",
        "é026-01-01T00:00:00Z",
    ] {
        assert!(Timestamp::try_from(text.to_owned()).is_err(), "{text:?}");
    }
}

#[test]
fn the_machines_clock_is_after_this_was_written() {
    let clock = SystemClock::default();
    assert!(clock.now() > Timestamp::from_unix(1_767_225_600 - 30 * 86_400));
}

#[test]
fn a_manual_clock_moves_only_when_told() {
    let clock = ManualClock::default();
    let start = clock.now();
    assert_eq!(clock.now(), start);
    clock.sleep(Duration::from_secs(61));
    assert_eq!(clock.now().to_string(), "2026-01-01T00:01:01Z");
}
