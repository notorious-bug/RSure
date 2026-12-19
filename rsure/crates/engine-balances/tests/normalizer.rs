//! Port of Sure's `test/models/balance/linked_investment_series_normalizer_test.rb`.

mod support;

use chrono::NaiveDate;
use engine_balances::normalizer::{
    HistoryStart, View, aggregate_account_ids, common_supported_history_start_date, normalize,
    resets_point_on, trim_to_supported_history,
};
use kernel::money::Money;
use kernel::period::{Period, Series, SeriesValue, Trend};
use support::*;
use uuid::Uuid;

fn usd(amount: i64) -> Money {
    Money::new(d(amount), "USD")
}

fn series(start: NaiveDate, interval: &str, points: &[(NaiveDate, i64)]) -> Series<Money> {
    let values = points
        .iter()
        .map(|(date, amount)| SeriesValue {
            date: *date,
            date_formatted: String::new(),
            value: usd(*amount),
            trend: Trend::new(usd(*amount), None, Some("up")),
        })
        .collect();
    Series::new(start, today(), interval, values, "up")
}

fn dates(series: &Series<Money>) -> Vec<NaiveDate> {
    series.values().iter().map(|v| v.date).collect()
}

fn first_amount(series: &Series<Money>) -> Money {
    series.values()[0].value
}

async fn investment(w: &World) -> Uuid {
    w.bare_account("Investment", "USD").await
}

/// An investment account with a provider link (`account_providers`), and that link's id.
async fn linked_investment(w: &World) -> (Uuid, Uuid) {
    let account = investment(w).await;
    let link = sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    (account, link)
}

/// A provider-imported transaction.
async fn provider_txn(w: &World, account: Uuid, date: NaiveDate, source: &str) -> Uuid {
    let entry = w.entry(account, "USD", &txn(date, 100)).await;
    sqlx::query("UPDATE entries SET source = $2 WHERE id = $1")
        .bind(entry)
        .bind(source)
        .execute(&*w.db)
        .await
        .unwrap();
    entry
}

async fn anchor(w: &World, account: Uuid, date: NaiveDate, balance: i64) {
    w.entry(account, "USD", &opening_anchor(date, balance))
        .await;
}

async fn provider_holding(
    w: &World,
    account: Uuid,
    link: Uuid,
    ticker: &str,
    date: NaiveDate,
    amount: i64,
) {
    let security = w.security(ticker).await;
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 1, $4, $4, 'USD', $5, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(d(amount))
    .bind(link)
    .execute(&*w.db)
    .await
    .unwrap();
}

async fn run(w: &World, account: Uuid, raw: &Series<Money>, view: View) -> Series<Money> {
    normalize(&w.db, account, raw.clone(), view).await.unwrap()
}

#[tokio::test]
async fn pending_transactions_do_not_establish_supported_balance_history() {
    let w = world().await;
    let account = investment(&w).await;
    let pending = provider_txn(&w, account, days_ago(5), "plaid").await;
    w.mark_pending(pending, "plaid").await;
    provider_txn(&w, account, days_ago(2), "plaid").await;

    let start = common_supported_history_start_date(&w.db, &[account])
        .await
        .unwrap();

    assert_eq!(start, Some(days_ago(2)));
}

#[tokio::test]
async fn common_start_ignores_unlinked_manual_accounts_in_a_mixed_portfolio() {
    let w = world().await;
    let linked = investment(&w).await;
    let manual = investment(&w).await;
    provider_txn(&w, linked, days_ago(20), "snaptrade").await;
    anchor(&w, manual, days_ago(5), 50).await;

    let start = common_supported_history_start_date(&w.db, &[linked, manual])
        .await
        .unwrap();

    assert_eq!(start, Some(days_ago(20)));
}

#[tokio::test]
async fn common_start_is_none_when_no_account_has_provider_history() {
    let w = world().await;
    let manual = investment(&w).await;
    anchor(&w, manual, days_ago(5), 50).await;

    let start = common_supported_history_start_date(&w.db, &[manual])
        .await
        .unwrap();

    assert_eq!(start, None);
}

