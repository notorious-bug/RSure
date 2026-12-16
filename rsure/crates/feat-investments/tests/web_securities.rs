//! Port of `test/controllers/securities_controller_test.rb` (WS-24). Each test names the Sure test it
//! follows. The Sure test that stubs the provider's search is skipped: the search here reads the
//! local table, which has no ISIN for a search result (WS-30 brings the provider).

mod trade_web_support;

use axum::http::{StatusCode, header};
use trade_web_support::{SignedIn, body, status};

/// Sure: test/controllers/securities_controller_test.rb: "index shows the ISIN of a search result when the provider returns one"
#[ignore = "needs Security.search_provider and search_isin from the provider (WS-30); the local table has neither"]
#[tokio::test]
async fn index_shows_the_isin_of_a_search_result_when_the_provider_returns_one() {}

/// RSure-only: the combobox's search over the local table. Sure has no counterpart: its search is
/// the provider's, which this port does not reach yet.
#[tokio::test]
async fn the_combobox_search_streams_the_matching_local_securities_as_options() {
    let app = SignedIn::admin().await;
    for (ticker, name, country) in [
        ("ZTCP", "Zetacorp Holdings", "US"),
        ("ZTCE", "Zetacorp Europe", "GB"),
        ("OTHR", "Unrelated Trust", "US"),
    ] {
        sqlx::query(
            "INSERT INTO securities (id, ticker, name, exchange_operating_mic, country_code, kind, \
             offline, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, 'XNAS', $3, 'standard', false, now(), now())",
        )
        .bind(ticker)
        .bind(name)
        .bind(country)
        .execute(&*app.db)
        .await
        .expect("security inserted");
    }

    let response = app.get("/securities?q=zetacorp&for_id=combo").await;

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
    assert!(html.contains(r#"data-value="ZTCP|XNAS|""#), "{html}");
    assert!(html.contains(r#"data-value="ZTCE|XNAS|""#), "{html}");
    assert!(
        html.contains(r#"data-filterable-as="ZTCP - Zetacorp Holdings (NASDAQ)""#),
        "{html}"
    );
    assert!(!html.contains("OTHR"), "{html}");

    let response = app
        .get("/securities?q=zetacorp&country_code=gb&for_id=combo")
        .await;
    let html = body(response).await;
    assert!(html.contains(r#"data-value="ZTCE|XNAS|""#), "{html}");
    assert!(!html.contains("ZTCP"), "{html}");
}
