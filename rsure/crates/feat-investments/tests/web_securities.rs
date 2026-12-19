//! Port of `test/controllers/securities_controller_test.rb` (WS-24, WS-30). Each test names the Sure
//! test it follows. The combobox searches the securities provider, which is the binary's fake
//! (`trade_web_support::keyed`); a blank query is answered before any provider is asked.

mod trade_web_support;

use axum::http::{StatusCode, header};
use market_data::provider::SecurityMatch;
use trade_web_support::keyed::{install, shared};
use trade_web_support::{SignedIn, body, status};

/// Sure: test/controllers/securities_controller_test.rb: "index shows the ISIN of a search result when the provider returns one"
///
#[tokio::test]
async fn index_shows_the_isin_of_a_search_result_when_the_provider_returns_one() {
    install();
    shared().answer_search(
        "gold",
        vec![
            SecurityMatch {
                symbol: "SGLD".to_string(),
                name: Some("Invesco Physical Gold".to_string()),
                logo_url: None,
                exchange_operating_mic: Some("XLON".to_string()),
                country_code: Some("GB".to_string()),
                currency: None,
                isin: Some("IE00B579F325".to_string()),
            },
            SecurityMatch {
                symbol: "PHYM".to_string(),
                name: Some("Another fund".to_string()),
                logo_url: None,
                exchange_operating_mic: Some("XLON".to_string()),
                country_code: Some("GB".to_string()),
                currency: None,
                isin: None,
            },
        ],
    );
    let app = SignedIn::admin().await;

    let response = app.get("/securities?q=gold&for_id=combo").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(html.matches("IE00B579F325").count(), 1, "{html}");
    assert!(html.contains("Another fund"), "{html}");
}

/// Sure: test/controllers/securities_controller_test.rb (the search without a query): a blank search
/// streams the combobox's empty listbox, as `Security.search_provider` returns nothing for a blank
/// symbol without asking a provider.
#[tokio::test]
async fn the_combobox_search_for_a_blank_query_streams_no_options() {
    let app = SignedIn::admin().await;

    let response = app.get("/securities?q=&for_id=combo").await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/vnd.turbo-stream.html; charset=utf-8"
    );
    let html = body(response).await;
    assert!(
        html.contains(r#"target="combo__hw_combobox_pagination__wrapper""#),
        "{html}"
    );
    assert!(!html.contains(r#"role="option""#), "{html}");
}

/// Sure: test/controllers/securities_controller_test.rb (the search without a `q` parameter): a
/// missing query is the same blank search.
#[tokio::test]
async fn the_combobox_search_without_a_query_parameter_streams_no_options() {
    let app = SignedIn::admin().await;

    let response = app.get("/securities?for_id=combo").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(!html.contains(r#"role="option""#), "{html}");
}
