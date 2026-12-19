//! `ExchangeRate::BalanceRefresh`, ported from `test/models/exchange_rate/balance_refresh_test.rb`.
//!
//! Not ported, with reasons:
//! - "a rate stored after a sync dropped an entry rebuilds the balance with it": asserts the closing
//!   balance after `Balance::Materializer`, which is engine-balances, not this crate.
//! - "an account already syncing ... " has a sibling that stubs `Sync#syncing?` between the read and
//!   the lock: "a sync that stopped syncing before it was flagged leaves the account synced afresh".
//!   It needs a hook between two statements of the refresh, which an integration test cannot place.
//!
//! Partly ported: "rates stored by separate writes do not cancel each other's refresh" and "a rate
//! stored after a sync dropped a zero valuation rebuilds the balance with it" keep their sync
//! assertions and drop the closing-balance assertion (engine-balances).

use chrono::{NaiveDate, NaiveDateTime, TimeDelta, Utc};
use kernel::db::Db;
use kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
use kernel::test_support::test_db;
use market_data::exchange_rates::balance_refresh::{JOB, StoredRate, perform, schedule};
use serde_json::json;
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn days_ago(n: i64) -> NaiveDate {
    today() - TimeDelta::days(n)
}

fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

fn stored(from: &str, to: &str, date: NaiveDate, stored_at: Option<NaiveDateTime>) -> StoredRate {
    StoredRate {
        from: from.to_string(),
        to: to.to_string(),
        date,
        stored_at,
    }
}

