//! Port of `test/controllers/recurring_transactions_controller_test.rb` (WS-23b, task P1).
//! Test names follow the Sure tests; `#[ignore]` marks the ones that depend on the AI features.

mod common;

#[path = "common/p1.rs"]
mod p1;

use axum::http::StatusCode;
use p1::*;

const SETTINGS: &str = "/recurring_transactions";

fn toggle_path(id: uuid::Uuid) -> String {
    format!("/recurring_transactions/{id}/toggle_status")
}

#[tokio::test]
async fn identify_runs_the_pipeline_over_post() {
    let app = SignedIn::admin().await;

    let response = app.post("/recurring_transactions/identify").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
}

#[tokio::test]
async fn cleanup_retires_stale_series_over_post() {
    let app = SignedIn::admin().await;

    let response = app.post("/recurring_transactions/cleanup").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), SETTINGS);
}

#[tokio::test]
async fn toggle_status_pauses_and_resumes_over_post() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;
    assert_eq!(status_of(&app.db, series.id).await, "active");

    app.post(&toggle_path(series.id)).await;
    assert_ne!(status_of(&app.db, series.id).await, "active");

    app.post(&toggle_path(series.id)).await;
    assert_eq!(status_of(&app.db, series.id).await, "active");
}

// Pause is offered from the Bills drawer and the bill's page as well as from this settings page,
// and it used to send all of them here.
#[tokio::test]
async fn toggle_status_returns_to_the_page_it_was_pressed_on() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .post_with(
            &toggle_path(series.id),
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(location(&response), "/bills");
}

// These three mutate, so they must not answer GET: a plain URL would sit outside CSRF protection.
#[tokio::test]
async fn the_mutating_actions_refuse_get() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    for path in [
        "/recurring_transactions/identify".to_string(),
        "/recurring_transactions/cleanup".to_string(),
        toggle_path(series.id),
    ] {
        let response = app.get(&path).await;
        assert_eq!(
            status(&response),
            StatusCode::METHOD_NOT_ALLOWED,
            "{path} must not answer GET"
        );
    }
}

#[tokio::test]
async fn dismissing_from_the_bills_page_tombstones_and_returns_there() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    let suggestion = create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "PHANTOM SUB",
            account_id: Some(label("depository")),
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(12),
            bill_type: "bill",
        },
    )
    .await;

    let response = app
        .post_with(
            &format!("/recurring_transactions/{suggestion}/dismiss"),
            &[("Host", "localhost"), ("Referer", "http://localhost/bills")],
        )
        .await;

    assert_eq!(location(&response), "/bills");
    assert_eq!(status_of(&app.db, suggestion).await, "ended");
}

#[tokio::test]
async fn settings_reviews_detected_income_in_its_own_strip_not_as_a_possible_bill() {
    let app = SignedIn::admin().await;
    let family = dylan_family();
    create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "CITY WATER",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(80),
            bill_type: "bill",
        },
    )
    .await;
    create_series(
        &app.db,
        family,
        SeriesArgs {
            name: "ACME PAYROLL",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(-2500),
            bill_type: "income",
        },
    )
    .await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let document = document(&html);

    let bills = scraper::Selector::parse("[data-persisted-disclosure-key-value='bills-suggested']")
        .expect("selector");
    let income =
        scraper::Selector::parse("[data-persisted-disclosure-key-value='income-suggested']")
            .expect("selector");
    let bills_text: String = document
        .select(&bills)
        .flat_map(|element| element.text())
        .collect();
    let income_text: String = document
        .select(&income)
        .flat_map(|element| element.text())
        .collect();
    assert!(bills_text.contains("CITY WATER"));
    assert!(!bills_text.contains("ACME PAYROLL"));
    assert!(income_text.contains("ACME PAYROLL"));
    assert!(html.contains(&format!(
        ">{}<",
        ui::i18n::t("recurring_transactions.suggested_income.dismiss")
    )));
}

#[tokio::test]
async fn confirming_an_income_suggestion_says_income_was_added() {
    let app = SignedIn::admin().await;
    let suggestion = create_series(
        &app.db,
        dylan_family(),
        SeriesArgs {
            name: "ACME PAYROLL",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(-2500),
            bill_type: "income",
        },
    )
    .await;

    let response = app
        .post(&format!("/recurring_transactions/{suggestion}/confirm"))
        .await;
    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(status_of(&app.db, suggestion).await, "active");

    // `flash[:notice]` is shown on the next full page.
    let page = body(app.get(SETTINGS).await).await;
    assert!(page.contains(&ui::i18n::t("recurring_transactions.confirmed_income")));
}

#[tokio::test]
async fn settings_list_the_suggestions_under_the_overviews_heading_collapsible() {
    let app = SignedIn::admin().await;
    create_series(
        &app.db,
        dylan_family(),
        SeriesArgs {
            name: "Maybe A Bill",
            account_id: None,
            merchant_id: None,
            status: "suggested",
            payment_url: None,
            amount: rust_decimal::Decimal::from(25),
            bill_type: "bill",
        },
    )
    .await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;

    assert_eq!(
        count(
            &html,
            "details[data-persisted-disclosure-key-value='bills-suggested']"
        ),
        1
    );
    assert!(html.contains("Maybe A Bill"));
    assert!(html.contains(&ui::i18n::t("recurring_transactions.suggested.confirm")));
}

#[tokio::test]
async fn the_pre_bills_settings_actions_stay_reachable_without_the_preview_flag() {
    let app = SignedIn::admin().await;
    app.disable_preview().await;

    let response = app.get(SETTINGS).await;
    assert_eq!(status(&response), StatusCode::OK);

    let series = fixture_series(&app.db).await;
    let response = app.post(&toggle_path(series.id)).await;
    assert_eq!(location(&response), SETTINGS);
}
