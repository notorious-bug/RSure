//! Port of the account-scope, period-return and historical-scope tests of
//! `test/models/investment_statement_test.rb` and `investment_statement/historical_scope_test.rb`.
//!
//! The family is USD and "today" is 2026-03-10 (`support::today`).

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

#[path = "support/investment_alloc.rs"]
mod allocation_data;

use analytics::investment_statement::historical_scope::HistoricalScope;
use chrono::{Duration, NaiveDate};
use kernel::period::Period;
use support::*;
use uuid::Uuid;

use investment::*;

fn month() -> Period {
    Period::custom(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(), today()).unwrap()
}

fn before_period() -> NaiveDate {
    month().start_date() - Duration::days(1)
}

#[tokio::test]
async fn account_ids_narrows_the_accounts_the_performance_scope_and_the_value() {
    let w = world().await;
    let kept = investment_account(&w, "1000", "100", "USD").await;
    investment_account(&w, "5000", "500", "USD").await;

    let scoped = statement(&w).await.with_account_ids([kept]);

    let accounts = scoped.investment_accounts().await.unwrap();
    assert_eq!(accounts.iter().map(|a| a.id).collect::<Vec<_>>(), [kept]);
    let performance = scoped.performance(month()).await.unwrap();
    assert_eq!(performance.account_ids(), &[kept]);
    assert_eq!(scoped.portfolio_value().await.unwrap(), dec("1000"));
    assert_eq!(
        statement(&w).await.portfolio_value().await.unwrap(),
        dec("6000")
    );
}

/// An account with a USD start value and a USD period row, the shape every case below builds on.
async fn usd_account(w: &World) -> Uuid {
    let usd = investment_account(w, "10500", "0", "USD").await;
    balance_row(w, usd, before_period(), "USD", "10000", "0").await;
    balance_row(w, usd, today(), "USD", "10000", "500").await;
    usd
}