#[tokio::test]
async fn common_start_prefers_trade_date_over_later_valuation() {
    let w = world().await;
    let account = investment(&w).await;
    provider_txn(&w, account, days_ago(730), "snaptrade").await;
    let valuation = w
        .entry(account, "USD", &reconciliation(days_ago(180), 500))
        .await;
    sqlx::query("UPDATE entries SET source = 'snaptrade' WHERE id = $1")
        .bind(valuation)
        .execute(&*w.db)
        .await
        .unwrap();

    let start = common_supported_history_start_date(&w.db, &[account])
        .await
        .unwrap();

    assert_eq!(start, Some(days_ago(730)));
}

#[tokio::test]
async fn leaves_the_series_untouched_for_unlinked_accounts() {
    let w = world().await;
    let account = investment(&w).await;
    let raw = series(
        days_ago(1800),
        "1 month",
        &[(days_ago(1800), 0), (today(), 100)],
    );

    assert_eq!(run(&w, account, &raw, View::Balance).await, raw);
}

#[tokio::test]
async fn prepends_the_opening_anchor_with_a_non_zero_balance_when_coarse_sampling_misses_the_date()
{
    let w = world().await;
    sqlx::query("UPDATE families SET date_format = '%Y-%m-%d' WHERE id = $1")
        .bind(w.family_id)
        .execute(&*w.db)
        .await
        .unwrap();
    let (account, _) = linked_investment(&w).await;
    let opening = days_ago(8);
    anchor(&w, account, opening, 500).await;
    provider_txn(&w, account, opening, "snaptrade").await;
    let raw = series(
        days_ago(10),
        "1 week",
        &[(days_ago(10), 0), (days_ago(3), 600), (today(), 650)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), opening);
    assert_eq!(dates(&normalized), [opening, days_ago(3), today()]);
    assert_eq!(first_amount(&normalized), usd(500));
    assert_eq!(normalized.values()[0].date_formatted, "2026-03-02");
}

#[tokio::test]
async fn resets_the_first_point_to_the_opening_balance_when_the_sample_lands_on_the_opening_date() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let opening = days_ago(7);
    anchor(&w, account, opening, 0).await;
    provider_txn(&w, account, opening, "snaptrade").await;
    let raw = series(
        days_ago(14),
        "1 week",
        &[(days_ago(14), 0), (opening, 100), (today(), 110)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), opening);
    assert_eq!(dates(&normalized), [opening, today()]);
    assert_eq!(first_amount(&normalized), usd(0));
    assert_eq!(normalized.trend().unwrap().value(), usd(110));
}

#[tokio::test]
async fn resets_the_first_point_to_zero_on_a_daily_all_time_chart_starting_at_the_first_deposit() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let first = days_ago(10);
    provider_txn(&w, account, first, "snaptrade").await;
    let raw = series(
        first,
        "1 day",
        &[(first, 470399), (days_ago(5), 470537), (today(), 470537)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), first);
    assert_eq!(dates(&normalized), [first, days_ago(5), today()]);
    assert_eq!(first_amount(&normalized), usd(0));
    assert_eq!(normalized.trend().unwrap().value(), usd(470537));
}

#[tokio::test]
async fn resets_the_first_point_to_the_anchor_balance_when_the_sample_lands_on_the_anchor_date() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let opening = days_ago(7);
    anchor(&w, account, opening, 5000).await;
    provider_txn(&w, account, opening, "snaptrade").await;
    let raw = series(
        days_ago(14),
        "1 week",
        &[(days_ago(14), 0), (opening, 5100), (today(), 5200)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), opening);
    assert_eq!(dates(&normalized), [opening, today()]);
    assert_eq!(first_amount(&normalized), usd(5000));
}

#[tokio::test]
async fn returns_the_series_unmodified_when_a_linked_account_has_no_history() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let raw = series(days_ago(30), "1 day", &[(days_ago(30), 0), (today(), 0)]);

    assert_eq!(run(&w, account, &raw, View::Balance).await, raw);
}

