mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id, other_family_id};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::models::TransactionKind;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

async fn add(app: &SignedIn, name: &str) {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: name.to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
}

async fn entry_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM entries WHERE name = $1")
        .bind(name)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn exists(app: &SignedIn, name: &str) -> bool {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM entries WHERE name = $1")
        .bind(name)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    count > 0
}

async fn category_of(app: &SignedIn, name: &str) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT t.category_id FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id WHERE e.name = $1",
    )
    .bind(name)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

async fn reconciled_status_of(app: &SignedIn, id: Uuid) -> String {
    sqlx::query_scalar("SELECT reconciled_status FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_bulk_tag_drawer_updates_only_selected_transactions() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;
    let tag = identify("two");

    let drawer = app.get("/transactions/bulk_update/new").await;
    assert_eq!(drawer.status(), StatusCode::OK);
    let html = body(drawer).await;
    assert!(html.contains("bulk_transaction_edit_drawer"));
    assert!(html.contains("bulk_update[tag_ids][]"));

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!(
                "bulk_update%5Bentry_ids%5D%5B%5D={first}&bulk_update%5Btag_ids%5D%5B%5D={tag}"
            ),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let tagged: Vec<String> = sqlx::query_scalar(
        "SELECT e.name FROM taggings g JOIN entries e
           ON e.entryable_type = 'Transaction' AND e.entryable_id = g.taggable_id
         WHERE g.taggable_type = 'Transaction' AND g.tag_id = $1 AND e.name IN ('First', 'Second')",
    )
    .bind(tag)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(tagged, ["First"]);
}

#[tokio::test]
async fn bulk_update_sets_the_reconciled_status_on_manual_accounts() {
    let app = SignedIn::new().await;
    add(&app, "Manual row").await;
    let id = entry_id(&app, "Manual row").await;

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!("entry_ids%5B%5D={id}&reconciled_status=cleared"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(reconciled_status_of(&app, id).await, "cleared");
}

#[tokio::test]
async fn bulk_update_leaves_the_reconciled_status_of_synced_accounts_alone() {
    let app = SignedIn::new().await;
    add(&app, "Synced row").await;
    let id = entry_id(&app, "Synced row").await;
    sqlx::query(
        "INSERT INTO account_providers (id, account_id, created_at, provider_id, provider_type, updated_at) \
         VALUES ($1, $2, now(), $3, 'SimplefinAccount', now())",
    )
    .bind(Uuid::new_v4())
    .bind(identify("depository"))
    .bind(Uuid::new_v4())
    .execute(&*app.db)
    .await
    .unwrap();

    app.send(
        Method::POST,
        "/transactions/bulk_update",
        &format!("entry_ids%5B%5D={id}&reconciled_status=reconciled"),
    )
    .await;

    assert_eq!(reconciled_status_of(&app, id).await, "unreconciled");
}

#[tokio::test]
async fn bulk_update_ignores_an_unknown_reconciled_status() {
    let app = SignedIn::new().await;
    add(&app, "Unknown status row").await;
    let id = entry_id(&app, "Unknown status row").await;

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!("entry_ids%5B%5D={id}&reconciled_status=bogus"),
        )
        .await;

    assert_ne!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reconciled_status_of(&app, id).await, "unreconciled");
}

#[tokio::test]
async fn bulk_update_sets_the_category_on_the_checked_rows_only() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;
    let category = identify("food_and_drink");

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!("entry_ids%5B%5D={first}&category_id={category}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(category_of(&app, "First").await, Some(category));
    assert_eq!(category_of(&app, "Second").await, None);
}

#[tokio::test]
async fn bulk_update_renames_and_moves_the_checked_rows_only() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!("entry_ids%5B%5D={first}&name=Renamed&date=2026-05-01"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(exists(&app, "Renamed").await);
    assert!(!exists(&app, "First").await);
    assert!(exists(&app, "Second").await);
    let moved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entries WHERE name = 'Renamed' AND date = '2026-05-01'",
    )
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(moved, 1);
}

#[tokio::test]
async fn bulk_deletion_removes_the_checked_rows_only() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_deletion",
            &format!("entry_ids%5B%5D={first}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!exists(&app, "First").await);
    assert!(exists(&app, "Second").await);
}

#[tokio::test]
async fn unknown_ids_are_ignored_by_a_bulk_action() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    let first = entry_id(&app, "First").await;
    let unknown = Uuid::nil();

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_deletion",
            &format!("entry_ids%5B%5D={unknown}&entry_ids%5B%5D={first}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!exists(&app, "First").await);
}

/// Copies the checking account into the other family, as the family tests do, and returns the
/// entry id of a transaction in it.
async fn other_familys_transaction(app: &SignedIn) -> Uuid {
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'accounts' AND is_generated = 'NEVER' \
         ORDER BY ordinal_position",
    )
    .fetch_all(&*app.db)
    .await
    .unwrap();
    let select: Vec<String> = columns
        .iter()
        .map(|column| match column.as_str() {
            "id" => "$1::uuid".to_string(),
            "family_id" => "$2::uuid".to_string(),
            other => other.to_string(),
        })
        .collect();
    let account = Uuid::new_v4();
    let sql = format!(
        "INSERT INTO accounts ({}) SELECT {} FROM accounts WHERE id = $3",
        columns.join(", "),
        select.join(", ")
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account)
        .bind(other_family_id())
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    create_transaction(
        &app.state,
        other_family_id(),
        NewTransaction {
            account_id: account,
            name: "Their lunch".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("7").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
    entry_id(app, "Their lunch").await
}

#[tokio::test]
async fn bulk_actions_leave_another_familys_rows_alone() {
    let app = SignedIn::new().await;
    let theirs = other_familys_transaction(&app).await;
    let category = identify("food_and_drink");

    app.send(
        Method::POST,
        "/transactions/bulk_update",
        &format!("entry_ids%5B%5D={theirs}&category_id={category}"),
    )
    .await;
    app.send(
        Method::POST,
        "/transactions/bulk_deletion",
        &format!("entry_ids%5B%5D={theirs}"),
    )
    .await;

    assert!(exists(&app, "Their lunch").await);
    assert_eq!(category_of(&app, "Their lunch").await, None);
}

#[tokio::test]
async fn the_list_offers_row_checkboxes_and_bulk_actions() {
    let app = SignedIn::new().await;
    add(&app, "First").await;

    let html = body(app.get("/transactions").await).await;

    assert!(html.contains("name=\"entry_ids[]\""), "{html}");
    assert!(
        html.contains("formaction=\"/transactions/bulk_deletion\""),
        "{html}"
    );
    assert!(html.contains("name=\"category_id\""), "{html}");
    assert!(html.contains("data-controller=\"bulk-select\""), "{html}");
    assert!(
        html.contains("data-bulk-select-target=\"selectionBar\""),
        "{html}"
    );
}
