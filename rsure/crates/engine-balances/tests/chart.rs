#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance/chart_series_builder_test.rb`.

mod support;

use std::collections::BTreeMap;

use chrono::NaiveDate;
use engine_balances::chart::{ChartError, ChartSeriesBuilder};
use kernel::money::Money;
use kernel::period::{Period, Series};
use rust_decimal::Decimal;
use support::*;
use uuid::Uuid;

fn amounts(series: &Series<Money>) -> Vec<Decimal> {
    series.values().iter().map(|v| v.value.amount()).collect()
}

fn custom(start: NaiveDate, end: NaiveDate) -> Period {
    Period::custom(start, end).unwrap()
}

fn builder(accounts: &[Uuid], currency: &str, period: &Period) -> ChartSeriesBuilder {
    ChartSeriesBuilder::new(accounts.to_vec(), currency, period).interval("1 day")
}

#[tokio::test]
async fn balance_series_with_fallbacks_and_gapfills() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, days_ago(3), 1000).await;
    balance_row(&w, account, days_ago(1), 1100).await;
    balance_row(&w, account, today(), 1200).await;
    let period = custom(days_ago(30), today());

    let series = builder(&[account], "USD", &period)
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(series.values().len(), 31);
    assert_eq!(series.values()[0].value.amount(), d(0));
    let last5: Vec<Decimal> = amounts(&series)[26..].to_vec();
    assert_eq!(last5, [d(0), d(1000), d(1000), d(1100), d(1200)]);
}

#[tokio::test]
async fn exchange_rates_apply_locf_when_missing() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, days_ago(2), 1000).await;
    balance_row(&w, account, days_ago(1), 1100).await;
    balance_row(&w, account, today(), 1200).await;
    w.exchange_rate(&rate(days_ago(1), "USD", "EUR", "2")).await;

    let series = builder(&[account], "EUR", &custom(days_ago(2), today()))
        .balance_series(&w.db)
        .await
        .unwrap();

    // The nearest future rate covers the first day; the last rate carries forward.
    assert_eq!(amounts(&series), [d(2000), d(2200), d(2400)]);
}

#[tokio::test]
async fn strict_currency_conversion_refuses_a_missing_rate() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, today(), 100).await;

    let error = builder(&[account], "EUR", &custom(today(), today()))
        .strict_currency_conversion(true)
        .balance_series(&w.db)
        .await
        .unwrap_err();

    match error {
        ChartError::MissingRate {
            from_currency,
            to_currency,
            ..
        } => assert_eq!(
            (from_currency.as_str(), to_currency.as_str()),
            ("USD", "EUR")
        ),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn strict_currency_conversion_keeps_history_when_a_foreign_balance_is_zero_without_a_rate() {
    let w = world().await;
    let foreign = w.bare_account("Depository", "USD").await;
    let native = w.bare_account("CreditCard", "EUR").await;
    balance_row(&w, foreign, today(), 0).await;
    balance_row(&w, native, today(), 50).await;

    let series = builder(&[foreign, native], "EUR", &custom(today(), today()))
        .strict_currency_conversion(true)
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(-50)]);
    assert_eq!(series.values()[0].trend.previous().amount(), d(-50));
}

#[tokio::test]
async fn strict_currency_conversion_uses_historical_rates() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, days_ago(1), 100).await;
    balance_row(&w, account, today(), 100).await;
    w.exchange_rate(&rate(days_ago(1), "USD", "EUR", "2")).await;
    w.exchange_rate(&rate(today(), "USD", "EUR", "3")).await;

    let series = builder(&[account], "EUR", &custom(days_ago(1), today()))
        .strict_currency_conversion(true)
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(200), d(300)]);
}

#[tokio::test]
async fn an_account_in_a_currency_with_no_rate_is_left_out_of_the_series() {
    let w = world().await;
    let usd = w.bare_account("Depository", "USD").await;
    let eur = w.bare_account("Depository", "EUR").await;
    balance_row(&w, usd, today(), 100).await;
    balance_row(&w, eur, today(), 500).await;

    let series = builder(&[usd, eur], "USD", &custom(today(), today()))
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(100)]);
}

#[tokio::test]
async fn combines_asset_and_liability_accounts() {
    let w = world().await;
    let asset = w.bare_account("Depository", "USD").await;
    let liability = w.bare_account("CreditCard", "USD").await;
    balance_row(&w, asset, days_ago(3), 500).await;
    balance_row(&w, asset, days_ago(1), 1000).await;
    balance_row(&w, asset, today(), 1000).await;
    balance_row(&w, liability, days_ago(3), 200).await;
    balance_row(&w, liability, days_ago(2), 200).await;
    balance_row(&w, liability, today(), 100).await;

    let series = builder(&[asset, liability], "USD", &custom(days_ago(4), today()))
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(0), d(300), d(300), d(800), d(900)]);
}

