//! `test/models/series_test.rb`

use chrono::NaiveDate;
use kernel::money::Money;
use kernel::period::{Direction, Series, SeriesValue, Trend};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

#[test]
fn formats_chart_dates_using_the_familys_preferred_format() {
    kernel::i18n::ensure_loaded();
    assert_eq!(
        Series::<Decimal>::format_date(date(2026, 6, 1), Some("%d/%m/%Y")),
        "01/06/2026"
    );
    assert_eq!(
        Series::<Decimal>::format_date(date(2026, 6, 1), None),
        "June 01, 2026"
    );
}

fn build_series(previous: Decimal, current: Decimal, currency: &str) -> Series<Money> {
    let m = |amount| Money::new(amount, currency);
    Series::new(
        date(2026, 6, 1),
        date(2026, 6, 2),
        "1 day",
        vec![
            SeriesValue {
                date: date(2026, 6, 1),
                date_formatted: "June 1, 2026".into(),
                value: m(previous),
                trend: Trend::new(m(previous), Some(m(previous)), Some("up")),
            },
            SeriesValue {
                date: date(2026, 6, 2),
                date_formatted: "June 2, 2026".into(),
                value: m(current),
                trend: Trend::new(m(current), Some(m(previous)), Some("up")),
            },
        ],
        "up",
    )
}

#[test]
fn a_change_between_two_values_that_print_identically_reads_as_no_change() {
    let series = build_series(dec!(100.001), dec!(100.004), "USD");
    let trend = series.display_values().pop().unwrap().trend;

    // Both amounts format as $100.00
    assert_eq!(trend.value().amount(), dec!(0));
    assert_eq!(trend.direction(), Direction::Flat);
}

#[test]
fn rounds_the_trend_at_the_currencys_display_precision() {
    let series = build_series(dec!(1000.4), dec!(1000.6), "JPY");
    let trend = series.display_values().pop().unwrap().trend;

    // ¥1,000 -> ¥1,001
    assert_eq!(trend.value().amount(), dec!(1));
    assert_eq!(trend.direction(), Direction::Up);
}

/// A leftover cent fraction prints as $0.00, but the chart is drawn from the amount.
#[test]
fn does_not_serialize_a_sub_unit_residue_the_chart_would_plot_as_a_move() {
    let series = build_series(dec!(0), dec!(0.0001), "USD");
    assert_eq!(
        series.display_values().pop().unwrap().value.amount(),
        dec!(0)
    );
}

/// Insights, goals and the assistant read the values directly.
#[test]
fn leaves_the_series_values_themselves_exact() {
    let series = build_series(dec!(100.001), dec!(100.004), "USD");
    let last = series.values().last().unwrap();
    assert_eq!(last.value.amount(), dec!(100.004));
    assert_eq!(last.trend.value().amount(), dec!(0.003));
}

#[test]
fn the_series_trend_ignores_a_change_that_is_not_visible() {
    let series = build_series(dec!(0), dec!(0.0001), "USD");
    let trend = series.trend().unwrap();

    assert_eq!(trend.direction(), Direction::Flat);
    assert_eq!(trend.value().amount(), dec!(0));
    assert!(trend.percent().is_finite());
}

#[test]
fn from_raw_values_orders_by_date_and_chains_the_trends() {
    kernel::i18n::ensure_loaded();
    let series = Series::from_raw_values(
        vec![
            (date(2026, 6, 3), dec!(30)),
            (date(2026, 6, 1), dec!(10)),
            (date(2026, 6, 2), dec!(20)),
        ],
        "1 day",
        None,
    )
    .unwrap();

    assert_eq!(
        (series.start_date(), series.end_date()),
        (date(2026, 6, 1), date(2026, 6, 3))
    );
    let values = series.values();
    assert_eq!(
        values.iter().map(|v| v.value).collect::<Vec<_>>(),
        [dec!(10), dec!(20), dec!(30)]
    );
    // The first point has no previous value, which counts as zero.
    assert_eq!(values[0].trend.value(), dec!(10));
    assert_eq!(values[1].trend.value(), dec!(10));
    assert_eq!(values[2].date_formatted, "June 03, 2026");
}

#[test]
fn from_raw_values_needs_at_least_two_values() {
    let error =
        Series::from_raw_values(vec![(date(2026, 6, 1), dec!(10))], "1 day", None).unwrap_err();
    assert_eq!(error.to_string(), "Must be an array of at least 2 values");
}
