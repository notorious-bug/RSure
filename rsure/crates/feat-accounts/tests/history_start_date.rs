//! Port of Sure's `history_start_date` cases in `test/models/account_test.rb`: the earliest date
//! an account's history starts on, from its opening anchor, its entries (pending ones aside) and
//! its balances.

use chrono::{Duration, Months, NaiveDate, Utc};
use feat_accounts::history_start_date;
use kernel::db::Db;
use kernel::test_support::{self, identify};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

async fn fixtures() -> test_support::TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

fn months_ago(months: u32) -> NaiveDate {
    today() - Months::new(months)
}

/// `@family.accounts.create!(accountable: Depository.new)` with no entries or balances.
async fn new_account(db: &Db) -> Uuid {
    let accountable: Uuid = sqlx::query_scalar(
        "INSERT INTO depositories (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, 'History Test Account', 'Depository', $2, 'USD', 0, 0, 'active', now(), now()) \
         RETURNING id",
    )
    .bind(identify("dylan_family"))
    .bind(accountable)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `set_opening_anchor_balance`: an opening valuation of `balance` dated `date`.
async fn opening_anchor(db: &Db, account: Uuid, balance: i64, date: NaiveDate) {
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('opening_anchor', now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    entry(
        db,
        account,
        "Valuation",
        valuation,
        Decimal::from(balance),
        date,
    )
    .await;
}

/// A transaction entry of `amount` dated `date`, with `extra` on the transaction.
async fn transaction(db: &Db, account: Uuid, amount: i64, date: NaiveDate, extra: Value) {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (extra, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(extra)
    .fetch_one(db)
    .await
    .unwrap();
    entry(db, account, "Transaction", id, Decimal::from(amount), date).await;
}

async fn entry(
    db: &Db,
    account: Uuid,
    kind: &str,
    entryable: Uuid,
    amount: Decimal,
    date: NaiveDate,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Entry', $2, $3, 'USD', $4, $5, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(amount)
    .bind(kind)
    .bind(entryable)
    .execute(db)
    .await
    .unwrap();
}

async fn balance_on(db: &Db, account: Uuid, date: NaiveDate) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, cash_balance, currency, start_cash_balance, \
           start_non_cash_balance, flows_factor, created_at, updated_at) \
         SELECT a.id, $2, 1000, 1000, 'USD', 1000, 0, 1, now(), now() FROM accounts a WHERE a.id = $1",
    )
    .bind(account)
    .bind(date)
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test]
async fn history_start_date_resolves_to_the_earliest_of_opening_anchor_entries_and_balances() {
    let db = fixtures().await;
    let account = new_account(&db).await;
    assert_eq!(history_start_date(&db, account).await.unwrap(), None);

    let anchor_date = days_ago(30);
    opening_anchor(&db, account, 100, anchor_date).await;
    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(anchor_date)
    );

    let earlier_entry_date = days_ago(45);
    transaction(&db, account, 50, earlier_entry_date, json!({})).await;
    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(earlier_entry_date)
    );
}

#[tokio::test]
async fn history_start_date_returns_nil_when_account_has_no_opening_anchor_entries_or_balances() {
    let db = fixtures().await;
    let account = new_account(&db).await;

    assert_eq!(history_start_date(&db, account).await.unwrap(), None);
}

#[tokio::test]
async fn history_start_date_resolves_to_transaction_date_when_there_is_no_opening_valuation() {
    let db = fixtures().await;
    let account = new_account(&db).await;
    let trade_date = months_ago(24);
    transaction(&db, account, 500, trade_date, json!({})).await;

    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(trade_date)
    );
}

#[tokio::test]
async fn history_start_date_resolves_to_balance_date_when_there_are_no_entries_or_opening_valuation()
 {
    let db = fixtures().await;
    let account = new_account(&db).await;
    let balance_date = months_ago(12);
    balance_on(&db, account, balance_date).await;

    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(balance_date)
    );
}

#[tokio::test]
async fn history_start_date_prefers_earlier_transaction_when_valuation_is_added_much_later() {
    let db = fixtures().await;
    let account = new_account(&db).await;
    let trade_date = months_ago(24);
    transaction(&db, account, 100, trade_date, json!({})).await;
    // A later reconciliation valuation, added six months ago.
    opening_anchor(&db, account, 500, months_ago(6)).await;

    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(trade_date)
    );
}

#[tokio::test]
async fn history_start_date_handles_transaction_from_10_years_ago() {
    let db = fixtures().await;
    let account = new_account(&db).await;
    let ten_years_ago = months_ago(120);
    transaction(&db, account, 250, ten_years_ago, json!({})).await;

    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(ten_years_ago)
    );
}

#[tokio::test]
async fn history_start_date_ignores_pending_transactions() {
    let db = fixtures().await;
    let account = new_account(&db).await;
    let posted_date = days_ago(5);
    transaction(&db, account, 100, posted_date, json!({})).await;
    transaction(
        &db,
        account,
        50,
        days_ago(10),
        json!({ "plaid": { "pending": true } }),
    )
    .await;

    assert_eq!(
        history_start_date(&db, account).await.unwrap(),
        Some(posted_date)
    );
}