/// `families(:empty)`.
async fn family(db: &Db) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at)
         VALUES ('Family', 'USD', now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// `@family.accounts.create!(currency:, accountable: Depository.new)`.
async fn account(db: &Db, family: Uuid, currency: &str, status: &str) -> Uuid {
    let accountable: Uuid = sqlx::query_scalar(
        "INSERT INTO depositories (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency,
           balance, cash_balance, status, created_at, updated_at)
         VALUES ($1, $2, 'Depository', $3, $4, 0, 0, $5, now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(format!("{currency} {}", Uuid::new_v4().simple()))
    .bind(accountable)
    .bind(currency)
    .bind(status)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn usd_account(db: &Db, family: Uuid) -> Uuid {
    account(db, family, "USD", "active").await
}

/// An entry of `amount` in `currency` on a transaction, as `Transaction.new` entries are.
async fn entry(db: &Db, account: Uuid, date: NaiveDate, amount: i64, currency: &str) {
    let transaction: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (extra, created_at, updated_at) VALUES ('{}'::jsonb, now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    insert_entry(
        db,
        account,
        date,
        amount,
        currency,
        "Transaction",
        transaction,
    )
    .await;
}

async fn insert_entry(
    db: &Db,
    account: Uuid,
    date: NaiveDate,
    amount: i64,
    currency: &str,
    entryable_type: &str,
    entryable_id: Uuid,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at)
         VALUES ($1, 'entry', $2, $3, $4, $5, $6, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(rust_decimal::Decimal::from(amount))
    .bind(currency)
    .bind(entryable_type)
    .bind(entryable_id)
    .execute(db)
    .await
    .unwrap();
}

/// `eur_deposit(account:, date:, amount:)`: an outflow of `amount`, so the entry is `-amount`.
async fn eur_deposit(db: &Db, account: Uuid, date: NaiveDate, amount: i64) {
    entry(db, account, date, -amount, "EUR").await;
}

async fn security(db: &Db, ticker: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, created_at, updated_at) VALUES ($1, $1, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `EUR` trade of `qty` shares at 50 with no cash moving: an entry of amount 0.
async fn eur_share_transfer(db: &Db, account: Uuid, security: Uuid, date: NaiveDate, qty: i64) {
    let trade: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, created_at, updated_at)
         VALUES ($1, $2, 50, 'EUR', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(rust_decimal::Decimal::from(qty))
    .fetch_one(db)
    .await
    .unwrap();
    insert_entry(db, account, date, 0, "EUR", "Trade", trade).await;
}

/// `ExchangeRate.create!` with an explicit `created_at`, so the test controls the stored times.
async fn rate(
    db: &Db,
    from: &str,
    to: &str,
    date: NaiveDate,
    value: &str,
    created_at: NaiveDateTime,
) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4::numeric, $5, $5)",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(value)
    .bind(created_at)
    .execute(db)
    .await
    .unwrap();
}

async fn sync_count(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1",
    )
    .bind(account)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn total_syncs(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM syncs")
        .fetch_one(db)
        .await
        .unwrap()
}

/// `account.syncs.pluck(:window_start_date)`.
async fn window_starts(db: &Db, account: Uuid) -> Vec<Option<NaiveDate>> {
    sqlx::query_scalar(
        "SELECT window_start_date FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1
         ORDER BY created_at",
    )
    .bind(account)
    .fetch_all(db)
    .await
    .unwrap()
}

/// Sure's `Date.current - 10 days`, the date of most tests.
fn base_date() -> NaiveDate {
    days_ago(10)
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "an account whose entry converts at a changed rate is synced from that entry's date"
#[tokio::test]
async fn an_account_whose_entry_converts_at_a_changed_rate_is_synced_from_that_entrys_date() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date + TimeDelta::days(2), 100).await;
    eur_deposit(&db, account, date + TimeDelta::days(1), 50).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(
        window_starts(&db, account).await,
        vec![Some(date + TimeDelta::days(1))]
    );
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "accounts whose entries do not convert at a changed rate are left alone"
#[tokio::test]
async fn accounts_whose_entries_do_not_convert_at_a_changed_rate_are_left_alone() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();

    let later_rate = usd_account(&db, family).await;
    eur_deposit(&db, later_rate, date + TimeDelta::days(2), 100).await;
    rate(&db, "EUR", "USD", date + TimeDelta::days(1), "1.2", now()).await;

    let out_of_reach = usd_account(&db, family).await;
    eur_deposit(
        &db,
        out_of_reach,
        date + TimeDelta::days(NEAREST_RATE_LOOKBACK_DAYS + 1),
        100,
    )
    .await;

    let other_pair = usd_account(&db, family).await;
    entry(&db, other_pair, date, -100, "GBP").await;

    let same_currency = account(&db, family, "EUR", "active").await;
    eur_deposit(&db, same_currency, date, 100).await;

    rate(&db, "EUR", "USD", date, "1.1", now()).await;
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date, 100).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(
        sync_count(&db, account).await,
        1,
        "precondition: the account that did use the rate is synced"
    );
    for (name, id) in [
        ("later_rate", later_rate),
        ("out_of_reach", out_of_reach),
        ("other_pair", other_pair),
        ("same_currency", same_currency),
    ] {
        assert_eq!(
            sync_count(&db, id).await,
            0,
            "{name} converts no differently"
        );
    }
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "rates stored by separate writes do not cancel each other's refresh"
///
/// Partial port: the closing-balance assertion needs engine-balances and is not ported.
#[tokio::test]
async fn rates_stored_by_separate_writes_do_not_cancel_each_others_refresh() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date + TimeDelta::days(1), 100).await;

    let first_at = now();
    rate(&db, "EUR", "USD", date, "1.1", first_at).await;
    let second_at = first_at + TimeDelta::seconds(1);
    rate(
        &db,
        "EUR",
        "USD",
        date + TimeDelta::days(1),
        "1.1",
        second_at,
    )
    .await;

    schedule(&db, &[stored("EUR", "USD", date, Some(first_at))])
        .await
        .unwrap();
    schedule(
        &db,
        &[stored(
            "EUR",
            "USD",
            date + TimeDelta::days(1),
            Some(second_at),
        )],
    )
    .await
    .unwrap();

    assert_eq!(
        window_starts(&db, account).await,
        vec![Some(date + TimeDelta::days(1))],
        "one refresh syncs the entry's account from its date"
    );
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "an account affected through several pairs is synced from the earliest date"
#[tokio::test]
async fn an_account_affected_through_several_pairs_is_synced_from_the_earliest_date() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date + TimeDelta::days(2), 100).await;
    entry(&db, account, date, -50, "GBP").await;
    rate(&db, "EUR", "USD", date + TimeDelta::days(2), "1.1", now()).await;
    rate(&db, "GBP", "USD", date, "1.3", now()).await;

    schedule(
        &db,
        &[
            stored("EUR", "USD", date + TimeDelta::days(2), Some(now())),
            stored("GBP", "USD", date, Some(now())),
        ],
    )
    .await
    .unwrap();

    assert_eq!(window_starts(&db, account).await, vec![Some(date)]);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "an account holding a security priced in the changed currency is synced"
