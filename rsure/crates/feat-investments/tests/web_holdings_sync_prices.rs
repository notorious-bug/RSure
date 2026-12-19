//! Port of the `sync_prices` tests of `test/controllers/holdings_controller_test.rb`, and the holding
//! drawer's market data section. The provider calls go through `market_data::prices`, whose import
//! is still a stub that answers "no prices", so no test reaches a provider host. The success path,
//! which needs prices from a provider, is not covered here (see the report).

mod common;
mod web_support;

use axum::http::{Method, StatusCode, header};
use kernel::i18n::t;
use sqlx::Row;
use uuid::Uuid;
use web_support::{App, body, label, location};

/// `@holding` of the fixture investment account: its first holding by primary key.
async fn first_holding(app: &App) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holdings WHERE account_id = $1 ORDER BY id LIMIT 1")
        .bind(label("investment"))
        .fetch_one(app.db())
        .await
        .unwrap()
}

/// The security a holding is for.
async fn security_of(app: &App, holding: Uuid) -> Uuid {
    sqlx::query("SELECT security_id FROM holdings WHERE id = $1")
        .bind(holding)
        .fetch_one(app.db())
        .await
        .unwrap()
        .get("security_id")
}

async fn take_offline(app: &App, security: Uuid) {
    sqlx::query("UPDATE securities SET offline = true WHERE id = $1")
        .bind(security)
        .execute(&*app.db)
        .await
        .unwrap();
}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices redirects with alert for offline security"
#[tokio::test]
async fn sync_prices_redirects_with_alert_for_offline_security() {
    let app = App::new().await;
    let holding = first_holding(&app).await;
    take_offline(&app, security_of(&app, holding).await).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .post(&format!("/holdings/{holding}/sync_prices"))
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        web_support::account_holdings_path(label("investment"))
    );
    assert_eq!(
        client.alert().as_deref(),
        Some(t("holdings.sync_prices.unavailable").as_str())
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices shows provider error inline when provider returns no prices"
/// Sure's test names the provider's rate-limit message; the import stub answers no prices without
/// a message, so the message is the default one (`holdings.sync_prices.provider_error`).
#[tokio::test]
async fn sync_prices_shows_provider_error_when_provider_returns_no_prices() {
    let app = App::new().await;
    let holding = first_holding(&app).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .post(&format!("/holdings/{holding}/sync_prices"))
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        web_support::account_holdings_path(label("investment"))
    );
    assert_eq!(
        client.alert().as_deref(),
        Some(t("holdings.sync_prices.provider_error").as_str())
    );
    assert_eq!(client.notice(), None);
}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices shows provider error inline when provider returns no prices" (the Turbo answer)
#[tokio::test]
async fn sync_prices_turbo_answer_replaces_the_market_data_section_with_the_error() {
    let app = App::new().await;
    let holding = first_holding(&app).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .send(
            Method::POST,
            &format!("/holdings/{holding}/sync_prices"),
            "",
            &[("accept", "text/vnd.turbo-stream.html")],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/vnd.turbo-stream.html"
    );
    let html = body(response).await;
    assert!(
        html.contains(&format!(
            r#"action="replace" target="market_data_section_holding_{holding}""#
        )),
        "{html}"
    );
    assert!(
        html.contains(&t("holdings.sync_prices.provider_error")),
        "{html}"
    );
    assert!(
        !html.contains(&format!(
            r#"target="current_market_price_holding_{holding}""#
        )),
        "a failed sync leaves the price cell as it was: {html}"
    );
}

/// RSure-only: the holding drawer shows Sure's market data row, with the refresh button that posts
/// to `sync_prices`, for a security a provider can price.
#[tokio::test]
async fn the_holding_drawer_shows_the_market_data_row_and_refresh_button() {
    let app = App::new().await;
    let holding = first_holding(&app).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert!(
        html.contains(&format!(r#"id="market_data_section_holding_{holding}""#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"action="/holdings/{holding}/sync_prices""#)),
        "{html}"
    );
    assert!(
        html.contains(&t("holdings.show.market_data_sync_button")),
        "{html}"
    );
}

/// RSure-only: an offline security has no market data row, as Sure's drawer omits it.
#[tokio::test]
async fn the_holding_drawer_omits_the_market_data_row_for_an_offline_security() {
    let app = App::new().await;
    let holding = first_holding(&app).await;
    take_offline(&app, security_of(&app, holding).await).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert!(
        !html.contains(&format!(r#"id="market_data_section_holding_{holding}""#)),
        "{html}"
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices syncs market data and redirects with notice"
/// Not ported: the success path needs prices from a provider, and the web layer builds its providers
/// from the settings, so no fake can answer. Covered once the market data importer is wired.
#[ignore = "needs a provider that returns prices; the web layer cannot take a fake provider"]
#[tokio::test]
async fn sync_prices_syncs_market_data_and_redirects_with_notice() {}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices does not ask for a classification"
/// Not ported: the import's arguments are not observable from the web layer (see the success path).
#[ignore = "the provider import cannot be observed from the web layer"]
#[tokio::test]
async fn sync_prices_does_not_ask_for_a_classification() {}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices keeps trade-derived positions on a linked account without a provider snapshot"
/// Not ported: it needs a successful price import (see the success path).
#[ignore = "needs a successful price import; the web layer cannot take a fake provider"]
#[tokio::test]
async fn sync_prices_keeps_trade_derived_positions_on_a_linked_account() {}
