#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance/sync_cache_test.rb`.
//!
//! The seam is `SyncCache::load`: entries come back converted into the account currency, and
//! holdings come back as a value per date.

mod support;

use chrono::NaiveDate;
use engine_balances::cache::{SyncCache, SyncCacheOptions};
use engine_balances::facts::AccountFacts;
use rust_decimal::Decimal;
use serde_json::json;
use support::*;
use uuid::Uuid;

async fn setup() -> (World, Uuid) {
    let w = world().await;
    let account = w.account("Investment", "USD", Ledger::default()).await;
    (w, account)
}

async fn load(w: &World, account: Uuid, options: SyncCacheOptions) -> SyncCache {
    let facts = AccountFacts::load(w, account, today()).await.unwrap();
    SyncCache::load(w, &facts, today(), options).await.unwrap()
}

async fn txn_with_extra(
    w: &World,
    account: Uuid,
    name: &str,
    amount: i64,
    currency: &str,
    extra: serde_json::Value,
) {
    let id: Uuid = sqlx::query_scalar("INSERT INTO transactions (extra, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id")
        .bind(extra)
        .fetch_one(&*w.db)
        .await
        .unwrap();
    insert_entry(
        w,
        account,
        name,
        today(),
        amount,
        currency,
        "Transaction",
        id,
    )
    .await;
}

async fn insert_entry(
    w: &World,
    account: Uuid,
    name: &str,
    date: NaiveDate,
    amount: i64,
    currency: &str,
    kind: &str,
    id: Uuid,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now())",
    )
    .bind(account)
    .bind(name)
    .bind(date)
    .bind(d(amount))
    .bind(currency)
    .bind(kind)
    .bind(id)
    .execute(&*w.db)
    .await
    .unwrap();
}

async fn trade_with_rate(
    w: &World,
    account: Uuid,
    name: &str,
    extra: serde_json::Value,
    currency: &str,
) {
    let security = w.security("TST").await;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, extra, created_at, updated_at) \
         VALUES ($1, 1, 100, $2, $3, now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(currency)
    .bind(extra)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    insert_entry(w, account, name, today(), 100, currency, "Trade", id).await;
}

async fn debug_logs(w: &World) -> Vec<(String, String, Option<Uuid>, serde_json::Value)> {
    sqlx::query_as(
        "SELECT source, level, account_id, metadata FROM debug_log_entries ORDER BY created_at",
    )
    .fetch_all(&*w.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn uses_custom_exchange_rate_from_transaction_extra_field_when_present() {
    let (w, account) = setup().await;
    txn_with_extra(
        &w,
        account,
        "Test Transaction",
        100,
        "EUR",
        json!({ "exchange_rate": "1.5" }),
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries()[0].amount, dd("150.0"));
}

#[tokio::test]
async fn uses_standard_exchange_rate_lookup_when_custom_rate_not_present() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.2")).await;
    txn_with_extra(&w, account, "Test Transaction", 100, "EUR", json!({})).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries()[0].amount, dd("120.0"));
}

#[tokio::test]
async fn uses_custom_exchange_rate_from_trade_when_present() {
    let (w, account) = setup().await;
    trade_with_rate(
        &w,
        account,
        "Test Trade",
        json!({ "exchange_rate": 1.5 }),
        "EUR",
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries()[0].amount, dd("150.0"));
}

#[tokio::test]
async fn excludes_pending_transactions_while_retaining_posted_transactions_and_non_transaction_entries()
 {
    let (w, account) = setup().await;
    txn_with_extra(
        &w,
        account,
        "Pending Transaction",
        100,
        "USD",
        json!({ "plaid": { "pending": true } }),
    )
    .await;
    txn_with_extra(
        &w,
        account,
        "Posted Transaction",
        200,
        "USD",
        json!({ "plaid": { "pending": false } }),
    )
    .await;
    trade_with_rate(&w, account, "Trade", json!({}), "USD").await;

    let cache = load(&w, account, Default::default()).await;

    let names: Vec<&str> = cache.entries().iter().map(|e| e.name.as_str()).collect();
    assert!(!names.contains(&"Pending Transaction"));
    assert!(names.contains(&"Posted Transaction"));
    assert!(names.contains(&"Trade"));
}

#[tokio::test]
async fn converts_multiple_entries_with_correct_rates() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.2")).await;
    w.exchange_rate(&rate(today(), "GBP", "USD", "1.27")).await;
    txn_with_extra(&w, account, "EUR Transaction", 100, "EUR", json!({})).await;
    txn_with_extra(&w, account, "GBP Transaction", 50, "GBP", json!({})).await;
    txn_with_extra(&w, account, "USD Transaction", 75, "USD", json!({})).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries().len(), 3);
    let mut amounts: Vec<Decimal> = cache.entries().iter().map(|e| e.amount).collect();
    amounts.sort();
    assert_eq!(amounts, vec![dd("63.5"), dd("75"), dd("120.0")]);
}