#[tokio::test]
async fn does_not_prepend_an_anchor_when_the_inception_predates_the_series_start() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    anchor(&w, account, days_ago(730), 0).await;
    provider_txn(&w, account, days_ago(730), "snaptrade").await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[(days_ago(30), 500), (today(), 550)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), days_ago(30));
    assert_eq!(dates(&normalized), [days_ago(30), today()]);
    assert_eq!(first_amount(&normalized), usd(500));
}

#[tokio::test]
async fn synthesizes_zero_gains_even_if_the_opening_anchor_balance_is_positive() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let opening = days_ago(8);
    anchor(&w, account, opening, 5000).await;
    provider_txn(&w, account, opening, "snaptrade").await;
    let raw = series(
        days_ago(10),
        "1 week",
        &[(days_ago(10), 0), (days_ago(3), 200), (today(), 250)],
    );

    let normalized = run(&w, account, &raw, View::Gains).await;

    assert_eq!(normalized.start_date(), opening);
    assert_eq!(dates(&normalized), [opening, days_ago(3), today()]);
    assert_eq!(first_amount(&normalized), usd(0));
}

#[tokio::test]
async fn synthesizes_zero_holdings_even_if_the_opening_anchor_balance_is_positive() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    let opening = days_ago(8);
    anchor(&w, account, opening, 5000).await;
    provider_txn(&w, account, opening, "snaptrade").await;
    let raw = series(
        days_ago(10),
        "1 week",
        &[(days_ago(10), 0), (days_ago(3), 4500), (today(), 4800)],
    );

    let normalized = run(&w, account, &raw, View::HoldingsBalance).await;

    assert_eq!(dates(&normalized), [opening, days_ago(3), today()]);
    assert_eq!(first_amount(&normalized), usd(0));
}

#[tokio::test]
async fn uses_a_zero_balance_when_earlier_provider_activity_predates_a_later_opening_anchor() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    anchor(&w, account, days_ago(8), 5000).await;
    provider_txn(&w, account, days_ago(15), "snaptrade").await;
    let raw = series(
        days_ago(20),
        "1 week",
        &[(days_ago(20), 0), (days_ago(10), 100), (today(), 5100)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), days_ago(15));
    assert_eq!(dates(&normalized), [days_ago(15), days_ago(10), today()]);
    assert_eq!(first_amount(&normalized), usd(0));
}

#[tokio::test]
async fn uses_the_opening_anchor_balance_when_it_matches_the_earliest_supported_date() {
    let w = world().await;
    let (account, _) = linked_investment(&w).await;
    anchor(&w, account, days_ago(15), 5000).await;
    provider_txn(&w, account, days_ago(15), "snaptrade").await;
    let raw = series(
        days_ago(20),
        "1 week",
        &[(days_ago(20), 0), (days_ago(10), 5000), (today(), 5100)],
    );

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), days_ago(15));
    assert_eq!(dates(&normalized), [days_ago(15), days_ago(10), today()]);
    assert_eq!(first_amount(&normalized), usd(5000));
}

#[tokio::test]
async fn keeps_the_first_point_when_the_inception_comes_from_holdings_not_activity() {
    let w = world().await;
    let (account, link) = linked_investment(&w).await;
    anchor(&w, account, days_ago(30), 5000).await;
    let start = days_ago(10);
    provider_holding(&w, account, link, "TST", start, 5000).await;
    let pending = provider_txn(&w, account, start, "plaid").await;
    w.mark_pending(pending, "plaid").await;
    let raw = series(start, "1 day", &[(start, 5000), (today(), 5100)]);

    let normalized = run(&w, account, &raw, View::Balance).await;

    assert_eq!(normalized.start_date(), start);
    assert_eq!(dates(&normalized), [start, today()]);
    assert_eq!(first_amount(&normalized), usd(5000));
}

