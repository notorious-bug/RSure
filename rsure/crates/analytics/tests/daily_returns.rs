//! Port of Sure's `test/models/portfolio/daily_returns_test.rb`. The fixtures are built with
//! `returns::lay_balance` and friends, which refuse a day whose components do not add up.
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

use analytics::portfolio::daily_returns::{DailyReturns, DailyReturnsError, Row, Series};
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
    NaiveDate::from_ymd_opt(2026, 3, 3).unwrap()
}

fn day_three() -> NaiveDate {
    day_two() + Duration::days(1)
}

struct Fixture {
    w: World,
    account: Uuid,
}

async fn fixture() -> Fixture {
    let w = world().await;
    let account = w.portfolio_account("USD", 0, 0).await;
    Fixture { w, account }
}

fn builder(accounts: &[Uuid], end: NaiveDate) -> DailyReturns {
    DailyReturns::new(
        accounts.iter().copied(),
        "USD",
        Period::custom(day_one(), end).unwrap(),
        BTreeMap::new(),
        today(),
    )
}

/// `daily_returns(account_ids:, end_date:)`: the series for the accounts over day one to `end`.
async fn series_of(w: &World, accounts: &[Uuid], end: NaiveDate) -> Series {
    builder(accounts, end).series(w).await.unwrap()
}

async fn series(f: &Fixture) -> Series {
    series_of(&f.w, &[f.account], day_two()).await
}

fn approx(actual: Decimal, expected: f64) {
    let actual: f64 = actual.try_into().unwrap();
    assert!(
        (actual - expected).abs() < 0.000001,
        "{actual} is not within 1e-6 of {expected}"
    );
}

fn last(series: &Series) -> &Row {
    series.rows.last().unwrap()
}

#[tokio::test]
async fn start_of_day_flow_convention_places_the_flow_in_the_denominator() {
    let f = fixture().await;
    f.w.lay_balance(
        f.account,
        day_one(),
        Day::new("1000", "1100")
            .market_flow("100")
            .start_non_cash("1000"),
    )
    .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1100", "2310")
            .cash_flow("1000")
            .market_flow("210"),
    )
    .await;
    f.w.deposit(f.account, day_two(), "1000").await;

    let series = series(&f).await;
    let second = last(&series);

    assert_eq!(series.rows.len(), 2);
    assert_eq!(second.value_open, dec("1100"));
    assert_eq!(second.external_flow, dec("1000"));
    assert_eq!(
        second.denominator(),
        dec("2100"),
        "the flow must be inside the denominator"
    );

    let returns = series.returns();
    approx(returns[0].1, 0.10);
    approx(returns[1].1, 0.10);
}

#[tokio::test]
async fn a_contribution_trade_that_settles_in_cash_is_not_an_external_flow() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(f.account, day_two(), Day::new("1000", "1000"))
        .await;
    let security = f.w.security().await;
    f.w.labelled_trade(
        f.account,
        day_two(),
        security,
        "5",
        "100",
        "500",
        "Contribution",
    )
    .await;

    let series = series(&f).await;
    let second = last(&series);

    assert_eq!(second.external_flow, dec("0"));
    assert_eq!(second.unexplained(), dec("0"));
    approx(series.returns()[1].1, 0.0);
}

#[tokio::test]
async fn a_transfer_labelled_trade_that_settles_in_cash_is_not_an_external_flow() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(f.account, day_two(), Day::new("1000", "1000"))
        .await;
    let security = f.w.security().await;
    f.w.labelled_trade(
        f.account,
        day_two(),
        security,
        "5",
        "100",
        "500",
        "Transfer",
    )
    .await;

    let series = series(&f).await;

    assert_eq!(last(&series).external_flow, dec("0"));
    assert_eq!(last(&series).unexplained(), dec("0"));
    approx(series.returns()[1].1, 0.0);
}

#[tokio::test]
async fn transfer_legs_posted_on_different_days_are_no_return_on_either_day() {
    let f = fixture().await;
    let other = f.w.portfolio_account("USD", 0, 0).await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "600").cash_flow("-400"),
    )
    .await;
    f.w.lay_balance(other, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(other, day_two(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(f.account, day_three(), Day::new("600", "600"))
        .await;
    f.w.lay_balance(
        other,
        day_three(),
        Day::new("1000", "1400").cash_flow("400"),
    )
    .await;

    let transfer = f.w.linked_transfer(f.account, other, "400", None).await;
    f.w.set_entry_date(transfer.outflow_entry, day_two()).await;
    f.w.set_entry_date(transfer.inflow_entry, day_three()).await;

    let series = series_of(&f.w, &[f.account, other], day_three()).await;
    let rows: std::collections::HashMap<_, _> = series.rows.iter().map(|r| (r.date, r)).collect();

    assert_eq!(rows[&day_two()].external_flow, dec("-400"));
    assert_eq!(rows[&day_three()].external_flow, dec("400"));
    for (date, r) in series.returns() {
        assert!(r.abs() < dec("0.000001"), "{date} is no return");
    }
}

#[tokio::test]
async fn exchange_rate_movement_alone_produces_a_return() {
    let f = fixture().await;
    let eur = f.w.portfolio_account("EUR", 0, 0).await;
    f.w.lay_balance(eur, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.set_rate("EUR", "USD", day_one(), "1.0").await;
    f.w.set_rate("EUR", "USD", day_two(), "1.1").await;

    let series = series_of(&f.w, &[eur], day_two()).await;

    approx(series.returns().last().unwrap().1, 0.10);
}

#[tokio::test]
async fn a_non_positive_denominator_suppresses_the_day_rather_than_inverting_it() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "0").cash_flow("-1000"),
    )
    .await;
    f.w.deposit(f.account, day_two(), "-1000").await;

    let series = series(&f).await;
    let second = last(&series);

    assert_eq!(second.external_flow, dec("-1000"));
    assert_eq!(second.denominator(), dec("0"));
    assert!(second.suppressed, "a zero denominator must be suppressed");
    assert_eq!(
        series
            .suppressed_rows()
            .iter()
            .map(|r| r.date)
            .collect::<Vec<_>>(),
        vec![day_two()]
    );
    assert_eq!(series.returns().last().unwrap().1, dec("0"));
}