#[tokio::test]
async fn excludes_an_entry_with_no_available_exchange_rate_instead_of_failing_the_whole_account() {
    let (w, account) = setup().await;
    txn_with_extra(&w, account, "USD Transaction", 75, "USD", json!({})).await;
    txn_with_extra(&w, account, "EUR Transaction", 100, "EUR", json!({})).await;

    let cache = load(&w, account, Default::default()).await;

    let names: Vec<&str> = cache.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["USD Transaction"]);
    assert_eq!(cache.unconvertible_entry_count, 1);
}

#[tokio::test]
async fn records_a_debug_log_entry_naming_the_missing_currency_pairs() {
    let (w, account) = setup().await;
    txn_with_extra(&w, account, "EUR Transaction", 100, "EUR", json!({})).await;
    txn_with_extra(&w, account, "GBP Transaction", 50, "GBP", json!({})).await;

    load(&w, account, Default::default()).await;

    let logs = debug_logs(&w).await;
    assert_eq!(logs.len(), 1);
    let (source, level, log_account, metadata) = &logs[0];
    assert_eq!(source, "Balance::SyncCache");
    assert_eq!(level, "warn");
    assert_eq!(*log_account, Some(account));
    assert_eq!(metadata["unconvertible_entry_count"], 2);
    assert_eq!(
        metadata["missing_rate_pairs"],
        json!(["EUR->USD", "GBP->USD"])
    );
}

#[tokio::test]
async fn does_not_record_a_debug_log_entry_when_reporting_is_disabled() {
    let (w, account) = setup().await;
    txn_with_extra(&w, account, "EUR Transaction", 100, "EUR", json!({})).await;

    let cache = load(
        &w,
        account,
        SyncCacheOptions {
            report_missing_rates: false,
            ..Default::default()
        },
    )
    .await;

    assert_eq!(cache.unconvertible_entry_count, 1);
    assert!(debug_logs(&w).await.is_empty());
}

#[tokio::test]
async fn records_no_debug_log_entry_when_every_entry_converts() {
    let (w, account) = setup().await;
    txn_with_extra(&w, account, "USD Transaction", 75, "USD", json!({})).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.unconvertible_entry_count, 0);
    assert!(debug_logs(&w).await.is_empty());
}

// holdings_value

#[tokio::test]
async fn returns_0_for_date_with_no_holdings() {
    let (w, account) = setup().await;
    let cache = load(&w, account, Default::default()).await;
    assert_eq!(cache.holdings_value(today()), d(0));
}

#[tokio::test]
async fn sums_holdings_value_for_a_single_date() {
    let (w, account) = setup().await;
    w.holding(account, "USD", &holding(today(), "TST", 10, 100, 1000))
        .await;
    w.holding(account, "USD", &holding(days_ago(1), "TST", 10, 90, 900))
        .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.holdings_value(today()), d(1000));
    assert_eq!(cache.holdings_value(days_ago(1)), d(900));
}

#[tokio::test]
async fn sums_multiple_holdings_on_the_same_date() {
    let (w, account) = setup().await;
    w.holding(account, "USD", &holding(today(), "S1", 10, 100, 1000))
        .await;
    w.holding(account, "USD", &holding(today(), "S2", 5, 200, 1000))
        .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.holdings_value(today()), d(2000));
}

#[tokio::test]
async fn converts_foreign_currency_holdings_to_account_currency() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.5")).await;
    let mut eur = holding(today(), "TST", 1, 100, 100);
    eur.currency = Some("EUR");
    w.holding(account, "USD", &eur).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.holdings_value(today()), dd("150.0"));
}

#[tokio::test]
async fn falls_back_to_1_1_conversion_rate_when_exchange_rate_is_missing_for_a_foreign_currency_holding()
 {
    let (w, account) = setup().await;
    let mut eur = holding(today(), "TST", 1, 100, 100);
    eur.currency = Some("EUR");
    w.holding(account, "USD", &eur).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.holdings_value(today()), d(100));
}

#[tokio::test]
async fn reports_a_holding_valued_at_1_1_rather_than_accepting_the_wrong_number_silently() {
    let (w, account) = setup().await;
    let mut eur = holding(today(), "TST", 1, 100, 100);
    eur.currency = Some("EUR");
    w.holding(account, "USD", &eur).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.unconvertible_holding_count, 1);
    let logs = debug_logs(&w).await;
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, "Balance::SyncCache");
    assert_eq!(logs[0].1, "warn");
    assert_eq!(logs[0].2, Some(account));
    assert_eq!(logs[0].3["unconvertible_holding_count"], 1);
    assert_eq!(logs[0].3["missing_rate_pairs"], json!(["EUR->USD"]));
}

