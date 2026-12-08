mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id};
use feat_entries::service::{NewValuation, create_valuation};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

async fn valuation_count(app: &SignedIn, date: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM entries WHERE account_id = $1 AND date = $2::date \
         AND entryable_type = 'Valuation'",
    )
    .bind(identify("depository"))
    .bind(date)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_new_form_lists_the_family_accounts() {
    let app = SignedIn::new().await;

    let html = body(app.get("/valuations/new").await).await;

    assert!(html.contains("Checking Account"), "{html}");
    assert!(html.contains("name=\"entry[amount]\""), "{html}");
    assert!(html.contains("name=\"authenticity_token\""), "{html}");
}

#[tokio::test]
async fn create_records_the_balance_and_returns_to_the_account() {
    let app = SignedIn::new().await;
    let account = identify("depository");

    let response = app
        .send(
            Method::POST,
            "/valuations",
            &format!(
                "entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-01&entry%5Bamount%5D=1200"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()["location"].to_str().unwrap(),
        format!("/accounts/{account}")
    );
    assert_eq!(valuation_count(&app, "2026-04-01").await, 1);
}

#[tokio::test]
async fn a_blank_amount_shows_the_error_and_saves_nothing() {
    let app = SignedIn::new().await;
    let account = identify("depository");

    let response = app
        .send(
            Method::POST,
            "/valuations",
            &format!(
                "entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-02&entry%5Bamount%5D="
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Amount is required"), "{html}");
    assert_eq!(valuation_count(&app, "2026-04-02").await, 0);
}

#[tokio::test]
async fn a_second_valuation_on_the_same_day_is_refused() {
    let app = SignedIn::new().await;
    let account = identify("depository");
    let form =
        format!("entry%5Baccount_id%5D={account}&entry%5Bdate%5D=2026-04-03&entry%5Bamount%5D=50");
    app.send(Method::POST, "/valuations", &form).await;

    let response = app.send(Method::POST, "/valuations", &form).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(valuation_count(&app, "2026-04-03").await, 1);
}

#[tokio::test]
async fn updating_a_valuation_saves_its_notes() {
    let app = SignedIn::new().await;
    let entry = create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 4).unwrap(),
            amount: Decimal::from_str("900").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/valuations/{entry}"),
            "entry%5Bnotes%5D=Statement+checked",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(notes.as_deref(), Some("Statement checked"));
}

#[tokio::test]
async fn an_unknown_valuation_is_not_found() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/valuations/{}", Uuid::nil()),
            "entry%5Bnotes%5D=x",
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
