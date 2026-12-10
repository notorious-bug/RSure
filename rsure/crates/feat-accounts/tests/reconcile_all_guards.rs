//! Sure's `accounts_controller_test` for the guards on bulk reconciliation: a synced account, a
//! missing status, an account without transactions, and another family's account.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

async fn enable_manual_reconciliation(app: &SignedIn) {
    sqlx::query("UPDATE families SET manual_reconciliation = true WHERE id = $1")
        .bind(identify("dylan_family"))
        .execute(&*app.db)
        .await
        .unwrap();
}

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

/// Links the account to a provider, which makes it a synced account.
async fn link_provider(app: &SignedIn, account: Uuid) {
    sqlx::query(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'CoinstatsAccount', now(), now())",
    )
    .bind(account)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn status(app: &SignedIn, entry: Uuid) -> String {
    sqlx::query_scalar("SELECT reconciled_status FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// Adds a depository of another family directly, and returns its account id.
async fn foreign_depository(app: &SignedIn) -> Uuid {
    let (family, user, depository, account) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query("INSERT INTO families (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(family)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, family_id, created_at, updated_at) VALUES ($1, $2, now(), now())",
    )
    .bind(user)
    .bind(family)
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO depositories (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(depository)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, owner_id, accountable_id, accountable_type, name, \
             currency, balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Depository', 'Foreign', 'USD', 0, 0, 'active', now(), now())",
    )
    .bind(account)
    .bind(family)
    .bind(user)
    .bind(depository)
    .execute(&*app.db)
    .await
    .unwrap();
    account
}

#[tokio::test]
async fn reconcile_all_rejects_a_synced_account() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Synced").await;
    let entry = transaction(&app, account, "Untouched", 10).await;
    link_provider(&app, account).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "reconciled_status=reconciled",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(status(&app, entry).await, "unreconciled");
}

#[tokio::test]
async fn reconcile_all_treats_a_missing_status_as_invalid() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Manual").await;
    let entry = transaction(&app, account, "Untouched", 10).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(status(&app, entry).await, "unreconciled");
}

#[tokio::test]
async fn reconcile_all_reports_zero_updates_for_an_account_without_transactions() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Empty").await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{account}/reconcile_all"),
            "reconciled_status=cleared",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
}

#[tokio::test]
async fn reconcile_all_does_not_reach_an_account_in_another_family() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let foreign = foreign_depository(&app).await;
    let entry = transaction(&app, foreign, "Foreign entry", 10).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{foreign}/reconcile_all"),
            "reconciled_status=reconciled",
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(status(&app, entry).await, "unreconciled");
}
