mod common;

use axum::http::{Method, StatusCode, header};
use common::{SignedIn, body};
use kernel::test_support::identify;
use scraper::{Html, Selector};
use uuid::Uuid;

#[tokio::test]
async fn deleting_an_account_releases_the_other_transfer_leg() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    let path = format!("/accounts/{account}");
    let page = Html::parse_document(&body(app.get(&path).await).await);
    let confirm = Selector::parse("[data-testid='account-menu'] [data-turbo-confirm]").unwrap();
    assert!(page.select(&confirm).any(|element| {
        let value = element.value().attr("data-turbo-confirm").unwrap();
        serde_json::from_str::<serde_json::Value>(value).is_ok_and(|data| {
            data["variant"] == "destructive" && data["confirmText"] == "Delete Account"
        })
    }));

    let (transfer, surviving): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id, t.inflow_transaction_id FROM transfers t
         JOIN entries e ON e.entryable_type = 'Transaction'
             AND e.entryable_id = t.outflow_transaction_id WHERE e.account_id = $1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE transfers SET status = 'confirmed' WHERE id = $1")
        .bind(transfer)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE transactions SET kind = 'cc_payment' WHERE id = $1")
        .bind(surviving)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.send(Method::DELETE, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/accounts");
    assert_eq!(app.get(&path).await.status(), StatusCode::NOT_FOUND);

    let (kind, transfer_exists): (String, bool) = sqlx::query_as(
        "SELECT kind, EXISTS (SELECT 1 FROM transfers WHERE id = $2)
         FROM transactions WHERE id = $1",
    )
    .bind(surviving)
    .bind(transfer)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(kind, "standard");
    assert!(!transfer_exists);
}

#[tokio::test]
async fn refuses_to_delete_a_linked_account() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    sqlx::query(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at)
         VALUES ($1, $2, 'PlaidAccount', now(), now())",
    )
    .bind(account)
    .bind(Uuid::new_v4())
    .execute(&*app.db)
    .await
    .unwrap();

    let path = format!("/accounts/{account}");
    let response = app.send(Method::DELETE, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], path);
    let page = body(app.get(&path).await).await;
    assert!(page.contains("Cannot delete a linked account"));
    assert!(!page.contains("Delete Account"));
}

#[tokio::test]
async fn another_familys_account_cannot_be_deleted() {
    let app = SignedIn::with_empty_family().await;
    let account = identify("depository");
    let response = app
        .send(Method::DELETE, &format!("/accounts/{account}"), "")
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let stored: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(stored, account);
}
