//! `test/models/family/month_start_day_test.rb`, as pure functions of `month_start_day` and "today".
//! The `Family` model and its default of 1 belong to `kernel::models`.

use chrono::{DateTime, NaiveDate};
use kernel::period::{
    current_custom_month_period, custom_month_end_for, custom_month_start_for, today_in_at,
    uses_custom_month_start, valid_month_start_day,
};

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

#[test]
fn validates_month_start_day_is_between_1_and_28() {
    assert!(!valid_month_start_day(0));
    assert!(!valid_month_start_day(29));
    assert!(valid_month_start_day(15));
    assert!(valid_month_start_day(1));
    assert!(valid_month_start_day(28));
}

#[test]
fn uses_custom_month_start_returns_false_when_month_start_day_is_1() {
    assert!(!uses_custom_month_start(1));
}

#[test]
fn uses_custom_month_start_returns_true_when_month_start_day_is_not_1() {
    assert!(uses_custom_month_start(25));
}

#[test]
fn custom_month_start_for_returns_correct_start_date_when_day_is_after_month_start_day() {
    assert_eq!(
        custom_month_start_for(15, date(2026, 1, 20)),
        date(2026, 1, 15)
    );
}

#[test]
fn custom_month_start_for_returns_correct_start_date_when_day_is_before_month_start_day() {
    assert_eq!(
        custom_month_start_for(15, date(2026, 1, 10)),
        date(2025, 12, 15)
    );
}

#[test]
fn custom_month_start_for_the_start_day_itself_is_that_day() {
    assert_eq!(
        custom_month_start_for(15, date(2026, 1, 15)),
        date(2026, 1, 15)
    );
    // 1.month.ago from March 30 stays inside February.
    assert_eq!(
        custom_month_start_for(28, date(2026, 3, 27)),
        date(2026, 2, 28)
    );
}

#[test]
fn custom_month_end_for_returns_one_day_before_next_custom_month_start() {
    assert_eq!(
        custom_month_end_for(15, date(2026, 1, 20)),
        date(2026, 2, 14)
    );
}

#[test]
fn current_custom_month_period_returns_correct_period() {
    let period = current_custom_month_period(25, date(2026, 1, 27));
    assert_eq!(period.start_date(), date(2026, 1, 25));
    assert_eq!(period.end_date(), date(2026, 2, 24));
}

/// "Today" follows the family's time zone, not the server's.
#[test]
fn today_in_follows_the_time_zone() {
    let at = |text: &str| DateTime::parse_from_rfc3339(text).unwrap().to_utc();

    // 23:30 UTC on Dec 31 is already New Year's Day in Rome (UTC+1) and still Dec 31 in Los Angeles (UTC-8).
    assert_eq!(
        today_in_at("Europe/Rome", at("2026-12-31T23:30:00Z")),
        date(2027, 1, 1)
    );
    assert_eq!(
        today_in_at("America/Los_Angeles", at("2027-01-01T05:00:00Z")),
        date(2026, 12, 31)
    );
    // A blank or unknown zone is UTC, Sure's default.
    assert_eq!(
        today_in_at("", at("2026-12-31T23:30:00Z")),
        date(2026, 12, 31)
    );
    assert_eq!(
        today_in_at("Not/AZone", at("2026-12-31T23:30:00Z")),
        date(2026, 12, 31)
    );
}

/// Rails friendly zone names (still stored by older rows) resolve like `ActiveSupport::TimeZone[...]`;
/// the expected dates come from running that in Ruby at 2026-12-31 23:30 UTC.
#[test]
fn today_in_accepts_rails_friendly_zone_names() {
    let at = DateTime::parse_from_rfc3339("2026-12-31T23:30:00Z")
        .unwrap()
        .to_utc();

    assert_eq!(
        today_in_at("Pacific Time (US & Canada)", at),
        date(2026, 12, 31)
    );
    assert_eq!(
        today_in_at("Eastern Time (US & Canada)", at),
        date(2026, 12, 31)
    );
    assert_eq!(today_in_at("Rome", at), date(2027, 1, 1));
    assert_eq!(today_in_at("Berlin", at), date(2027, 1, 1));
    assert_eq!(today_in_at("Kolkata", at), date(2027, 1, 1));
    assert_eq!(today_in_at("UTC", at), date(2026, 12, 31));
}