#[tokio::test]
async fn account_active_until_dates_stop_locf_while_preserving_date_rows() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let period = custom(days_ago(2), today());
    balance_row(&w, account, period.start_date(), 1000).await;

    let series = builder(&[account], "USD", &period)
        .account_active_until_dates(BTreeMap::from([(account, days_ago(1))]))
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(1000), d(1000), d(0)]);
}

#[tokio::test]
async fn favorable_direction_down_inverts_the_signage() {
    let w = world().await;
    let account = w.bare_account("CreditCard", "USD").await;
    balance_row(&w, account, days_ago(1), 1000).await;
    balance_row(&w, account, today(), 500).await;
    let period = custom(days_ago(1), today());

    let up = builder(&[account], "USD", &period)
        .favorable_direction("up")
        .balance_series(&w.db)
        .await
        .unwrap();
    let down = builder(&[account], "USD", &period)
        .favorable_direction("down")
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&up), [d(-1000), d(-500)]);
    assert_eq!(amounts(&down), [d(1000), d(500)]);
}

#[tokio::test]
async fn balances_in_another_currency_than_the_account_are_ignored() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, today(), 100).await;
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, cash_balance, currency, start_cash_balance, \
           start_non_cash_balance, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 999, 999, 'EUR', 999, 0, 1, now(), now())",
    )
    .bind(account)
    .bind(today())
    .execute(&*w.db)
    .await
    .unwrap();

    let series = builder(&[account], "USD", &custom(today(), today()))
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(100)]);
}

#[tokio::test]
async fn a_balance_carried_forward_from_an_earlier_day_shows_no_change_on_later_points() {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    balance_row(&w, account, days_ago(2), 1000).await;
    let period = custom(days_ago(2), today());

    let series = builder(&[account], "USD", &period)
        .balance_series(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(1000), d(1000), d(1000)]);
    let values = series.values();
    for value in &values[1..] {
        assert_eq!(value.trend.previous().amount(), d(1000));
    }
}

#[tokio::test]
async fn missing_currencies_lists_each_currency_the_series_leaves_out_once() {
    let w = world().await;
    let usd = w.bare_account("Depository", "USD").await;
    let gbp = w.bare_account("Depository", "GBP").await;
    balance_row(&w, usd, days_ago(1), 100).await;
    balance_row(&w, usd, today(), 100).await;
    balance_row(&w, gbp, days_ago(1), 50).await;
    balance_row(&w, gbp, today(), 50).await;

    let missing = builder(&[usd, gbp], "EUR", &custom(days_ago(1), today()))
        .missing_currencies(&w.db)
        .await
        .unwrap();

    assert_eq!(missing, ["GBP", "USD"]);
}

#[tokio::test]
async fn missing_currencies_is_empty_when_every_rate_is_known() {
    let w = world().await;
    let usd = w.bare_account("Depository", "USD").await;
    balance_row(&w, usd, today(), 100).await;
    w.exchange_rate(&rate(today(), "USD", "EUR", "2")).await;

    let missing = builder(&[usd], "EUR", &custom(today(), today()))
        .missing_currencies(&w.db)
        .await
        .unwrap();

    assert!(missing.is_empty());
}

#[tokio::test]
async fn the_valued_balance_series_is_empty_when_no_account_could_be_converted() {
    let w = world().await;
    let usd = w.bare_account("Depository", "USD").await;
    balance_row(&w, usd, today(), 100).await;
    let period = custom(today(), today());

    let strict = builder(&[usd], "EUR", &period)
        .balance_series_requiring_valued_balance(&w.db)
        .await
        .unwrap();
    let lenient = builder(&[usd], "EUR", &period)
        .balance_series(&w.db)
        .await
        .unwrap();

    assert!(strict.values().is_empty());
    assert_eq!(amounts(&lenient), [d(0)]);
}

#[tokio::test]
async fn the_valued_balance_series_keeps_converted_days() {
    let w = world().await;
    let usd = w.bare_account("Depository", "USD").await;
    balance_row(&w, usd, today(), 100).await;
    w.exchange_rate(&rate(today(), "USD", "EUR", "2")).await;

    let series = builder(&[usd], "EUR", &custom(today(), today()))
        .balance_series_requiring_valued_balance(&w.db)
        .await
        .unwrap();

    assert_eq!(amounts(&series), [d(200)]);
}
