//! Sure's `accounts/show/_menu` bulk reconciliation items: offered only on a manual account with
//! transactions, when the family has manual reconciliation on, and each carries a confirmation.

mod common;

use axum::http::Method;
use common::{SignedIn, body};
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
    let location = common::location(&response);
    location
        .strip_prefix("/accounts/")
        .unwrap()
        .parse()
        .unwrap()
}

async fn transaction(app: &SignedIn, account: Uuid, name: &str, amount: i64) {
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', CURRENT_DATE, $4, 'Transaction', $5, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(Decimal::from(amount))
    .bind(name)
    .bind(transaction_id)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn valuation(app: &SignedIn, account: Uuid) {
    let valuation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'reconciliation', now(), now())")
        .bind(valuation_id)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 100, 'USD', CURRENT_DATE, 'Valuation', 'Valuation', $3, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(valuation_id)
    .execute(&*app.db)
    .await
    .unwrap();
}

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

async fn page(app: &SignedIn, account: Uuid) -> String {
    body(app.get(&format!("/accounts/{account}")).await).await
}

#[tokio::test]
async fn show_offers_bulk_reconciliation_only_on_an_eligible_manual_account() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Eligible").await;
    transaction(&app, account, "Coffee", 4).await;

    let html = page(&app, account).await;

    assert!(
        html.contains(&format!(
            "/accounts/{account}/reconcile_all?reconciled_status=reconciled"
        )),
        "{html}"
    );
}

#[tokio::test]
async fn show_hides_bulk_reconciliation_without_the_family_setting() {
    let app = SignedIn::new().await;
    let account = manual_account(&app, "No setting").await;
    transaction(&app, account, "Coffee", 4).await;

    let html = page(&app, account).await;

    assert!(!html.contains("reconcile_all"), "{html}");
}

#[tokio::test]
async fn show_hides_bulk_reconciliation_on_a_synced_account() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Synced").await;
    transaction(&app, account, "Coffee", 4).await;
    link_provider(&app, account).await;

    let html = page(&app, account).await;

    assert!(!html.contains("reconcile_all"), "{html}");
}

#[tokio::test]
async fn show_hides_bulk_reconciliation_on_an_account_without_transactions() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Empty").await;

    let html = page(&app, account).await;

    assert!(!html.contains("reconcile_all"), "{html}");
}

#[tokio::test]
async fn show_hides_bulk_reconciliation_on_an_account_with_only_valuations() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Valued").await;
    valuation(&app, account).await;

    let html = page(&app, account).await;

    assert!(!html.contains("reconcile_all"), "{html}");
}

#[tokio::test]
async fn the_bulk_reconciliation_items_carry_a_confirmation() {
    let app = SignedIn::new().await;
    enable_manual_reconciliation(&app).await;
    let account = manual_account(&app, "Confirmed").await;
    transaction(&app, account, "Coffee", 4).await;

    let html = page(&app, account).await;

    let items = html.matches("reconcile_all?reconciled_status=").count();
    let confirmed = html.matches("data-turbo-confirm").count();
    assert_eq!(items, 3, "{html}");
    assert!(confirmed >= items, "{html}");
}
