//! `test/models/period_test.rb`. "Today" is injected; Sure's tests use `Date.current`.

use chrono::NaiveDate;
use kernel::i18n;
use kernel::period::{Period, PeriodKeyError};

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// A Wednesday.
fn today() -> NaiveDate {
    date(2026, 12, 9)
}

fn range(key: &str, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let period = Period::from_key(key, today).unwrap();
    (period.start_date(), period.end_date())
}

#[test]
fn raises_validation_error_when_start_date_is_not_before_end_date() {
    let error = Period::custom(today(), today() - chrono::Days::new(1)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Start date must be before end date")
    );
}

#[test]
fn can_create_custom_period() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2026, 11, 24), today()).unwrap();
    assert_eq!(period.label(), "Custom Period");
}

#[test]
fn from_key_returns_period_for_valid_key() {
    let period = Period::from_key("last_30_days", today()).unwrap();
    assert_eq!(period.start_date(), date(2026, 11, 9));
    assert_eq!(period.end_date(), today());
}

#[test]
fn from_key_with_invalid_key_and_no_fallback_raises_error() {
    let error = Period::from_key("invalid_key", today()).unwrap_err();
    assert_eq!(error, PeriodKeyError("invalid_key".into()));
    assert_eq!(error.to_string(), "Invalid period key: invalid_key");
}

#[test]
fn every_preset_covers_its_date_range() {
    // Counted by hand on the calendar, with today on Wednesday 2026-12-09.
    let expected = [
        ("last_day", date(2026, 12, 8), today()),
        ("current_week", date(2026, 12, 7), today()),
        ("last_7_days", date(2026, 12, 2), today()),
        ("current_month", date(2026, 12, 1), today()),
        ("last_month", date(2026, 11, 1), date(2026, 11, 30)),
        ("last_30_days", date(2026, 11, 9), today()),
        ("last_90_days", date(2026, 9, 10), today()),
        ("current_year", date(2026, 1, 1), today()),
        ("last_365_days", date(2025, 12, 9), today()),
        ("last_5_years", date(2021, 12, 9), today()),
        ("last_10_years", date(2016, 12, 9), today()),
        ("all_time", date(2021, 12, 9), today()),
    ];
    for (key, start, end) in expected {
        assert_eq!(range(key, today()), (start, end), "{key}");
    }
}

#[test]
fn month_arithmetic_clamps_like_rails() {
    // 5.years.ago from a leap day lands on the 28th; 1.month.ago stays inside the shorter month.
    assert_eq!(
        range("last_5_years", date(2028, 2, 29)).0,
        date(2023, 2, 28)
    );
    assert_eq!(
        range("last_month", date(2026, 3, 31)),
        (date(2026, 2, 1), date(2026, 2, 28))
    );
    assert_eq!(
        range("last_month", date(2026, 1, 15)),
        (date(2025, 12, 1), date(2025, 12, 31))
    );
}

#[test]
fn label_returns_correct_label_for_known_period() {
    i18n::ensure_loaded();
    let period = Period::from_key("last_30_days", today()).unwrap();
    assert_eq!(period.label(), "Last 30 Days");
    assert_eq!(period.label_short(), "30D");
    assert_eq!(period.comparison_label(), "vs. last 30 days");
}

#[test]
fn label_returns_custom_period_for_unknown_period() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2026, 11, 24), today()).unwrap();
    assert_eq!(period.label(), "Custom Period");
    assert_eq!(period.label_short(), "Custom");
}

#[test]
fn label_range_omits_the_year_for_a_range_inside_the_current_year() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2026, 6, 1), date(2026, 6, 15)).unwrap();
    assert_eq!(period.label_range(today()), "Jun 01 – Jun 15");
}

#[test]
fn label_range_includes_the_year_when_the_range_leaves_the_current_year() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2020, 12, 20), date(2021, 1, 5)).unwrap();
    assert_eq!(period.label_range(today()), "Dec 20, 2020 – Jan 05, 2021");
}

#[test]
fn comparison_label_spells_out_a_custom_range() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2020, 12, 20), date(2021, 1, 5)).unwrap();
    assert_eq!(period.comparison_label(), "Dec 20, 2020 to Jan 05, 2021");
}

/// Both read the month name out of the locale rather than out of a strftime format string.
#[tokio::test]
async fn label_range_and_comparison_label_localize_month_names_and_date_order() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2020, 12, 20), date(2021, 1, 5)).unwrap();
    i18n::scope("fr", async {
        assert_eq!(period.label_range(today()), "20 déc. 2020 – 5 jan. 2021");
        assert_eq!(period.comparison_label(), "20 déc. 2020 au 5 jan. 2021");
    })
    .await;
}

