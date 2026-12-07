//! `test/models/trend_test.rb`

use kernel::money::Money;
use kernel::period::{Direction, Trend};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn trend(current: Decimal, previous: Option<Decimal>) -> Trend<Decimal> {
    Trend::new(current, previous, None)
}

#[test]
fn handles_money_trend() {
    let trend = Trend::new(
        Money::new(dec!(100), "USD"),
        Some(Money::new(dec!(50), "USD")),
        None,
    );
    assert_eq!(trend.direction(), Direction::Up);
    assert_eq!(trend.value(), Money::new(dec!(50), "USD"));
    assert_eq!(trend.percent(), 100.0);
}

#[test]
fn up() {
    let trend = trend(dec!(100), Some(dec!(50)));
    assert_eq!(trend.direction(), Direction::Up);
    assert_eq!(trend.color(), "var(--color-success)");
}

#[test]
fn down() {
    let trend = trend(dec!(50), Some(dec!(100)));
    assert_eq!(trend.direction(), Direction::Down);
    assert_eq!(trend.color(), "var(--color-destructive)");
}

#[test]
fn flat() {
    let trend1 = trend(dec!(100), Some(dec!(100)));
    let trend2 = trend(dec!(100), None);
    assert_eq!(trend1.direction(), Direction::Flat);
    assert_eq!(trend2.direction(), Direction::Up);
    assert_eq!(trend1.color(), "var(--color-gray)");
}

#[test]
fn infinitely_up() {
    let trend = trend(dec!(100), Some(dec!(0)));
    assert_eq!(trend.direction(), Direction::Up);
    assert_eq!(trend.percent(), f64::INFINITY);
}

#[test]
fn infinitely_down() {
    let trend = trend(dec!(0), Some(dec!(100)));
    assert_eq!(trend.direction(), Direction::Down);
}

#[test]
fn percent_sign_tracks_direction_when_the_base_is_negative() {
    // Net worth improving from -100 to -50 is a +50% change, not -50%.
    let improving = trend(dec!(-50), Some(dec!(-100)));
    assert_eq!(improving.direction(), Direction::Up);
    assert_eq!(improving.percent(), 50.0);

    // Net worth worsening from -100 to -150 is a -50% change.
    let worsening = trend(dec!(-150), Some(dec!(-100)));
    assert_eq!(worsening.direction(), Direction::Down);
    assert_eq!(worsening.percent(), -50.0);
}

#[test]
fn percent_carries_the_sign_of_current_when_the_base_is_zero() {
    assert_eq!(
        trend(dec!(-100), Some(dec!(0))).percent(),
        f64::NEG_INFINITY
    );
    assert_eq!(trend(dec!(100), Some(dec!(0))).percent(), f64::INFINITY);
}

#[test]
fn favorable_direction_down_swaps_the_colors_and_icons_follow_direction() {
    let down_is_good = |current, previous| Trend::new(current, Some(previous), Some("down"));
    assert_eq!(
        down_is_good(dec!(100), dec!(50)).color(),
        "var(--color-destructive)"
    );
    assert_eq!(
        down_is_good(dec!(50), dec!(100)).color(),
        "var(--color-success)"
    );
    assert_eq!(down_is_good(dec!(50), dec!(100)).icon(), "arrow-down");
    assert_eq!(trend(dec!(100), Some(dec!(50))).icon(), "arrow-up");
    assert_eq!(trend(dec!(100), Some(dec!(100))).icon(), "minus");
    // Anything but up or down means up.
    assert_eq!(
        Trend::new(dec!(100), Some(dec!(50)), Some("sideways")).color(),
        "var(--color-success)"
    );
}

#[test]
fn percent_is_rounded_to_one_decimal_and_formatted() {
    let t = trend(dec!(101), Some(dec!(300)));
    assert_eq!(t.percent(), -66.3);
    assert_eq!(t.percent_formatted(), "-66.3%");
    assert_eq!(
        trend(dec!(150), Some(dec!(100))).percent_formatted(),
        "50.0%"
    );
    assert_eq!(trend(dec!(0), Some(dec!(0))).percent(), 0.0);
    assert_eq!(trend(dec!(5), Some(dec!(0))).percent_formatted(), "＋∞");
    assert_eq!(trend(dec!(-5), Some(dec!(0))).percent_formatted(), "-∞");
}
