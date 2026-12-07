//! Cron expressions as `config/schedule.yml` and Sure's schedulers write them.

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::{America::New_York, UTC};
use kernel::jobs::Cron;

fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .and_hms_opt(h, min, 0)
        .unwrap()
}

fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
    Utc.from_utc_datetime(&at(y, m, d, h, min))
}

#[test]
fn every_hour_fires_at_the_top_of_the_hour() {
    let cron = Cron::parse("0 * * * *").unwrap();

    assert!(cron.matches(at(2026, 12, 7, 13, 0)));
    assert!(!cron.matches(at(2026, 12, 7, 13, 1)));
}

#[test]
fn steps_lists_and_ranges() {
    let every_five = Cron::parse("*/5 * * * *").unwrap();
    assert!(every_five.matches(at(2026, 1, 1, 0, 55)));
    assert!(!every_five.matches(at(2026, 1, 1, 0, 56)));

    let list = Cron::parse("15,45 8-10 * * *").unwrap();
    assert!(list.matches(at(2026, 1, 1, 9, 45)));
    assert!(!list.matches(at(2026, 1, 1, 11, 45)));
    assert!(!list.matches(at(2026, 1, 1, 9, 30)));
}

#[test]
fn weekdays_only_is_monday_to_friday() {
    let cron = Cron::parse("0 2 * * 1-5").unwrap();

    assert!(
        cron.matches(at(2026, 12, 7, 2, 0)),
        "2026-12-07 is a Monday"
    );
    assert!(!cron.matches(at(2026, 12, 6, 2, 0)), "a Sunday");
}

#[test]
fn seven_is_sunday() {
    let cron = Cron::parse("0 0 * * 7").unwrap();

    assert!(cron.matches(at(2026, 12, 6, 0, 0)));
}

#[test]
fn a_restricted_day_of_month_and_weekday_are_alternatives() {
    let cron = Cron::parse("0 0 1 * 1").unwrap();

    assert!(cron.matches(at(2026, 12, 1, 0, 0)), "the 1st, a Tuesday");
    assert!(cron.matches(at(2026, 12, 7, 0, 0)), "a Monday, not the 1st");
    assert!(!cron.matches(at(2026, 12, 8, 0, 0)));
}

#[test]
fn bad_expressions_are_refused() {
    for bad in [
        "",
        "* * * *",
        "61 * * * *",
        "*/0 * * * *",
        "5-1 * * * *",
        "a * * * *",
    ] {
        assert!(Cron::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn fires_between_lists_each_fire_after_the_start_up_to_the_end() {
    let cron = Cron::parse("*/15 * * * *").unwrap();

    let fires = cron.fires_between(&UTC, utc(2026, 12, 7, 10, 0), utc(2026, 12, 7, 10, 45));

    assert_eq!(
        fires,
        vec![
            utc(2026, 12, 7, 10, 15),
            utc(2026, 12, 7, 10, 30),
            utc(2026, 12, 7, 10, 45)
        ]
    );
}

#[test]
fn fire_times_are_wall_clock_times_in_the_given_zone() {
    // 2:00 AM New York is 07:00 UTC in winter (EST) and 06:00 UTC in summer (EDT).
    let cron = Cron::parse("0 2 * * *").unwrap();

    let winter = cron.fires_between(&New_York, utc(2026, 1, 15, 0, 0), utc(2026, 1, 15, 23, 59));
    let summer = cron.fires_between(&New_York, utc(2026, 7, 15, 0, 0), utc(2026, 7, 15, 23, 59));

    assert_eq!(winter, vec![utc(2026, 1, 15, 7, 0)]);
    assert_eq!(summer, vec![utc(2026, 7, 15, 6, 0)]);
}