#[tokio::test]
async fn label_range_localizes_the_year_less_range_too() {
    i18n::ensure_loaded();
    let period = Period::custom(date(2026, 6, 1), date(2026, 6, 15)).unwrap();
    i18n::scope("fr", async {
        assert_eq!(period.label_range(today()), "1 juin – 15 juin");
    })
    .await;
}

#[test]
fn all_time_period_can_be_created() {
    i18n::ensure_loaded();
    let period = Period::from_key("all_time", today()).unwrap();
    assert_eq!(period.key(), Some("all_time"));
    assert_eq!(period.label(), "All Time");
    assert_eq!(period.label_short(), "All");
}

#[test]
fn all_time_period_uses_the_earliest_activity_date_starting_one_month_before() {
    let two_years_ago = date(2024, 12, 9);
    let period = Period::all_time(today(), Some(two_years_ago), None);
    assert_eq!(period.start_date(), date(2024, 11, 9));
    assert_eq!(period.end_date(), today());
}

#[test]
fn all_time_period_uses_fallback_when_no_family_or_entries_exist() {
    let period = Period::all_time(today(), None, None);
    assert_eq!(period.start_date(), date(2021, 12, 9));
    assert_eq!(period.end_date(), today());
}

/// A family whose first transaction is today still anchors to real activity, not to the 5-year fallback.
#[test]
fn all_time_period_anchors_one_month_back_when_first_activity_is_today() {
    let period = Period::all_time(today(), Some(today()), None);
    assert_eq!(period.start_date(), date(2026, 11, 9));
}

#[test]
fn all_time_period_starts_one_month_before_the_first_transaction_not_an_old_valuation() {
    let period = Period::all_time(today(), Some(date(2025, 3, 10)), Some(date(2000, 1, 15)));
    assert_eq!(period.start_date(), date(2025, 2, 10));
}

#[test]
fn all_time_period_falls_back_to_oldest_entry_date_for_valuation_only_families() {
    let period = Period::all_time(today(), None, Some(date(2000, 1, 15)));
    assert_eq!(period.start_date(), date(2000, 1, 15));
}

/// An oldest entry dated today is not a meaningful range either.
#[test]
fn all_time_period_with_an_oldest_entry_today_degrades_to_five_years() {
    let period = Period::all_time(today(), None, Some(today()));
    assert_eq!(period.start_date(), date(2021, 12, 9));
}

#[test]
fn key_options_list_every_preset_without_evaluating_its_date_range() {
    let options = Period::key_options();
    let keys: Vec<&str> = options.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, Period::PRESET_KEYS);
    assert_eq!(
        options.iter().find(|(key, _)| key == "all_time").unwrap().1,
        "All"
    );
    assert_eq!(options[0], ("last_day".to_string(), "1D".to_string()));
}

#[test]
fn current_month_for_preserves_the_current_month_key_for_custom_month_families() {
    let period = Period::current_month_for(5, date(2026, 6, 20));
    assert_eq!(period.key(), Some("current_month"));
    assert_eq!(period.start_date(), date(2026, 6, 5));
    assert_eq!(period.end_date(), date(2026, 7, 4));
}

#[test]
fn current_month_for_a_default_month_is_the_calendar_month() {
    let period = Period::current_month_for(1, date(2026, 6, 20));
    assert_eq!(period.key(), Some("current_month"));
    assert_eq!(
        (period.start_date(), period.end_date()),
        (date(2026, 6, 1), date(2026, 6, 20))
    );
}

#[test]
fn last_month_for_preserves_the_last_month_key_for_custom_month_families() {
    let period = Period::last_month_for(15, date(2026, 1, 20));
    assert_eq!(period.key(), Some("last_month"));
    assert_eq!(period.start_date(), date(2025, 12, 15));
    assert_eq!(period.end_date(), date(2026, 1, 14));
}

#[test]
fn days_within_and_interval() {
    let year = Period::custom(date(2026, 1, 1), date(2026, 12, 31)).unwrap();
    let month = Period::custom(date(2026, 3, 1), date(2026, 3, 31)).unwrap();
    assert_eq!(month.days(), 31);
    assert!(month.within(&year));
    assert!(!year.within(&month));
    assert_eq!(month.interval(), "1 day");
    assert_eq!(
        Period::custom(date(2024, 1, 1), date(2026, 1, 2))
            .unwrap()
            .interval(),
        "1 week"
    );
    assert_eq!(
        Period::custom(date(2015, 1, 1), date(2026, 1, 2))
            .unwrap()
            .interval(),
        "1 month"
    );
    // Exactly one calendar year is still daily.
    assert_eq!(
        Period::custom(date(2025, 3, 1), date(2026, 3, 1))
            .unwrap()
            .interval(),
        "1 day"
    );
}
