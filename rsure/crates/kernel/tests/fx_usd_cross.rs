//! Port of the derivation in `test/models/exchange_rate/usd_cross_test.rb`. Fetching the legs, the
//! miss cache, provider-failure gating and the debug log are the importer's and are not ported.

use chrono::{Duration, NaiveDate};
use kernel::fx::{Rate, usd_cross};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn day1() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 19).unwrap()
}

fn rate(date: NaiveDate, from: &str, to: &str, value: Decimal) -> Rate {
    Rate {
        date,
        from: from.to_string(),
        to: to.to_string(),
        rate: value,
    }
}

#[test]
fn multiplies_only_usd_legs_observed_on_the_same_date_in_date_order() {
    let day2 = day1() + Duration::days(1);
    let day3 = day2 + Duration::days(1);
    let to_usd = [
        rate(day3, "KZT", "USD", dec!(0.003)),
        rate(day2, "KZT", "USD", dec!(0.0022)),
        rate(day1(), "KZT", "USD", dec!(0.002)),
    ];
    let from_usd = [
        rate(day3, "USD", "RUB", dec!(90)),
        rate(day1(), "USD", "RUB", dec!(80)),
    ];

    let rates = usd_cross::rates("KZT", "RUB", &to_usd, &from_usd);

    assert_eq!(
        rates.iter().map(|r| r.date).collect::<Vec<_>>(),
        vec![day1(), day3]
    );
    assert_eq!(
        rates.iter().map(|r| r.rate).collect::<Vec<_>>(),
        vec![dec!(0.16), dec!(0.27)]
    );
    assert_eq!(
        (rates[0].from.as_str(), rates[0].to.as_str()),
        ("KZT", "RUB")
    );
}

#[test]
fn skips_a_product_that_rounds_to_a_zero_rate() {
    let to_usd = [rate(day1(), "AAA", "USD", dec!(0.0000001))];
    let from_usd = [rate(day1(), "USD", "BBB", dec!(0.000001))];

    assert!(usd_cross::rates("AAA", "BBB", &to_usd, &from_usd).is_empty());
}

#[test]
fn rounds_the_product_to_12_decimals() {
    let to_usd = [rate(day1(), "AAA", "USD", dec!(0.0000003))];
    let from_usd = [rate(day1(), "USD", "BBB", dec!(1.7))];

    let rates = usd_cross::rates("AAA", "BBB", &to_usd, &from_usd);

    // 0.0000003 * 1.7 = 5.1e-7, kept as is; and a half rounds away from zero: 5e-13 -> 1e-12.
    assert_eq!(rates[0].rate, dec!(0.00000051));
    let half = usd_cross::rates(
        "AAA",
        "BBB",
        &[rate(day1(), "AAA", "USD", dec!(0.000001))],
        &[rate(day1(), "USD", "BBB", dec!(0.0000005))],
    );
    assert_eq!(half[0].rate, dec!(0.000000000001));
}

#[test]
fn skips_days_before_the_first_usd_rate() {
    let day2 = day1() + Duration::days(1);
    let to_usd = [
        rate(day1(), "KZT", "USD", dec!(0.002)),
        rate(day2, "KZT", "USD", dec!(0.0022)),
    ];
    let from_usd = [rate(day2, "USD", "RUB", dec!(80))];

    let rates = usd_cross::rates("KZT", "RUB", &to_usd, &from_usd);

    assert_eq!(rates.iter().map(|r| r.date).collect::<Vec<_>>(), vec![day2]);
}

#[test]
fn is_empty_when_a_side_is_usd() {
    let leg = [rate(day1(), "USD", "RUB", dec!(80))];

    assert!(usd_cross::rates("USD", "RUB", &leg, &leg).is_empty());
    assert!(usd_cross::rates("RUB", "USD", &leg, &leg).is_empty());
}

#[test]
fn is_empty_when_a_leg_has_no_rates_or_no_shared_dates() {
    let day2 = day1() + Duration::days(1);
    let to_usd = [rate(day1(), "KZT", "USD", dec!(0.002))];
    let from_usd = [rate(day2, "USD", "RUB", dec!(80))];

    assert!(usd_cross::rates("KZT", "RUB", &to_usd, &[]).is_empty());
    assert!(usd_cross::rates("KZT", "RUB", &[], &from_usd).is_empty());
    assert!(usd_cross::rates("KZT", "RUB", &to_usd, &from_usd).is_empty());
}
