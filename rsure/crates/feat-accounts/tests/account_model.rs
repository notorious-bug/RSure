//! Sure's `test/models/account_test.rb`, the create-and-sync cases that a manual depository reaches
//! through the create form: the opening anchor written on create, its currency, and its date. The
//! rest of the file is classified in the workstream plan; this file holds only what is ported here.

mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::SignedIn;
use rust_decimal::Decimal;

/// The form fields of a manual depository, with its opening balance date.
fn depository_fields(name: &str, balance: &str, currency: &str, opening: &str) -> String {
    format!(
        "account[name]={name}&account[balance]={balance}&account[currency]={currency}\
         &account[opening_balance_date]={opening}&account[accountable_attributes][subtype]=savings"
    )
}

/// The opening anchor of the account named `name`, as (date, amount, currency).
async fn opening_anchor(app: &SignedIn, name: &str) -> (NaiveDate, Decimal, String) {
    sqlx::query_as(
        "SELECT e.date, e.amount, e.currency FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id \
           JOIN accounts a ON a.id = e.account_id \
          WHERE a.family_id = $1 AND a.name = $2 AND v.kind = 'opening_anchor'",
    )
    .bind(common::family_id())
    .bind(name)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn create_and_sync_creates_opening_anchor_with_correct_currency() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &depository_fields("Anchor currency", "1000", "GBP", "2025-01-15"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (_, amount, currency) = opening_anchor(&app, "Anchor currency").await;
    assert_eq!(currency, "GBP");
    assert_eq!(amount, Decimal::from(1000));
}

#[tokio::test]
async fn create_and_sync_keeps_a_depository_accounts_opening_balance_date() {
    let app = SignedIn::new().await;
    let opening = NaiveDate::from_ymd_opt(2020, 1, 15).unwrap();

    app.send(
        Method::POST,
        "/depositories",
        &depository_fields("Dated checking", "1000", "USD", &opening.to_string()),
    )
    .await;

    let (date, _, _) = opening_anchor(&app, "Dated checking").await;
    assert_eq!(date, opening);
}

/// Sure's `create_and_sync treats a zero initial balance as a real opening balance`, on the one
/// manual type that takes an initial balance: a vehicle's purchase price. Zero is a price, so the
/// opening anchor holds it and today's entered balance is a separate reading.
#[tokio::test]
async fn create_and_sync_treats_a_zero_initial_balance_as_a_real_opening_balance() {
    let app = SignedIn::new().await;
    let today = chrono::Utc::now().date_naive();

    let response = app
        .send(
            Method::POST,
            "/vehicles",
            "account[name]=Zero purchase&account[balance]=8000&account[currency]=USD\
             &account[opening_balance_date]=2025-01-15&account[accountable_attributes][initial_balance]=0",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (date, amount, _) = opening_anchor(&app, "Zero purchase").await;
    assert_eq!(amount, Decimal::ZERO);
    assert_eq!(date, NaiveDate::from_ymd_opt(2025, 1, 15).unwrap());
    let current: Decimal = sqlx::query_scalar(
        "SELECT e.amount FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id \
           JOIN accounts a ON a.id = e.account_id \
          WHERE a.name = 'Zero purchase' AND v.kind = 'reconciliation' AND e.date = $1",
    )
    .bind(today)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(current, Decimal::from(8000));
}

/// Sure's `create_and_sync leaves the opening anchor alone when the opening balance date is today`,
/// on a vehicle: its purchase price and the entered balance both land on today, so only the
/// opening anchor is written. A reading on the same day would overwrite it.
#[tokio::test]
async fn create_and_sync_leaves_the_opening_anchor_alone_when_the_opening_balance_date_is_today() {
    let app = SignedIn::new().await;
    let today = chrono::Utc::now().date_naive();

    let response = app
        .send(
            Method::POST,
            "/vehicles",
            &format!(
                "account[name]=Bought today&account[balance]=8000&account[currency]=USD\
                 &account[opening_balance_date]={today}&account[accountable_attributes][initial_balance]=20000"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (date, amount, _) = opening_anchor(&app, "Bought today").await;
    assert_eq!((date, amount), (today, Decimal::from(20000)));
    let on_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN accounts a ON a.id = e.account_id \
          WHERE a.name = 'Bought today' AND e.date = $1",
    )
    .bind(today)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(on_today, 1);
}

/// Sure's `create_and_sync treats a blank initial balance as absent`, on a vehicle: a blank
/// purchase price is no price, so the opening anchor holds the entered balance and no reading is
/// written beside it.
#[tokio::test]
async fn create_and_sync_treats_a_blank_initial_balance_as_absent() {
    let app = SignedIn::new().await;
    let today = chrono::Utc::now().date_naive();

    app.send(
        Method::POST,
        "/vehicles",
        "account[name]=Blank price&account[balance]=8000&account[currency]=USD\
         &account[opening_balance_date]=2025-01-15&account[accountable_attributes][initial_balance]=",
    )
    .await;

    let (_, amount, _) = opening_anchor(&app, "Blank price").await;
    assert_eq!(amount, Decimal::from(8000));
    let on_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN accounts a ON a.id = e.account_id \
          WHERE a.name = 'Blank price' AND e.date = $1",
    )
    .bind(today)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(on_today, 0);
}

#[tokio::test]
async fn create_and_sync_uses_provided_opening_balance_date() {
    let app = SignedIn::new().await;
    let today = chrono::Utc::now().date_naive();

    app.send(
        Method::POST,
        "/depositories",
        &depository_fields("Opened today", "1000", "USD", &today.to_string()),
    )
    .await;

    let (date, _, _) = opening_anchor(&app, "Opened today").await;
    assert_eq!(date, today);
}