#[tokio::test]
async fn trimming_to_the_common_start_drops_points_before_every_account_has_history() {
    let w = world().await;
    let early = investment(&w).await;
    let late = investment(&w).await;
    provider_txn(&w, early, days_ago(20), "snaptrade").await;
    provider_txn(&w, late, days_ago(10), "snaptrade").await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[
            (days_ago(30), 5),
            (days_ago(20), 6),
            (days_ago(10), 7),
            (days_ago(5), 8),
        ],
    );

    let trimmed = trim_to_supported_history(&w.db, raw, &[early, late], HistoryStart::Common)
        .await
        .unwrap();

    assert_eq!(dates(&trimmed), [days_ago(10), days_ago(5)]);
}

#[tokio::test]
async fn trimming_to_the_earliest_start_keeps_history_from_the_first_account() {
    let w = world().await;
    let early = investment(&w).await;
    let late = investment(&w).await;
    provider_txn(&w, early, days_ago(20), "snaptrade").await;
    provider_txn(&w, late, days_ago(10), "snaptrade").await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[(days_ago(30), 5), (days_ago(20), 6), (days_ago(10), 7)],
    );

    let trimmed = trim_to_supported_history(&w.db, raw, &[early, late], HistoryStart::Earliest)
        .await
        .unwrap();

    assert_eq!(dates(&trimmed), [days_ago(20), days_ago(10)]);
}

#[tokio::test]
async fn the_earliest_start_counts_a_manual_accounts_first_balance() {
    let w = world().await;
    let linked = investment(&w).await;
    let manual = investment(&w).await;
    provider_txn(&w, linked, days_ago(10), "snaptrade").await;
    balance_row(&w, manual, days_ago(20), 50).await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[(days_ago(30), 0), (days_ago(20), 50), (days_ago(10), 60)],
    );

    let trimmed = trim_to_supported_history(&w.db, raw, &[linked, manual], HistoryStart::Earliest)
        .await
        .unwrap();

    assert_eq!(dates(&trimmed), [days_ago(20), days_ago(10)]);
}

#[tokio::test]
async fn a_trimmed_series_starts_with_a_flat_first_trend() {
    let w = world().await;
    let account = investment(&w).await;
    provider_txn(&w, account, days_ago(10), "snaptrade").await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[(days_ago(30), 5), (days_ago(10), 7), (days_ago(5), 9)],
    );

    let trimmed = trim_to_supported_history(&w.db, raw, &[account], HistoryStart::Common)
        .await
        .unwrap();

    let first = &trimmed.values()[0];
    assert_eq!(first.trend.previous(), first.value);
}

#[tokio::test]
async fn trimming_leaves_a_series_alone_when_no_account_has_history() {
    let w = world().await;
    let manual = investment(&w).await;
    let raw = series(
        days_ago(30),
        "1 day",
        &[(days_ago(30), 5), (days_ago(5), 8)],
    );

    let trimmed = trim_to_supported_history(&w.db, raw, &[manual], HistoryStart::Common)
        .await
        .unwrap();

    assert_eq!(dates(&trimmed), [days_ago(30), days_ago(5)]);
}

#[tokio::test]
async fn aggregating_account_ids_trims_to_the_common_start() {
    let w = world().await;
    let early = investment(&w).await;
    let late = investment(&w).await;
    provider_txn(&w, early, days_ago(5), "snaptrade").await;
    provider_txn(&w, late, days_ago(2), "snaptrade").await;
    let period = Period::custom(days_ago(5), today()).unwrap();

    let aggregate = aggregate_account_ids(&w.db, &[early, late], "USD", &period, "up", "1 day")
        .await
        .unwrap();

    assert_eq!(dates(&aggregate)[0], days_ago(2));
}

#[tokio::test]
async fn a_point_resets_only_where_support_and_first_activity_start() {
    let w = world().await;
    let account = investment(&w).await;
    provider_txn(&w, account, days_ago(5), "snaptrade").await;

    assert!(resets_point_on(&w.db, account, days_ago(5)).await.unwrap());
    assert!(!resets_point_on(&w.db, account, days_ago(4)).await.unwrap());
}

#[tokio::test]
async fn no_point_resets_for_an_account_without_provider_history() {
    let w = world().await;
    let account = investment(&w).await;

    assert!(!resets_point_on(&w.db, account, days_ago(5)).await.unwrap());
}
