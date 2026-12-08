//! Another family's transactions are invisible: not listed, and not found on show, update or
//! delete. The fixtures have no account outside the fixture family, so the test copies the checking
//! account into the empty family first.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, other_family_id};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::models::TransactionKind;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

/// Copies the checking account into `family` with a new id, and returns the new account id.
/// Generated columns are left out of the copy.
async fn account_in(app: &SignedIn, family: Uuid) -> Uuid {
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
    let sql = format!(
        "INSERT INTO accounts ({}) SELECT {} FROM accounts WHERE id = $3",
        columns.join(", "),
        select.join(", ")
    );
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(family)
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    id
}

/// A transaction in the other family's account. Returns its entry id.
async fn other_familys_transaction(app: &SignedIn) -> Uuid {
    let account = account_in(app, other_family_id()).await;
    create_transaction(
        &app.state,
        other_family_id(),
        NewTransaction {
            account_id: account,
            name: "Their lunch".to_string(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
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
    .unwrap()
}

fn path(id: Uuid) -> String {
    format!("/transactions/{id}")
}

async fn remaining(app: &SignedIn, id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM entries WHERE id = $1)")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn another_familys_transaction_is_not_listed() {
    let app = SignedIn::new().await;
    other_familys_transaction(&app).await;

    let html = body(app.get("/transactions").await).await;

    assert!(!html.contains("Their lunch"), "{html}");
}

#[tokio::test]
async fn another_familys_transaction_is_not_found_on_show() {
    let app = SignedIn::new().await;
    let id = other_familys_transaction(&app).await;

    assert_eq!(app.get(&path(id)).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn another_familys_transaction_is_not_found_on_update() {
    let app = SignedIn::new().await;
    let id = other_familys_transaction(&app).await;
    let fields = format!(
        "entry%5Bname%5D=Changed&entry%5Bdate%5D=2026-03-10&entry%5Bamount%5D=7\
         &entry%5Bcurrency%5D=USD&entry%5Bnature%5D=outflow\
         &entry%5Baccount_id%5D={}",
        identify("depository")
    );

    let response = app.send(Method::PATCH, &path(id), &fields).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let name: String = sqlx::query_scalar("SELECT name FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(name, "Their lunch");
}

#[tokio::test]
async fn another_familys_transaction_is_not_found_on_delete() {
    let app = SignedIn::new().await;
    let id = other_familys_transaction(&app).await;

    let response = app.send(Method::DELETE, &path(id), "").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(remaining(&app, id).await);
}
