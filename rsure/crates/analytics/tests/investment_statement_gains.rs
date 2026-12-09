//! Port of the unrealized gains, trend and period return tests of
//! `test/models/investment_statement_test.rb`.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

use chrono::NaiveDate;
use investment::*;
use kernel::money::Money;
use kernel::period::Period;
use support::*;

/// The two holdings of Sure's mixed-currency gains tests: AAPL in USD with a 200 cost, and ASML in
/// EUR with a 450 cost, against a EUR to USD rate of 1.1.
async fn mixed_currency_holdings(w: &World) {
    let usd_account = investment_account(w, "2100", "0", "USD").await;
    let eur_account = investment_account(w, "2000", "0", "EUR").await;
    let usd_security = named_security(w, "AAPL", "Apple").await;
    let eur_security = named_security(w, "ASML", "ASML").await;
    holding(
        w,
        HoldingSpec::new(usd_account, usd_security, "10", "210", "2100", "USD")
            .locked_cost_basis("200"),
    )
    .await;
    holding(
        w,
        HoldingSpec::new(eur_account, eur_security, "4", "500", "2000", "EUR")
            .locked_cost_basis("450"),
    )
    .await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
}

#[tokio::test]
async fn unrealized_gains_sums_in_family_currency_with_mixed_currency_holdings() {
    let w = world().await;
    mixed_currency_holdings(&w).await;
    let s = statement(&w).await;

    // AAPL unrealized = 2100 - (10 * 200) = 100 USD
    // ASML unrealized = 2000 - (4 * 450) = 200 EUR -> 220 USD at 1.1
    // Total = 320 USD
    assert_eq!(s.unrealized_gains().await.unwrap(), dec("320"));
    assert_eq!(
        s.unrealized_gains_money()
            .await
            .unwrap()
            .currency()
            .iso_code,
        "USD"
    );
}

#[tokio::test]
async fn unrealized_gains_trend_is_denominated_in_family_currency() {
    let w = world().await;
    mixed_currency_holdings(&w).await;
    let s = statement(&w).await;

    let trend = s
        .unrealized_gains_trend()
        .await
        .unwrap()
        .expect("holdings have a cost basis");
    assert_eq!(trend.current().currency().iso_code, "USD");
    assert_eq!(trend.previous().currency().iso_code, "USD");
    // current = 2100 USD + (2000 EUR * 1.1) = 4300 USD
    assert_eq!(trend.current().amount(), dec("4300"));
    // previous (cost basis) = (10 * 200) USD + (4 * 450 * 1.1) = 2000 + 1980 = 3980 USD
    assert_eq!(trend.previous().amount(), dec("3980"));
}

#[tokio::test]
async fn period_return_trend_returns_none_when_no_balance_data_in_period() {
    let w = world().await;
    investment_account(&w, "5000", "0", "USD").await;
    let s = statement(&w).await;
    let period = Period::custom(
        NaiveDate::from_ymd_opt(2016, 3, 10).unwrap(),
        NaiveDate::from_ymd_opt(2017, 3, 10).unwrap(),
    )
    .unwrap();

    assert!(s.period_return_trend(&period).await.unwrap().is_none());
}

#[tokio::test]
async fn period_return_trend_returns_none_when_start_portfolio_value_is_zero() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let period = Period::custom(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(), today()).unwrap();
    // Balance only inside the period: nothing strictly before period_start, so start_value is 0.
    balance_row(&w, account, period.start_date(), "USD", "0", "200").await;
    let s = statement(&w).await;

    assert!(s.period_return_trend(&period).await.unwrap().is_none());
}

#[tokio::test]
async fn period_return_trend_returns_a_trend_with_the_correct_absolute_and_percent_return() {
    let w = world().await;
    let account = investment_account(&w, "10500", "0", "USD").await;
    let period = Period::custom(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(), today()).unwrap();
    // Pre-period row: 10,000 ends the day before the period starts.
    balance_row(
        &w,
        account,
        period.start_date().pred_opt().unwrap(),
        "USD",
        "10000",
        "0",
    )
    .await;
    // In-period row: 500 of market gains.
    balance_row(&w, account, period.start_date(), "USD", "10000", "500").await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&period)
        .await
        .unwrap()
        .expect("a balance precedes the period");
    assert_eq!(trend.value().amount(), dec("500"));
    // 500 / 10000 = 5%.
    assert_eq!(trend.percent().round(), 5.0);
}

// Sure's test stubs Rails.cache.fetch to assert it is never called. RSure keeps no totals cache, so
// the observable part is kept: with no investment accounts every total is zero.
#[tokio::test]
async fn totals_are_zero_when_there_are_no_investment_accounts() {
    let w = world().await;
    let s = statement(&w).await;

    let totals = s
        .totals(&Period::current_month_for(1, today()))
        .await
        .unwrap();

    assert_eq!(totals.contributions, Money::new(dec("0"), "USD"));
    assert_eq!(totals.withdrawals, Money::new(dec("0"), "USD"));
    assert_eq!(totals.dividends, Money::new(dec("0"), "USD"));
    assert_eq!(totals.interest, Money::new(dec("0"), "USD"));
    assert_eq!(totals.trades_count, 0);
}
