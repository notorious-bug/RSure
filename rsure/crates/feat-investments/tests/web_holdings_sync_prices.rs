//! Port of the `sync_prices` tests of `test/controllers/holdings_controller_test.rb`, and the holding
//! drawer's market data section. The provider is the binary's fake (`web_support::keyed`): every
//! test's security has a symbol of its own, and a symbol with no answer has no prices.

mod common;
mod web_support;

use axum::http::{Method, StatusCode, header};
use kernel::i18n::t;
use rust_decimal_macros::dec;
use sqlx::Row;
use uuid::Uuid;
use web_support::keyed::{install, shared};
use web_support::{App, body, label, location, today};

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
/// Sure's test names the provider's rate-limit message. The security has no answer here, so the
/// provider has no prices and no message, and the default message is shown
/// (`holdings.sync_prices.provider_error`).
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
///
/// Sure's expectation on `Balance::Materializer` becomes the account sync the import requests.
#[tokio::test]
async fn sync_prices_syncs_market_data_and_redirects_with_notice() {
    install();
    let app = App::new().await;
    let holding = first_holding(&app).await;
    let security = security_of(&app, holding).await;
    sqlx::query("UPDATE securities SET ticker = 'HLDSYNC' WHERE id = $1")
        .bind(security)
        .execute(&*app.db)
        .await
        .unwrap();
    let start = today() - chrono::Days::new(31);
    shared().answer_prices("HLDSYNC", &[(start, dec!(31)), (today(), dec!(40))]);
    shared().answer_name("HLDSYNC", "Holding sync");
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
        client.notice().as_deref(),
        Some(t("holdings.sync_prices.success").as_str())
    );
    assert_eq!(client.alert(), None);
    let (stored,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM security_prices WHERE security_id = $1 AND date = $2")
            .bind(security)
            .bind(start)
            .fetch_one(app.db())
            .await
            .unwrap();
    assert_eq!(stored, 1);
    let (syncs,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1",
    )
    .bind(label("investment"))
    .fetch_one(app.db())
    .await
    .unwrap();
    assert_eq!(syncs, 1, "the account is synced from the window start");
}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices does not ask for a classification"
/// Not ported: RSure does not ask providers for a security's classification (`Security`'s
/// classification is not ported), so there is no request for this test to refuse.
#[ignore = "RSure has no classification request to refuse: security classification is not ported"]
#[tokio::test]
async fn sync_prices_does_not_ask_for_a_classification() {}

/// Sure: test/controllers/holdings_controller_test.rb: "sync_prices keeps trade-derived positions on a linked account without a provider snapshot"
/// Not ported: the linked account is a CoinStats account link, a provider RSure does not port, and
/// its positions come from the balance engine's materializer, which is not this crate's.
#[ignore = "needs a CoinStats account link (not ported) and the balance materializer (engine-balances)"]
#[tokio::test]
async fn sync_prices_keeps_trade_derived_positions_on_a_linked_account() {}
