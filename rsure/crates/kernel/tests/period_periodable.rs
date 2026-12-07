//! The parsing parts of `test/controllers/concerns/periodable_test.rb`: which `Period` a request asks for.

use chrono::NaiveDate;
use kernel::i18n;
use kernel::period::{Period, PeriodContext, PeriodParams};

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn context() -> PeriodContext {
    PeriodContext {
        today: date(2026, 12, 9),
        ..Default::default()
    }
}

fn params<'a>(
    start: Option<&'a str>,
    end: Option<&'a str>,
    period: Option<&'a str>,
    default: Option<&'a str>,
) -> PeriodParams<'a> {
    PeriodParams {
        start_date: start,
        end_date: end,
        period,
        default_period: default,
    }
}

#[test]
fn start_date_and_end_date_params_build_a_custom_period() {
    let selection = Period::from_params(
        &params(Some("2026-11-24"), Some("2026-12-04"), None, None),
        &context(),
    );
    assert_eq!(selection.period.key(), None);
    assert_eq!(
        (selection.period.start_date(), selection.period.end_date()),
        (date(2026, 11, 24), date(2026, 12, 4))
    );
    i18n::ensure_loaded();
    assert_eq!(
        selection.period.label_range(date(2026, 12, 9)),
        "Nov 24 – Dec 04"
    );
}

#[test]
fn invalid_start_date_or_end_date_falls_back_to_last_30_days() {
    let selection = Period::from_params(
        &params(Some("not-a-date"), Some("2026-12-04"), None, None),
        &context(),
    );
    assert_eq!(selection.period.key(), Some("last_30_days"));
}

#[test]
fn start_date_after_end_date_falls_back_to_last_30_days() {
    let selection = Period::from_params(
        &params(Some("2026-12-04"), Some("2026-11-24"), None, None),
        &context(),
    );
    assert_eq!(selection.period.key(), Some("last_30_days"));
}

#[test]
fn start_date_without_end_date_is_ignored_and_the_users_default_period_wins() {
    let selection = Period::from_params(
        &params(Some("2026-11-24"), None, None, Some("last_7_days")),
        &context(),
    );
    assert_eq!(selection.period.key(), Some("last_7_days"));
    assert_eq!(selection.period.label_short(), "7D");
}

#[test]
fn start_date_and_end_date_do_not_persist_as_the_users_default_period() {
    let selection = Period::from_params(
        &params(
            Some("2026-11-24"),
            Some("2026-12-04"),
            None,
            Some("last_7_days"),
        ),
        &context(),
    );
    assert_eq!(selection.persist_default, None);
}

#[test]
fn start_date_and_end_date_take_precedence_over_a_period_param() {
    let selection = Period::from_params(
        &params(
            Some("2026-11-24"),
            Some("2026-12-04"),
            Some("last_7_days"),
            None,
        ),
        &context(),
    );
    assert_eq!(selection.period.key(), None);
    assert_eq!(selection.period.start_date(), date(2026, 11, 24));
}

#[test]
fn a_valid_period_param_is_used_and_becomes_the_default() {
    let selection = Period::from_params(
        &params(None, None, Some("last_90_days"), Some("last_7_days")),
        &context(),
    );
    assert_eq!(selection.period.key(), Some("last_90_days"));
    assert_eq!(selection.persist_default.as_deref(), Some("last_90_days"));
}

#[test]
fn without_params_the_users_default_period_is_used_and_not_saved_again() {
    let selection =
        Period::from_params(&params(None, None, None, Some("current_year")), &context());
    assert_eq!(selection.period.key(), Some("current_year"));
    assert_eq!(selection.persist_default, None);
}

#[test]
fn an_invalid_period_key_falls_back_to_last_30_days() {
    let selection = Period::from_params(&params(None, None, Some("bogus"), None), &context());
    assert_eq!(selection.period.key(), Some("last_30_days"));
    assert_eq!(selection.persist_default, None);
    assert_eq!(
        Period::from_params(&params(None, None, None, None), &context())
            .period
            .key(),
        Some("last_30_days")
    );
}

#[test]
fn current_and_last_month_follow_the_familys_month_start_day() {
    let context = PeriodContext {
        today: date(2026, 1, 20),
        month_start_day: 15,
        ..Default::default()
    };
    let current =
        Period::from_params(&params(None, None, Some("current_month"), None), &context).period;
    assert_eq!(
        (current.start_date(), current.end_date()),
        (date(2026, 1, 15), date(2026, 2, 14))
    );
    let last = Period::from_params(&params(None, None, None, Some("last_month")), &context).period;
    assert_eq!(
        (last.start_date(), last.end_date()),
        (date(2025, 12, 15), date(2026, 1, 14))
    );
}

#[test]
fn all_time_uses_the_familys_first_activity() {
    let context = PeriodContext {
        today: date(2026, 12, 9),
        earliest_activity_date: Some(date(2025, 3, 10)),
        ..Default::default()
    };
    let period = Period::from_params(&params(None, None, Some("all_time"), None), &context).period;
    assert_eq!(period.start_date(), date(2025, 2, 10));
}
