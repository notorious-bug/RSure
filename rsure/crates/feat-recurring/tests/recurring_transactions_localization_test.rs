//! Port of `test/controllers/recurring_transactions_localization_test.rb` (WS-23b, task P1b).

mod common;

#[path = "common/p1.rs"]
mod p1;

use axum::http::{Method, StatusCode};
use p1::*;

fn modal() -> [(&'static str, &'static str); 1] {
    [("Turbo-Frame", "modal")]
}

// A German edit form reports a refused weekly rule in German, with the attribute's label.
#[tokio::test]
async fn german_edit_form_renders_localized_recurrence_rule_errors() {
    let app = SignedIn::admin().await;
    let series = fixture_series(&app.db).await;

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/recurring_transactions/{}?locale=de", series.id),
            &form(&[("recurring_transaction[frequency_preset]", "weekly")]),
            &modal(),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Wochentag muss für eine wöchentliche Regel angegeben werden"));
    assert!(!html.contains("Recurrence rules"));
    assert!(!html.contains("Weekday is required for a weekly rule"));
}
