//! Port of the projection cases in Sure's `test/models/account_test.rb`: the scheduled entries
//! (transactions and interest or dividend trades dated after today) and the balance they project.

use chrono::{Duration, NaiveDate, Utc};
use feat_accounts::projection::{projected_balance, scheduled_entries_total};
use kernel::db::Db;
use kernel::test_support::{self, identify};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}

async fn fixtures() -> test_support::TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

/// `create_transaction`: a transaction entry with `amount` (positive is an outflow).
async fn transaction(
    db: &Db,
    account: Uuid,
    amount: &str,
    date: NaiveDate,
    currency: &str,
    extra: Value,
) {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (extra, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(extra)
    .fetch_one(db)
    .await
    .unwrap();
    entry(db, account, "Transaction", id, amount, date, currency).await;
}

/// A trade entry; a quantity of zero is an interest or dividend, which is what counts.
async fn trade(db: &Db, account: Uuid, qty: i64, amount: &str, date: NaiveDate) {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, extra, created_at, updated_at) \
         VALUES ($1, $2, 100, 'USD', '{}', now(), now()) RETURNING id",
    )
    .bind(identify("aapl"))
    .bind(qty)
    .fetch_one(db)
    .await
    .unwrap();
    entry(db, account, "Trade", id, amount, date, "USD").await;
}

async fn entry(
    db: &Db,
    account: Uuid,
    kind: &str,
    entryable: Uuid,
    amount: &str,
    date: NaiveDate,
    currency: &str,
) {
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Entry', $2, $3, $4, $5, $6, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(d(amount))
    .bind(currency)
    .bind(kind)
    .bind(entryable)
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test]
async fn projected_balance_money_nets_scheduled_entries_against_an_asset_accounts_balance() {
    let db = fixtures().await;
    let account = identify("depository");
    transaction(&db, account, "200", days_from_now(3), "USD", json!({})).await;
    transaction(&db, account, "-50", days_from_now(5), "USD", json!({})).await;

    assert_eq!(
        scheduled_entries_total(&db, account, today(), None)
            .await
            .unwrap(),
        d("-150")
    );
    assert_eq!(
        projected_balance(&db, account, today()).await.unwrap(),
        d("4850")
    );
}

#[tokio::test]
async fn projected_balance_money_keeps_the_sign_for_a_liability_account_expense_increases_debt() {
    let db = fixtures().await;
    let card = identify("credit_card");
    transaction(&db, card, "200", days_from_now(3), "USD", json!({})).await;

    assert_eq!(
        scheduled_entries_total(&db, card, today(), None)
            .await
            .unwrap(),
        d("200")
    );
    assert_eq!(
        projected_balance(&db, card, today()).await.unwrap(),
        d("1200")
    );
}

#[tokio::test]
async fn projected_balance_money_ignores_transactions_on_non_cash_valuation_only_accounts() {
    let db = fixtures().await;
    let property = identify("property");
    transaction(&db, property, "5000", days_from_now(3), "USD", json!({})).await;

    assert_eq!(
        scheduled_entries_total(&db, property, today(), None)
            .await
            .unwrap(),
        d("0")
    );
    assert_eq!(
        projected_balance(&db, property, today()).await.unwrap(),
        d("550000")
    );
}

#[tokio::test]
async fn scheduled_entries_total_money_ignores_future_dated_valuations_and_buy_sell_trades() {
    let db = fixtures().await;
    let account = identify("depository");
    let investment = identify("investment");
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('reconciliation', now(), now()) RETURNING id",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    entry(
        &db,
        account,
        "Valuation",
        valuation,
        "999999",
        days_from_now(3),
        "USD",
    )
    .await;
    trade(&db, investment, 1, "100", days_from_now(3)).await;

    assert_eq!(
        scheduled_entries_total(&db, account, today(), None)
            .await
            .unwrap(),
        d("0")
    );
    assert_eq!(
        scheduled_entries_total(&db, investment, today(), None)
            .await
            .unwrap(),
        d("0")
    );
}

#[tokio::test]
async fn scheduled_entries_total_money_includes_future_dated_interest_dividend_trades() {
    let db = fixtures().await;
    let investment = identify("investment");
    trade(&db, investment, 0, "-50", days_from_now(3)).await;

    assert_eq!(
        scheduled_entries_total(&db, investment, today(), None)
            .await
            .unwrap(),
        d("50")
    );
    assert_eq!(
        projected_balance(&db, investment, today()).await.unwrap(),
        d("10050")
    );
}

#[tokio::test]
async fn projected_balance_money_equals_balance_money_when_nothing_is_scheduled() {
    let db = fixtures().await;
    let account = identify("depository");

    assert_eq!(
        scheduled_entries_total(&db, account, today(), None)
            .await
            .unwrap(),
        d("0")
    );
    assert_eq!(
        projected_balance(&db, account, today()).await.unwrap(),
        d("5000")
    );
}

#[tokio::test]
async fn scheduled_entries_total_money_uses_custom_exchange_rate_when_present() {
    let db = fixtures().await;
    let account = identify("depository");
    sqlx::query("UPDATE accounts SET currency = 'EUR', balance = 1000 WHERE id = $1")
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();
    transaction(
        &db,
        account,
        "100",
        days_from_now(3),
        "USD",
        json!({ "exchange_rate": 1.10 }),
    )
    .await;

    // 100 USD at the custom rate 1.10 is 110 EUR, negated because an asset.
    assert_eq!(
        scheduled_entries_total(&db, account, today(), None)
            .await
            .unwrap(),
        d("-110")
    );
}

#[tokio::test]
async fn scheduled_entries_total_money_drops_entries_with_no_available_exchange_rate_instead_of_using_the_raw_amount()
 {
    let db = fixtures().await;
    let account = identify("depository");
    transaction(&db, account, "200", days_from_now(3), "USD", json!({})).await;
    transaction(&db, account, "100", days_from_now(3), "XYZ", json!({})).await;

    assert_eq!(
        scheduled_entries_total(&db, account, today(), None)
            .await
            .unwrap(),
        d("-200")
    );
}

#[tokio::test]
async fn scheduled_entries_total_money_through_date_only_sums_entries_on_or_before_that_date() {
    let db = fixtures().await;
    let account = identify("depository");
    transaction(&db, account, "200", days_from_now(3), "USD", json!({})).await;
    transaction(&db, account, "50", days_from_now(10), "USD", json!({})).await;

    assert_eq!(
        scheduled_entries_total(&db, account, today(), Some(days_from_now(5)))
            .await
            .unwrap(),
        d("-200")
    );
    assert_eq!(
        scheduled_entries_total(&db, account, today(), Some(days_from_now(10)))
            .await
            .unwrap(),
        d("-250")
    );
}
