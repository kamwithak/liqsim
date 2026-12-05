//! When the underlying market is shut. The crate has no time-zone data, so New York's daylight saving is
//! worked out from the US rule.

use chrono::{DateTime, NaiveDate, TimeDelta, Timelike, Weekday};
use chrono::{Datelike, NaiveDateTime};
use clap::ValueEnum;
use liqsim_core::Millis;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Session {
    /// US stocks: open 09:30-16:00 New York time, Monday to Friday, with US daylight saving.
    UsEquity,
    /// Never shuts, like crypto.
    AlwaysOpen,
}

impl Session {
    /// Whether the underlying trades at `t`. The open minute is in the session and the closing one is not.
    pub fn is_open(self, t: Millis) -> bool {
        match self {
            Session::AlwaysOpen => true,
            Session::UsEquity => {
                let Some(local) = new_york(t) else {
                    return false;
                };
                let minute = local.hour() * 60 + local.minute();
                local.weekday().num_days_from_monday() < 5
                    && (9 * 60 + 30..16 * 60).contains(&minute)
            }
        }
    }
}

/// New York's wall-clock time at `t`.
fn new_york(t: Millis) -> Option<NaiveDateTime> {
    let utc = DateTime::from_timestamp_millis(t)?.naive_utc();
    Some(utc + TimeDelta::hours(new_york_offset_hours(t)?))
}

/// New York's offset from UTC at `t`, in hours: -4 under daylight saving, which runs from 02:00 local on
/// the second Sunday of March to 02:00 local on the first Sunday of November, and -5 otherwise.
fn new_york_offset_hours(t: Millis) -> Option<i64> {
    let year = DateTime::from_timestamp_millis(t)?.year();
    // 02:00 standard time is 07:00 UTC; 02:00 daylight time is 06:00 UTC.
    let begins = sunday(year, 3, 2)?.and_hms_opt(7, 0, 0)?.and_utc();
    let ends = sunday(year, 11, 1)?.and_hms_opt(6, 0, 0)?.and_utc();
    let daylight = (begins.timestamp_millis()..ends.timestamp_millis()).contains(&t);
    Some(if daylight { -4 } else { -5 })
}

/// The `n`th Sunday of `month`.
fn sunday(year: i32, month: u32, n: u8) -> Option<NaiveDate> {
    NaiveDate::from_weekday_of_month_opt(year, month, Weekday::Sun, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use liqsim_cli::input::parse_time;

    fn at(s: &str) -> Millis {
        parse_time(s).unwrap()
    }

    fn open(s: &str) -> bool {
        Session::UsEquity.is_open(at(s))
    }

    #[test]
    fn daylight_saving_starts_at_two_on_the_second_sunday_of_march() {
        // 2026-03-08 and 2027-03-14 are the second Sundays.
        assert_eq!(new_york_offset_hours(at("2026-03-08T06:59:59Z")), Some(-5));
        assert_eq!(new_york_offset_hours(at("2026-03-08T07:00:00Z")), Some(-4));
        assert_eq!(new_york_offset_hours(at("2027-03-14T06:59:59Z")), Some(-5));
        assert_eq!(new_york_offset_hours(at("2027-03-14T07:00:00Z")), Some(-4));
        assert_eq!(new_york_offset_hours(at("2026-03-07T12:00:00Z")), Some(-5));
    }

    #[test]
    fn daylight_saving_ends_at_two_on_the_first_sunday_of_november() {
        // 2026-11-01 and 2027-11-07 are the first Sundays.
        assert_eq!(new_york_offset_hours(at("2026-11-01T05:59:59Z")), Some(-4));
        assert_eq!(new_york_offset_hours(at("2026-11-01T06:00:00Z")), Some(-5));
        assert_eq!(new_york_offset_hours(at("2027-11-07T05:59:59Z")), Some(-4));
        assert_eq!(new_york_offset_hours(at("2027-11-07T06:00:00Z")), Some(-5));
        assert_eq!(new_york_offset_hours(at("2026-12-25T12:00:00Z")), Some(-5));
        assert_eq!(new_york_offset_hours(at("2026-07-04T12:00:00Z")), Some(-4));
    }

    #[test]
    fn the_session_opens_at_half_past_nine_and_shuts_at_four_new_york_time() {
        // Monday 2026-11-02, the day after daylight saving ends: New York is UTC-5.
        assert!(!open("2026-11-02T14:29:00Z"));
        assert!(open("2026-11-02T14:30:00Z"));
        assert!(open("2026-11-02T20:59:00Z"));
        assert!(!open("2026-11-02T21:00:00Z"));
        // Friday 2026-10-30, the last weekday of daylight saving: UTC-4.
        assert!(!open("2026-10-30T13:29:00Z"));
        assert!(open("2026-10-30T13:30:00Z"));
        assert!(open("2026-10-30T19:59:00Z"));
        assert!(!open("2026-10-30T20:00:00Z"));
    }

    #[test]
    fn the_session_moves_an_hour_earlier_in_utc_across_the_march_change() {
        // Friday 2026-03-06 is UTC-5; Monday 2026-03-09 is UTC-4.
        assert!(!open("2026-03-06T14:29:00Z"));
        assert!(open("2026-03-06T14:30:00Z"));
        assert!(open("2026-03-06T20:59:00Z"));
        assert!(!open("2026-03-06T21:00:00Z"));
        assert!(!open("2026-03-09T13:29:00Z"));
        assert!(open("2026-03-09T13:30:00Z"));
        assert!(open("2026-03-09T19:59:00Z"));
        assert!(!open("2026-03-09T20:00:00Z"));
    }

    #[test]
    fn weekends_are_shut_and_crypto_never_is() {
        // The transition Sundays themselves, and a Saturday at what would be midday in the session.
        assert!(!open("2026-03-08T15:00:00Z"));
        assert!(!open("2026-11-01T15:00:00Z"));
        assert!(!open("2026-11-14T17:00:00Z"));
        // Friday 16:00 New York to Monday 09:30.
        assert!(!open("2026-11-13T21:00:00Z"));
        assert!(!open("2026-11-16T14:29:00Z"));
        assert!(open("2026-11-16T14:30:00Z"));
        for s in ["2026-11-14T17:00:00Z", "2026-11-02T03:00:00Z"] {
            assert!(Session::AlwaysOpen.is_open(at(s)));
        }
    }
}
