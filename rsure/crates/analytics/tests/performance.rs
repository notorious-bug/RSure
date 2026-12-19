//! Port of the core of Sure's `test/models/portfolio/performance_test.rb`.
//!
//! The family is USD and "today" is 2026-03-10 (`support::today`).

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;
#[path = "support/portfolio_flow.rs"]
mod portfolio_flow;
#[path = "support/returns.rs"]
mod returns;

use std::collections::BTreeMap;

use analytics::portfolio::performance::Performance;
use chrono::{Duration, NaiveDate};
use kernel::period::Period;
use returns::Day;
use rust_decimal::Decimal;
use support::*;
use uuid::Uuid;

fn day_one() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 2).unwrap()
}

fn day_two() -> NaiveDate {
    day_one() + Duration::days(1)
}

fn approx(actual: Option<Decimal>, expected: f64) {
    let actual: f64 = actual.expect("a figure was withheld").try_into().unwrap();
    assert!(
        (actual - expected).abs() < 0.0001,
        "{actual} is not within 1e-4 of {expected}"
    );
}

async fn compute(w: &World, accounts: &[Uuid], end: NaiveDate) -> Performance {
    Performance::compute(
        w,
        w.family_id,
        "USD",
        accounts,
        Period::custom(day_one(), end).unwrap(),
        BTreeMap::new(),
        today(),
    )
    .await
    .unwrap()
}

/// `build_textbook_case`: 1000 grows 10%, takes a 1000 deposit, then grows 10% on 2100.
async fn textbook() -> (World, Uuid) {
    let w = world().await;
    let account = w.portfolio_account("USD", 0, 0).await;
    w.lay_balance(
        account,
        day_one(),
        Day::new("1000", "1100")
            .market_flow("100")
            .start_non_cash("1000"),
    )
    .await;
    w.lay_balance(
        account,
        day_two(),
        Day::new("1100", "2310")
            .cash_flow("1000")
            .market_flow("210"),
    )
    .await;
    w.deposit(account, day_two(), "1000").await;
    (w, account)
}

#[tokio::test]
async fn the_textbook_case_chains_to_twenty_one_percent() {
    let (w, account) = textbook().await;
    let performance = compute(&w, &[account], day_two()).await;

    approx(performance.time_weighted_return(), 0.21);
    assert!(performance.any());
    assert!(!performance.rate_missing());
}

#[tokio::test]
async fn annualized_return_is_withheld_under_a_year() {
    let (w, account) = textbook().await;
    let performance = compute(&w, &[account], day_two()).await;

    assert!(performance.annualized_time_weighted_return().is_none());
    assert!(performance.annualized_money_weighted_return().is_none());
}

#[tokio::test]
async fn the_index_series_is_rebased_to_the_first_day() {
    let (w, account) = textbook().await;
    let performance = compute(&w, &[account], day_two()).await;

    let index = performance.index_series();
    assert_eq!(index.len(), 2);
    approx(Some(index[0].1), 110.0);
    approx(Some(index[1].1), 121.0);
}

#[tokio::test]
async fn volatility_of_equal_daily_returns_is_zero() {
    let (w, account) = textbook().await;
    let performance = compute(&w, &[account], day_two()).await;

    approx(performance.volatility(), 0.0);
}

#[tokio::test]
async fn max_drawdown_is_the_deepest_fall_from_a_peak() {
    let w = world().await;
    let account = w.portfolio_account("USD", 0, 0).await;
    w.lay_balance(
        account,
        day_one(),
        Day::new("1000", "1000").start_non_cash("1000"),
    )
    .await;
    w.lay_balance(
        account,
        day_two(),
        Day::new("1000", "750").market_flow("-250"),
    )
    .await;

    let performance = compute(&w, &[account], day_two()).await;
    approx(performance.max_drawdown(), 0.25);
    approx(performance.time_weighted_return(), -0.25);
}

#[tokio::test]
async fn a_total_loss_is_minus_one() {
    let w = world().await;
    let account = w.portfolio_account("USD", 0, 0).await;
    w.lay_balance(
        account,
        day_one(),
        Day::new("1000", "1000").start_non_cash("1000"),
    )
    .await;
    w.lay_balance(
        account,
        day_two(),
        Day::new("1000", "0").market_flow("-1000"),
    )
    .await;

    let performance = compute(&w, &[account], day_two()).await;
    approx(performance.time_weighted_return(), -1.0);
}

#[tokio::test]
async fn an_empty_scope_reports_nothing() {
    let w = world().await;
    let performance = compute(&w, &[], day_two()).await;

    assert!(!performance.any());
    assert!(performance.time_weighted_return().is_none());
    assert!(performance.money_weighted_return().is_none());
    assert!(performance.index_series().is_empty());
}

#[tokio::test]
async fn another_familys_account_is_left_out() {
    let (w, account) = textbook().await;
    let foreign: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE family_id <> $1 LIMIT 1")
        .bind(w.family_id)
        .fetch_one(&*w)
        .await
        .unwrap();

    let performance = compute(&w, &[account, foreign], day_two()).await;
    assert_eq!(performance.account_ids(), &[account]);
}

#[tokio::test]
async fn the_drivers_reconcile_the_change_in_value() {
    let (w, account) = textbook().await;
    let performance = compute(&w, &[account], day_two()).await;
    let drivers = performance.drivers();

    assert_eq!(drivers.value_open, "1000".parse::<Decimal>().unwrap());
    assert_eq!(drivers.value_close, "2310".parse::<Decimal>().unwrap());
    assert_eq!(drivers.external_net, "1000".parse::<Decimal>().unwrap());
    assert_eq!(drivers.change, drivers.value_close - drivers.value_open);
}