#[tokio::test]
async fn records_no_holding_diagnostic_when_every_holding_converts() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.5")).await;
    let mut eur = holding(today(), "TST", 1, 100, 100);
    eur.currency = Some("EUR");
    w.holding(account, "USD", &eur).await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.holdings_value(today()), dd("150.0"));
    assert!(debug_logs(&w).await.is_empty());
    assert_eq!(cache.unconvertible_holding_count, 0);
}

#[tokio::test]
async fn prioritizes_custom_rate_over_fetched_rate() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.2")).await;
    txn_with_extra(
        &w,
        account,
        "EUR Transaction with custom rate",
        100,
        "EUR",
        json!({ "exchange_rate": "1.5" }),
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries()[0].amount, dd("150.0"));
}

#[tokio::test]
async fn prioritizes_trade_custom_rate_over_fetched_rate() {
    let (w, account) = setup().await;
    w.exchange_rate(&rate(today(), "EUR", "USD", "1.2")).await;
    trade_with_rate(
        &w,
        account,
        "EUR Trade with custom rate",
        json!({ "exchange_rate": 1.5 }),
        "EUR",
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert_eq!(cache.entries()[0].amount, dd("150.0"));
}

#[tokio::test]
async fn start_date_leaves_out_entries_dated_before_it() {
    let (w, account) = setup().await;
    w.entry(account, "USD", &txn(days_ago(3), 10)).await;
    w.entry(account, "USD", &reconciliation(days_ago(3), 900))
        .await;
    w.entry(account, "USD", &txn(days_ago(1), 20)).await;

    let cache = load(
        &w,
        account,
        SyncCacheOptions {
            start_date: Some(days_ago(2)),
            ..Default::default()
        },
    )
    .await;

    assert!(cache.flow_entries(days_ago(3)).is_empty());
    assert!(cache.valuation(days_ago(3)).is_none());
    assert_eq!(cache.flow_entries(days_ago(1)).len(), 1);
    assert_eq!(cache.flow_entries(days_ago(1))[0].amount, d(20));
}

// holdings_valued_at_parity

fn parity_holding(
    date: NaiveDate,
    qty: i64,
    amount: i64,
    currency: &'static str,
    price_at_parity: bool,
) -> HoldingSpec {
    HoldingSpec {
        currency: Some(currency),
        price_at_parity,
        ..holding(date, "TST", qty, 100, amount)
    }
}

#[tokio::test]
async fn says_which_dates_valued_a_holding_at_1_1() {
    let (w, account) = setup().await;
    w.holding(
        account,
        "USD",
        &parity_holding(days_ago(1), 1, 100, "USD", false),
    )
    .await;
    w.holding(
        account,
        "USD",
        &parity_holding(today(), 1, 100, "EUR", false),
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert!(
        !cache.holdings_valued_at_parity(days_ago(1)),
        "a holding in the account's currency needs no rate"
    );
    assert!(cache.holdings_valued_at_parity(today()));
}

#[tokio::test]
async fn reports_a_holding_the_calculator_priced_at_1_1() {
    let (w, account) = setup().await;
    w.holding(
        account,
        "USD",
        &parity_holding(today(), 1, 100, "USD", true),
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert!(cache.holdings_valued_at_parity(today()));
    let logs = debug_logs(&w).await;
    assert_eq!(1, logs.len());
    assert_eq!(json!(1), logs[0].3["priced_at_parity_holding_count"]);
    assert_eq!(json!(0), logs[0].3["unconvertible_holding_count"]);
}

#[tokio::test]
async fn a_zero_amount_holding_at_1_1_marks_no_date() {
    let (w, account) = setup().await;
    w.holding(
        account,
        "USD",
        &parity_holding(days_ago(2), 0, 0, "USD", true),
    )
    .await;
    w.holding(
        account,
        "USD",
        &parity_holding(days_ago(1), 0, 0, "EUR", false),
    )
    .await;
    w.holding(
        account,
        "USD",
        &parity_holding(today(), 1, 100, "USD", true),
    )
    .await;

    let cache = load(&w, account, Default::default()).await;

    assert!(
        !cache.holdings_valued_at_parity(days_ago(2)),
        "priced at 1:1 by the calculator"
    );
    assert!(
        !cache.holdings_valued_at_parity(days_ago(1)),
        "converted at 1:1 here"
    );
    assert!(cache.holdings_valued_at_parity(today()));
}