#[tokio::test]
async fn an_account_holding_a_security_priced_in_the_changed_currency_is_synced() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    let security = security(&db, &format!("EURX{}", Uuid::new_v4().simple())).await;
    sqlx::query(
        "INSERT INTO security_prices (security_id, date, price, currency, created_at, updated_at)
         VALUES ($1, $2, 100, 'EUR', now(), now())",
    )
    .bind(security)
    .bind(date)
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at)
         VALUES ($1, $2, $3, 1, 100, 100, 'USD', now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .execute(&*db)
    .await
    .unwrap();
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(window_starts(&db, account).await, vec![Some(date)]);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "an account with a zero-amount trade priced in the changed currency is synced"
#[tokio::test]
async fn an_account_with_a_zero_amount_trade_priced_in_the_changed_currency_is_synced() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    let security = security(&db, &format!("EURT{}", Uuid::new_v4().simple())).await;
    let trade_date = date + TimeDelta::days(2);
    eur_share_transfer(&db, account, security, trade_date, 10).await;
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at)
         VALUES ($1, $2, $3, 10, 50, 500, 'USD', now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(trade_date)
    .execute(&*db)
    .await
    .unwrap();
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(window_starts(&db, account).await, vec![Some(trade_date)]);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "a zero-quantity trade in the changed currency does not sync its account"
#[tokio::test]
async fn a_zero_quantity_trade_in_the_changed_currency_does_not_sync_its_account() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    let security = security(&db, &format!("EURI{}", Uuid::new_v4().simple())).await;
    eur_share_transfer(&db, account, security, date, 0).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(total_syncs(&db).await, 0);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "a rate stored after a sync dropped a zero valuation rebuilds the balance with it"
///
/// Partial port: the closing balance (a zero EUR valuation resetting it to 0) needs
/// engine-balances and is not ported. The sync it causes is.
#[tokio::test]
async fn a_rate_stored_after_a_sync_dropped_a_zero_valuation_rebuilds_the_balance_with_it() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    entry(&db, account, date - TimeDelta::days(1), -500, "USD").await;
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('reconciliation', now(), now()) RETURNING id",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    insert_entry(&db, account, date, 0, "EUR", "Valuation", valuation).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(window_starts(&db, account).await, vec![Some(date)]);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "a zero-amount transaction in the changed currency does not sync its account"
#[tokio::test]
async fn a_zero_amount_transaction_in_the_changed_currency_does_not_sync_its_account() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    entry(&db, account, date, 0, "EUR").await;
    let with_amount = usd_account(&db, family).await;
    eur_deposit(&db, with_amount, date, 100).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(
        sync_count(&db, with_amount).await,
        1,
        "precondition: the refresh syncs an account with an amount in the changed currency"
    );
    assert_eq!(sync_count(&db, account).await, 0);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "an account already syncing is resynced in full after it finishes"
#[tokio::test]
async fn an_account_already_syncing_is_resynced_in_full_after_it_finishes() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date, 100).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;
    let running: Uuid = sqlx::query_scalar(
        "INSERT INTO syncs (syncable_type, syncable_id, status, created_at, updated_at)
         VALUES ('Account', $1, 'syncing', now(), now()) RETURNING id",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .unwrap();
    let before = total_syncs(&db).await;

    schedule(&db, &[stored("EUR", "USD", date, Some(now()))])
        .await
        .unwrap();

    assert_eq!(total_syncs(&db).await, before, "no new sync is created");
    let flagged: bool = sqlx::query_scalar("SELECT full_resync_requested FROM syncs WHERE id = $1")
        .bind(running)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert!(flagged);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "scheduled entries and accounts pending deletion are left alone"
#[tokio::test]
async fn scheduled_entries_and_accounts_pending_deletion_are_left_alone() {
    let db = test_db().await;
    let family = family(&db).await;
    let today = today();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, today + TimeDelta::days(2), 100).await;
    let leaving = usd_account(&db, family).await;
    eur_deposit(&db, leaving, today, 100).await;
    sqlx::query("UPDATE accounts SET status = 'pending_deletion' WHERE id = $1")
        .bind(leaving)
        .execute(&*db)
        .await
        .unwrap();
    rate(&db, "EUR", "USD", today, "1.1", now()).await;
    let before = total_syncs(&db).await;

    schedule(&db, &[stored("EUR", "USD", today, Some(now()))])
        .await
        .unwrap();

    assert_eq!(total_syncs(&db).await, before);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "the job refreshes the rates it is given"
#[tokio::test]
async fn the_job_refreshes_the_rates_it_is_given() {
    let db = test_db().await;
    let family = family(&db).await;
    let date = base_date();
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, date, 100).await;
    rate(&db, "EUR", "USD", date, "1.1", now()).await;

    assert_eq!(JOB, "exchange_rate_balance_refresh");
    let args = json!([{ "from": "EUR", "to": "USD", "date": date, "stored_at": now() }]);
    perform(&db, args).await.unwrap();

    assert_eq!(window_starts(&db, account).await, vec![Some(date)]);
}

/// Sure: test/models/exchange_rate/balance_refresh_test.rb: "no changed rates schedule nothing"
#[tokio::test]
async fn no_changed_rates_schedule_nothing() {
    let db = test_db().await;
    let family = family(&db).await;
    let account = usd_account(&db, family).await;
    eur_deposit(&db, account, base_date(), 100).await;

    schedule(&db, &[]).await.unwrap();

    assert_eq!(total_syncs(&db).await, 0);
}
