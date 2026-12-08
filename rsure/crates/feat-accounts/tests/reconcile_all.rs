//! Sure's `accounts_controller_test` for bulk reconciliation: `reconcile_all` sets one status on
//! every transaction of a manual account, and leaves valuations, other accounts and statement
//! data alone.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Turns on the family's manual reconciliation, which Sure gates the bulk action behind.
async fn enable_manual_reconciliation(app: &SignedIn) {
    sqlx::query("UPDATE families SET manual_reconciliation = true WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*app.db)
        .await
        .unwrap();
}

/// Creates a manual depository and returns its account id.
async fn manual_account(app: &SignedIn, name: &str) -> Uuid {
    let fields = format!("account[name]={name}&account[balance]=100&account[currency]=USD");
    let response = app.send(Method::POST, "/depositories", &fields).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
        .strip_prefix("/accounts/")
        .unwrap()
        .parse()
        .unwrap()
}

/// Adds a transaction of `amount` and returns its entry id.
async fn transaction(app: &SignedIn, account: Uuid, name: &str, amount: i64) -> Uuid {
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', CURRENT_DATE, $4, 'Transaction', $5, now(), now())",
    )
    .bind(entry_id)
    .bind(account)
    .bind(Decimal::from(amount))
    .bind(name)
    .bind(transaction_id)
    .execute(&*app.db)
    .await
    .unwrap();
    entry_id
}

/// Adds a valuation entry and returns its entry id.
async fn valuation(app: &SignedIn, account: Uuid) -> Uuid {
    let valuation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'reconciliation', now(), now())")
        .bind(valuation_id)
        .execute(&*app.db)
        .await
        .unwrap();
    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 100, 'USD', CURRENT_DATE, 'Valuation', 'Valuation', $3, now(), now())",
    )
    .bind(entry_id)
    .bind(account)
    .bind(valuation_id)
    .execute(&*app.db)
    .await
    .unwrap();
    entry_id
}

async fn status(app: &SignedIn, entry: Uuid) -> String {
    sqlx::query_scalar("SELECT reconciled_status FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn reconcile_all_marks_every_transaction_and_keeps_valuations_and_other_accounts() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Manual").await;
    let other = manual_account(&app, "Other").await;
    let first = transaction(&app, account, "First", 10).await;
    let second = transaction(&app, account, "Second", 20).await;
    let valuation_entry = valuation(&app, account).await;
    let other_entry = transaction(&app, other, "Elsewhere", 5).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "reconciled_status=reconciled",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(status(&app, first).await, "reconciled");
    assert_eq!(status(&app, second).await, "reconciled");
    assert_eq!(status(&app, valuation_entry).await, "unreconciled");
    assert_eq!(status(&app, other_entry).await, "unreconciled");
}

#[tokio::test]
async fn reconcile_all_rejects_an_unknown_status_and_changes_nothing() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Manual").await;
    let entry = transaction(&app, account, "Untouched", 10).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "reconciled_status=bogus",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(status(&app, entry).await, "unreconciled");
}

#[tokio::test]
async fn reconcile_all_returns_not_found_when_manual_reconciliation_is_disabled() {
    let app = SignedIn::new().await;
    let account = manual_account(&app, "Manual").await;
    let entry = transaction(&app, account, "Untouched", 10).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "reconciled_status=reconciled",
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(status(&app, entry).await, "unreconciled");
}