#[tokio::test]
async fn an_account_whose_in_period_rows_have_no_rate_is_left_out_of_both_legs() {
    let w = world().await;
    usd_account(&w).await;
    let switched = investment_account(&w, "5000", "0", "USD").await;
    balance_row(&w, switched, before_period(), "USD", "4000", "0").await;
    balance_row(&w, switched, today(), "EUR", "4000", "300").await;
    let s = statement(&w).await;

    let trend = s.period_return_trend(&month()).await.unwrap().unwrap();

    assert_eq!(
        trend.previous().amount(),
        dec("10000"),
        "the start value stayed while its flows were dropped"
    );
    assert_eq!(trend.current().amount(), dec("10500"));
    assert_eq!(
        s.period_return_unconvertible_count(&month()).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn an_account_whose_start_value_has_no_rate_is_left_out_of_both_legs() {
    let w = world().await;
    usd_account(&w).await;
    let switched = investment_account(&w, "5000", "0", "USD").await;
    balance_row(&w, switched, before_period(), "EUR", "4000", "0").await;
    balance_row(&w, switched, today(), "USD", "4000", "300").await;
    let s = statement(&w).await;

    let trend = s.period_return_trend(&month()).await.unwrap().unwrap();

    assert_eq!(trend.previous().amount(), dec("10000"));
    assert_eq!(
        trend.current().amount(),
        dec("10500"),
        "the flows stayed while their start value was dropped"
    );
    assert_eq!(
        s.period_return_unconvertible_count(&month()).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn an_account_whose_currency_has_no_rate_at_all_is_counted_as_left_out() {
    let w = world().await;
    usd_account(&w).await;
    let eur = investment_account(&w, "5000", "0", "EUR").await;
    balance_row(&w, eur, before_period(), "EUR", "10000", "0").await;
    balance_row(&w, eur, today(), "EUR", "10000", "500").await;
    // A rate from EUR to another currency does not convert it into USD.
    w.exchange_rate(month().start_date(), "EUR", "AUD", "9")
        .await;
    let s = statement(&w).await;

    let trend = s.period_return_trend(&month()).await.unwrap().unwrap();

    assert_eq!(trend.previous().amount(), dec("10000"));
    assert_eq!(trend.current().amount(), dec("10500"));
    assert_eq!(
        s.period_return_unconvertible_count(&month()).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn an_account_whose_currency_has_a_rate_is_converted_and_not_counted() {
    let w = world().await;
    let eur = investment_account(&w, "5000", "0", "EUR").await;
    balance_row(&w, eur, before_period(), "EUR", "1000", "0").await;
    balance_row(&w, eur, today(), "EUR", "1000", "100").await;
    w.exchange_rate(month().start_date() - Duration::days(30), "EUR", "USD", "2")
        .await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&month())
        .await
        .unwrap()
        .expect("the account was left out although its currency has a rate");

    assert_eq!(trend.previous().amount(), dec("2000"));
    assert_eq!(trend.current().amount(), dec("2200"));
    assert_eq!(
        s.period_return_unconvertible_count(&month()).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn an_unconvertible_row_before_the_start_value_does_not_leave_the_account_out() {
    let w = world().await;
    let account = investment_account(&w, "10500", "0", "USD").await;
    balance_row(
        &w,
        account,
        month().start_date() - Duration::days(60),
        "EUR",
        "3000",
        "0",
    )
    .await;
    balance_row(&w, account, before_period(), "USD", "10000", "0").await;
    balance_row(&w, account, today(), "USD", "10000", "500").await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&month())
        .await
        .unwrap()
        .expect("the account was left out for a row neither leg reads");

    assert_eq!(trend.previous().amount(), dec("10000"));
    assert_eq!(trend.current().amount(), dec("10500"));
    assert_eq!(
        s.period_return_unconvertible_count(&month()).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn historical_scope_includes_disabled_investment_accounts_and_excludes_other_types_and_excluded_accounts()
 {
    let w = world().await;
    let active = investment_account(&w, "1000", "0", "USD").await;
    let crypto = crypto_account(&w, "1000", "0", "USD").await;
    let disabled = investment_account(&w, "1000", "0", "USD").await;
    set_status(&w, disabled, "disabled", Some(today() - Duration::days(3))).await;
    let excluded = excluded_investment_account(&w, "1000", "USD").await;
    let deleted = investment_account(&w, "1000", "0", "USD").await;
    set_status(&w, deleted, "pending_deletion", None).await;
    let draft = investment_account(&w, "1000", "0", "USD").await;
    set_status(&w, draft, "draft", None).await;

    let scope = HistoricalScope::load(&w, w.family_id, None).await.unwrap();

    let mut ids = scope.account_ids().to_vec();
    ids.sort();
    let mut expected = vec![active, crypto, disabled, draft];
    expected.sort();
    assert_eq!(ids, expected);
    assert!(!ids.contains(&excluded));
    assert!(!ids.contains(&deleted));
    assert_eq!(
        scope.active_until_dates().get(&disabled),
        Some(&(today() - Duration::days(4))),
        "cut off the day before disabling"
    );
    assert_eq!(
        scope.active_until_dates().len(),
        1,
        "a draft account has no cut-off"
    );
}

#[tokio::test]
async fn a_disabled_account_without_disabled_at_is_cut_off_the_day_before_it_was_last_updated() {
    let w = world().await;
    let disabled = investment_account(&w, "1000", "0", "USD").await;
    sqlx::query(
        "UPDATE accounts SET status = 'disabled', disabled_at = NULL, \
         updated_at = $2::date - 5 + time '12:00' WHERE id = $1",
    )
    .bind(disabled)
    .bind(today())
    .execute(&*w)
    .await
    .unwrap();

    let scope = HistoricalScope::load(&w, w.family_id, None).await.unwrap();

    assert_eq!(
        scope.active_until_dates().get(&disabled),
        Some(&(today() - Duration::days(6)))
    );
}

#[tokio::test]
async fn historical_scope_narrowed_by_account_ids_keeps_only_those() {
    let w = world().await;
    let kept = investment_account(&w, "1000", "0", "USD").await;
    investment_account(&w, "1000", "0", "USD").await;

    let scope = HistoricalScope::load(&w, w.family_id, Some(&[kept]))
        .await
        .unwrap();

    assert_eq!(scope.account_ids(), &[kept]);
}

#[tokio::test]
async fn value_series_is_historical_where_portfolio_value_is_live_so_a_closed_account_diverges() {
    let w = world().await;
    let open = investment_account(&w, "1000", "0", "USD").await;
    let closed = investment_account(&w, "500", "0", "USD").await;
    for (account, balance) in [(open, "1000"), (closed, "500")] {
        for offset in 0..=9 {
            balance_row(
                &w,
                account,
                today() - Duration::days(offset),
                "USD",
                balance,
                "0",
            )
            .await;
        }
    }
    set_status(&w, closed, "disabled", Some(today() - Duration::days(3))).await;
    let s = statement(&w).await;

    let period = Period::custom(today() - Duration::days(9), today()).unwrap();
    let series = s.value_series(&period, false).await.unwrap();

    let first = series.values().first().unwrap();
    let last = series.values().last().unwrap();
    assert_eq!(
        first.value.amount(),
        dec("1500"),
        "the closed account counts while it was open"
    );
    assert_eq!(
        last.value.amount(),
        dec("1000"),
        "and stops after its cut-off"
    );
    assert_eq!(s.portfolio_value().await.unwrap(), dec("1000"));
}

#[tokio::test]
async fn value_series_returns_a_zero_series_when_there_are_no_investment_accounts() {
    let w = world().await;
    let s = statement(&w).await;

    let period = Period::custom(today() - Duration::days(4), today()).unwrap();
    let series = s.value_series(&period, false).await.unwrap();

    assert!(
        series
            .values()
            .iter()
            .all(|value| value.value.amount().is_zero())
    );
}

async fn set_status(w: &World, account: Uuid, status: &str, disabled_at: Option<NaiveDate>) {
    sqlx::query("UPDATE accounts SET status = $2, disabled_at = $3::date WHERE id = $1")
        .bind(account)
        .bind(status)
        .bind(disabled_at)
        .execute(&**w)
        .await
        .unwrap();
}

// ---- period_return_trend over an arriving account's first row -----------------------------------

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
}

fn opening_positions_period() -> Period {
    Period::custom(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(), d(28)).unwrap()
}

/// A `balances` row with the named columns set (`balance` is the stored balance, the rest are the
/// flow columns the generated `end_balance` reads).
async fn balance_with(
    w: &World,
    account: Uuid,
    date: NaiveDate,
    balance: &str,
    columns: &[(&str, &str)],
) {
    let names: String = columns
        .iter()
        .map(|(name, _)| format!(", {name}"))
        .collect();
    let binds: String = (0..columns.len())
        .map(|i| format!(", ${}", i + 4))
        .collect();
    let sql = format!(
        "INSERT INTO balances (account_id, date, balance, currency, created_at, updated_at{names}) \
         VALUES ($1, $2, $3, 'USD', now(), now(){binds})"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account)
        .bind(date)
        .bind(dec(balance));
    for (_, value) in columns {
        query = query.bind(dec(value));
    }
    query.execute(&**w).await.unwrap();
}

/// `opening_positions_accounts`: A holds 10,000 before the period and gains 200 in it; B has no row
/// before the period, for the test to give its history.
async fn opening_positions_accounts(w: &World) -> Uuid {
    let held = investment_account(w, "10200", "0", "USD").await;
    balance_with(
        w,
        held,
        NaiveDate::from_ymd_opt(2026, 2, 28).unwrap(),
        "10000",
        &[("start_non_cash_balance", "10000")],
    )
    .await;
    balance_with(
        w,
        held,
        d(28),
        "10200",
        &[
            ("start_non_cash_balance", "10000"),
            ("net_market_flows", "200"),
        ],
    )
    .await;
    investment_account(w, "0", "0", "USD").await
}

#[tokio::test]
async fn period_return_trend_does_not_count_an_arriving_accounts_opening_positions_as_a_return() {
    let w = world().await;
    let arriving = opening_positions_accounts(&w).await;
    balance_with(&w, arriving, d(10), "5000", &[("net_market_flows", "5000")]).await;
    balance_with(
        &w,
        arriving,
        d(28),
        "5100",
        &[
            ("start_non_cash_balance", "5000"),
            ("net_market_flows", "100"),
        ],
    )
    .await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&opening_positions_period())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(trend.previous().amount(), dec("10000"));
    assert_eq!(trend.current().amount(), dec("10300"));
}

#[tokio::test]
async fn period_return_trend_keeps_the_gain_on_units_bought_beside_an_arriving_accounts_opening_positions()
 {
    let w = world().await;
    let arriving = opening_positions_accounts(&w).await;
    let security = w.security().await;
    w.trade(portfolio_data::TradeSpec::new(arriving, security, "1", "100").date(d(10)))
        .await;
    allocation_data::holding_row(
        &w,
        allocation_data::Row::new(arriving, security, "501", "110", "55110", "USD").date(d(10)),
    )
    .await;
    balance_with(
        &w,
        arriving,
        d(10),
        "55110",
        &[
            ("start_cash_balance", "100"),
            ("cash_outflows", "100"),
            ("non_cash_inflows", "100"),
            ("net_market_flows", "55010"),
        ],
    )
    .await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&opening_positions_period())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(trend.current().amount(), dec("10210"));
}

#[tokio::test]
async fn period_return_trend_does_not_count_the_sale_of_a_whole_opening_position_as_a_return() {
    let w = world().await;
    let arriving = opening_positions_accounts(&w).await;
    let security = w.security().await;
    w.trade(portfolio_data::TradeSpec::new(arriving, security, "-10", "100").date(d(10)))
        .await;
    balance_with(
        &w,
        arriving,
        d(10),
        "1000",
        &[
            ("cash_inflows", "1000"),
            ("non_cash_outflows", "1000"),
            ("net_market_flows", "1000"),
        ],
    )
    .await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&opening_positions_period())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(trend.current().amount(), dec("10200"));
}

#[tokio::test]
async fn period_return_trend_counts_a_later_row_opening_with_nothing_held() {
    let w = world().await;
    let arriving = opening_positions_accounts(&w).await;
    balance_with(&w, arriving, d(5), "0", &[]).await;
    balance_with(&w, arriving, d(10), "40", &[("net_market_flows", "40")]).await;
    let s = statement(&w).await;

    let trend = s
        .period_return_trend(&opening_positions_period())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(trend.current().amount(), dec("10240"));
}

#[tokio::test]
async fn period_return_trend_leaves_out_an_account_whose_first_row_journals_out_unpriced_units_with_no_holdings_row()
 {
    let w = world().await;
    let arriving = opening_positions_accounts(&w).await;
    let security = w.security().await;
    let bought = w.security().await;
    w.trade(portfolio_data::TradeSpec::new(arriving, security, "-5", "110").date(d(10)))
        .await;
    w.trade(
        portfolio_data::TradeSpec::new(arriving, security, "-5", "0")
            .label("Transfer")
            .date(d(10)),
    )
    .await;
    w.trade(portfolio_data::TradeSpec::new(arriving, bought, "10", "100").date(d(10)))
        .await;
    allocation_data::holding_row(
        &w,
        allocation_data::Row::new(arriving, bought, "10", "105", "1050", "USD").date(d(10)),
    )
    .await;
    balance_with(
        &w,
        arriving,
        d(10),
        "1600",
        &[
            ("start_cash_balance", "1000"),
            ("cash_inflows", "550"),
            ("cash_outflows", "1000"),
            ("non_cash_inflows", "1000"),
            ("non_cash_outflows", "550"),
            ("net_market_flows", "600"),
        ],
    )
    .await;
    let s = statement(&w).await;
    let period = opening_positions_period();

    let trend = s.period_return_trend(&period).await.unwrap().unwrap();

    assert_eq!(trend.current().amount(), dec("10200"));
    assert_eq!(s.period_return_unpriced_count(&period).await.unwrap(), 1);
    assert_eq!(
        s.period_return_unconvertible_count(&period).await.unwrap(),
        0
    );
}
