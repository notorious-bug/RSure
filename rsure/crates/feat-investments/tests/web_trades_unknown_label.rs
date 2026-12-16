//! Port of `test/controllers/trades_controller_test.rb` (WS-24): the one test that stores a
//! translation override. The i18n store is process-wide, so the override lives in its own test
//! binary, where no parallel test can reload or read the store while it is in place.

mod trade_web_support;

use axum::http::StatusCode;
use kernel::test_support::identify;
use trade_web_support::{SignedIn, body, has_text, status};

/// Sure: test/controllers/trades_controller_test.rb: "an unknown label falls back rather than rendering nothing"
#[tokio::test]
async fn an_unknown_label_falls_back_rather_than_rendering_nothing() {
    let app = SignedIn::admin().await;
    sqlx::query("UPDATE trades SET investment_activity_label = 'Sweep In' WHERE id = $1")
        .bind(identify("one"))
        .execute(&*app.db)
        .await
        .expect("label set");
    // Sure: I18n.backend.store_translations(:en, trades: { header: { sweep_in: nil } })
    kernel::i18n::store_translations("en:\n  trades:\n    header:\n      sweep_in: ~\n")
        .expect("translation stored");

    let response = app.get(&format!("/trades/{}", identify("trade"))).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(has_text(&html, "span.text-secondary.text-sm", "Buy"));
}
