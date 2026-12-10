//! The notice a create leaves for the account page: it shows once, on the page the redirect goes to.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};

const DEPOSITORY: &str = "account[name]=Rainy+day&account[balance]=1500.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][subtype]=savings";

#[tokio::test]
async fn the_create_notice_renders_on_the_redirected_account_page() {
    let app = SignedIn::new().await;
    let response = app.send(Method::POST, "/depositories", DEPOSITORY).await;
    assert_eq!(response.status(), StatusCode::FOUND);

    let page = app.get(&location(&response)).await;

    assert_eq!(page.status(), StatusCode::OK);
    let html = body(page).await;
    // Sure's notice names the class humanized: `Depository.name.underscore.humanize`.
    assert!(html.contains("Depository account created"), "{html}");
}

/// Sure's notice humanizes the class name, so a two-word type reads "Credit card" and "Other asset",
/// not the display labels.
#[tokio::test]
async fn the_create_notice_names_multi_word_types_as_sure_does() {
    let cases = [
        ("/credit_cards", "Credit card account created"),
        ("/other_assets", "Other asset account created"),
    ];
    for (path, notice) in cases {
        let app = SignedIn::new().await;
        let response = app.send(Method::POST, path, DEPOSITORY).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{path}");

        let html = body(app.get(&location(&response)).await).await;

        assert!(html.contains(notice), "{path}: {html}");
    }
}

#[tokio::test]
async fn the_notice_is_shown_once() {
    let app = SignedIn::new().await;
    let response = app.send(Method::POST, "/depositories", DEPOSITORY).await;
    let path = location(&response);
    let _first = app.get(&path).await;

    let second = body(app.get(&path).await).await;

    assert!(!second.contains("Depository account created"), "{second}");
}
