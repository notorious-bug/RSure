//! Creating the simple account types through their `create` routes, as the forms post them.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};

/// The form fields of one account, as the create form posts them (without the token).
fn account_fields(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("account[{key}]={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn savings_form() -> String {
    account_fields(&[
        ("name", "Savings"),
        ("balance", "1500.00"),
        ("currency", "USD"),
        ("opening_balance_date", "2025-01-15"),
    ])
}

/// The account id behind a `/accounts/{id}` redirect.
fn account_id_from(response: &axum::response::Response) -> uuid::Uuid {
    let path = location(response);
    path.strip_prefix("/accounts/")
        .expect("the create redirects to the account page")
        .parse()
        .unwrap()
}

/// The opening anchor of an account: its entry's name, amount and date, and the valuation kind.
async fn opening_anchor(
    db: &kernel::db::Db,
    account_id: uuid::Uuid,
) -> Option<(String, rust_decimal::Decimal, chrono::NaiveDate, String)> {
    sqlx::query_as(
        "SELECT e.name, e.amount, e.date, v.kind FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'opening_anchor'",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn creating_a_depository_redirects_to_its_account_page() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/depositories", &savings_form())
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(location(&response).starts_with("/accounts/"));
}

#[tokio::test]
async fn creating_an_account_writes_the_opening_anchor_with_its_balance_and_date() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/depositories", &savings_form())
        .await;

    let account_id = account_id_from(&response);
    let (name, amount, date, kind) = opening_anchor(&app.db, account_id)
        .await
        .expect("the account has an opening anchor");
    assert_eq!(name, "Opening balance");
    assert_eq!(amount, rust_decimal::Decimal::new(150000, 2));
    assert_eq!(date, chrono::NaiveDate::from_ymd_opt(2025, 1, 15).unwrap());
    assert_eq!(kind, "opening_anchor");
}

#[tokio::test]
async fn each_account_type_names_its_opening_anchor_as_sure_does() {
    let cases = [
        ("/credit_cards", "Opening balance"),
        ("/other_liabilities", "Opening balance"),
        ("/other_assets", "Opening account value"),
        ("/vehicles", "Original purchase price"),
    ];
    let app = SignedIn::new().await;

    for (path, expected_name) in cases {
        let form = account_fields(&[
            ("name", "Probe"),
            ("balance", "10.00"),
            ("currency", "USD"),
            ("opening_balance_date", "2025-01-15"),
        ]);
        let response = app.send(Method::POST, path, &form).await;
        let account_id = account_id_from(&response);

        let (name, _, _, _) = opening_anchor(&app.db, account_id)
            .await
            .unwrap_or_else(|| panic!("{path} wrote no opening anchor"));
        assert_eq!(name, expected_name, "{path}");
    }
}

#[tokio::test]
async fn creating_an_account_requests_a_sync_of_it() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/depositories", &savings_form())
        .await;

    let account_id = account_id_from(&response);
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1",
    )
    .bind(account_id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn a_create_without_the_authenticity_token_is_refused_and_writes_nothing() {
    let app = SignedIn::new().await;

    let response = app.send_without_token(Method::POST, "/depositories").await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM accounts WHERE name = 'Savings'")
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn a_create_without_a_session_is_sent_to_sign_in() {
    let app = SignedIn::new().await;

    let response = app
        .send_anonymously(Method::POST, "/depositories", &savings_form())
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/sessions/new");
}