#[tokio::test]
async fn an_over_withdrawal_suppresses_the_day_rather_than_reversing_its_sign() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "100")
            .cash_flow("-1500")
            .market_flow("600"),
    )
    .await;
    f.w.deposit(f.account, day_two(), "-1500").await;

    let series = series(&f).await;

    assert_eq!(last(&series).denominator(), dec("-500"));
    assert!(last(&series).suppressed);
    assert_eq!(series.returns().last().unwrap().1, dec("0"));
}

#[tokio::test]
async fn a_currency_pair_with_no_rate_is_flagged_rather_than_converted_at_parity() {
    let f = fixture().await;
    let eur = f.w.portfolio_account("EUR", 0, 0).await;
    f.w.lay_balance(eur, day_one(), Day::new("1000", "1000"))
        .await;

    let series = series_of(&f.w, &[eur], day_two()).await;

    assert!(
        series.rate_missing(),
        "a pair with no rate anywhere must be flagged"
    );
    assert_ne!(series.rows[0].value_close, dec("1000"));
}

#[tokio::test]
async fn a_buy_is_internal_and_does_not_enter_the_external_flow() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(f.account, day_two(), Day::new("1000", "1000"))
        .await;
    let security = f.w.security().await;
    f.w.buy_for(f.account, day_two(), security, "2", "100")
        .await;

    assert_eq!(last(&series(&f).await).external_flow, dec("0"));
}

#[tokio::test]
async fn a_dividend_is_income_rather_than_an_external_flow() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1050").cash_flow("50"),
    )
    .await;
    let security = f.w.security().await;
    f.w.income_trade_for(f.account, day_two(), "50", "Dividend", security)
        .await;

    let series = series(&f).await;

    assert_eq!(last(&series).income, dec("50"));
    assert_eq!(last(&series).external_flow, dec("0"));
}

#[tokio::test]
async fn a_transaction_shaped_dividend_is_income_too() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1050").cash_flow("50"),
    )
    .await;
    f.w.income_transaction_for(
        f.account,
        day_two(),
        "50",
        "Dividend",
        serde_json::json!({}),
    )
    .await;

    let series = series(&f).await;

    assert_eq!(last(&series).income, dec("50"));
    assert_eq!(last(&series).external_flow, dec("0"));
}

#[tokio::test]
async fn an_excluded_entry_still_counts_as_a_flow_because_it_moved_the_balance() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1500").cash_flow("500"),
    )
    .await;
    let entry = f.w.deposit(f.account, day_two(), "500").await;
    f.w.set_entry_excluded_to(entry, true).await;

    let series = series(&f).await;

    assert_eq!(last(&series).external_flow, dec("500"));
    approx(series.returns()[1].1, 0.0);
}

#[tokio::test]
async fn a_split_deposit_counts_once_through_its_children() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1500").cash_flow("500"),
    )
    .await;
    let parent = f.w.deposit(f.account, day_two(), "500").await;
    f.w.set_entry_excluded_to(parent, true).await;
    f.w.split_child(parent, None, "-300").await;
    f.w.split_child(parent, None, "-200").await;

    assert_eq!(last(&series(&f).await).external_flow, dec("500"));
}

#[tokio::test]
async fn a_split_dividend_stays_income_through_its_children() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").cash_flow("100"),
    )
    .await;
    let parent =
        f.w.income_transaction_for(
            f.account,
            day_two(),
            "100",
            "Dividend",
            serde_json::json!({}),
        )
        .await;
    f.w.set_entry_excluded_to(parent, true).await;
    f.w.split_child(parent, None, "-60").await;
    f.w.split_child(parent, None, "-40").await;

    let series = series(&f).await;

    assert_eq!(last(&series).income, dec("100"));
    assert_eq!(last(&series).external_flow, dec("0"));
    approx(series.returns()[1].1, 0.10);
}

#[tokio::test]
async fn liabilities_are_refused() {
    let f = fixture().await;
    let loan = f.w.account("Loan", "Loan", "USD", 1000).await;
    let result = builder(&[loan], day_two()).series(&f.w).await;
    assert!(matches!(result, Err(DailyReturnsError::Liability)));
}
