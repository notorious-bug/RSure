//! Ported from Sure's `test/controllers/pages_controller_test.rb`: the Sankey grouping and the
//! experimental Sankey comparison opt-in saved through `PATCH /dashboard/preferences`. Names follow
//! the Ruby tests.

mod dashboard_support;
mod settings_support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use dashboard_support::*;
use kernel::test_support::identify;
use scraper::Html;
use serde_json::{Value, json};
use tower::ServiceExt;

use settings_support::{csrf, request};

async fn stored_preferences(session: &DashboardSession) -> Value {
    sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*session.db)
        .await
        .unwrap()
}

async fn merge_preferences(session: &DashboardSession, preferences: Value) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || $2::jsonb WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .bind(preferences)
    .execute(&*session.db)
    .await
    .unwrap();
}

async fn token(session: &DashboardSession) -> String {
    let page = request(&session.router, "GET", "/", &session.cookie, "").await;
    csrf(page).await
}

async fn patch_json(session: &DashboardSession, preferences: Value) -> StatusCode {
    let token = token(session).await;
    session
        .router
        .clone()
        .oneshot(
            Request::patch("/dashboard/preferences")
                .header(header::COOKIE, &session.cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-CSRF-Token", token)
                .body(Body::from(json!({"preferences": preferences}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// A form submission that came from `referer`, as the opt-in switch sends it.
async fn patch_form_from(
    session: &DashboardSession,
    fields: &str,
    referer: &str,
) -> (StatusCode, String) {
    let token = token(session).await;
    let response = session
        .router
        .clone()
        .oneshot(
            Request::patch("/dashboard/preferences")
                .header(header::COOKIE, &session.cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::REFERER, referer)
                .header("X-CSRF-Token", &token)
                .body(Body::from(format!("authenticity_token={token}&{fields}")))
                .unwrap(),
        )
        .await
        .unwrap();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned())
        .unwrap_or_default();
    (response.status(), location)
}

fn assert_cashflow_preview_opt_in(html: &str, checked: bool) {
    let document = Html::parse_document(html);
    let inputs = select(
        &document,
        "form[action='/dashboard/preferences'][data-controller='auto-submit-form'] input[type=checkbox][name='preferences[cashflow_preview_enabled]'][role=switch][data-auto-submit-form-target=auto]",
    );
    assert_eq!(1, inputs.len());
    assert_eq!(checked, inputs[0].value().attr("checked").is_some());
    let labels = select(
        &document,
        "form[data-controller='auto-submit-form'] label[for='cashflow_preview_enabled']",
    );
    assert!(
        text(labels[0]).contains("Show the new chart"),
        "{}",
        text(labels[0])
    );
}

#[tokio::test]
async fn update_preferences_saves_the_preview_sankey_grouping_and_ignores_unknown_ones() {
    let session = DashboardSession::signed_in().await;

    assert_eq!(
        StatusCode::OK,
        patch_json(&session, json!({"cashflow_sankey_group_by": "account"})).await
    );
    assert_eq!(
        "account",
        stored_preferences(&session).await["cashflow_sankey_group_by"]
    );

    patch_json(&session, json!({"cashflow_sankey_group_by": "merchant"})).await;
    assert_eq!(
        "account",
        stored_preferences(&session).await["cashflow_sankey_group_by"]
    );
}

#[tokio::test]
async fn dashboard_hides_the_experimental_sankey_comparison_unless_the_user_opts_in() {
    let session = DashboardSession::signed_in().await;
    merge_preferences(&session, json!({"preview_features_enabled": true})).await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert_eq!(
        1,
        select(&document, "section[data-section-key='cashflow_sankey']").len()
    );
    assert!(select(&document, "#cashflow-preview").is_empty());
    assert_cashflow_preview_opt_in(&html, false);
}

#[tokio::test]
async fn dashboard_renders_the_experimental_sankey_comparison_once_the_user_opts_in() {
    let session = DashboardSession::signed_in().await;
    merge_preferences(
        &session,
        json!({"preview_features_enabled": true, "cashflow_preview_enabled": true}),
    )
    .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert_eq!(1, select(&document, "#cashflow-preview").len());
    assert_cashflow_preview_opt_in(&html, true);
}

#[tokio::test]
async fn dashboard_hides_the_sankey_comparison_opt_in_without_preview_features() {
    let session = DashboardSession::signed_in().await;
    merge_preferences(
        &session,
        json!({"preview_features_enabled": false, "cashflow_preview_enabled": true}),
    )
    .await;

    let html = session.page("/").await;

    let document = Html::parse_document(&html);
    assert!(select(&document, "#cashflow-preview").is_empty());
    assert!(
        select(
            &document,
            "input[name='preferences[cashflow_preview_enabled]']"
        )
        .is_empty()
    );
}

#[tokio::test]
async fn update_preferences_persists_the_sankey_comparison_opt_in() {
    let session = DashboardSession::signed_in().await;

    assert_eq!(
        StatusCode::OK,
        patch_json(&session, json!({"cashflow_preview_enabled": true})).await
    );
    assert_eq!(
        true,
        stored_preferences(&session).await["cashflow_preview_enabled"]
    );

    assert_eq!(
        StatusCode::OK,
        patch_json(&session, json!({"cashflow_preview_enabled": false})).await
    );
    assert_eq!(
        false,
        stored_preferences(&session).await["cashflow_preview_enabled"]
    );
}

#[tokio::test]
async fn an_html_sankey_comparison_toggle_redirects_back_to_the_dashboard() {
    let session = DashboardSession::signed_in().await;
    let referer = "http://localhost/?period=last_30_days";

    let (status, location) = patch_form_from(
        &session,
        "preferences%5Bcashflow_preview_enabled%5D=1",
        referer,
    )
    .await;
    assert_eq!(StatusCode::SEE_OTHER, status);
    assert_eq!("/?period=last_30_days", location);
    assert_eq!(
        true,
        stored_preferences(&session).await["cashflow_preview_enabled"]
    );

    let (_, location) = patch_form_from(
        &session,
        "preferences%5Bcashflow_preview_enabled%5D=0",
        referer,
    )
    .await;
    assert_eq!("/?period=last_30_days", location);
    assert_eq!(
        false,
        stored_preferences(&session).await["cashflow_preview_enabled"]
    );
}
