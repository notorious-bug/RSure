//! Sure's `accounts/show/_header` tax treatment badge: shown beside the title of an account that has
//! a treatment (an HSA depository), and absent from ordinary cash accounts.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body};
use kernel::test_support::identify;
use uuid::Uuid;

const HSA_FORM: &str = "account[name]=Fidelity HSA Cash&account[balance]=3000\
    &account[currency]=USD&account[opening_balance_date]=2025-01-15\
    &account[accountable_attributes][subtype]=hsa";

/// The part of the account page's header that follows the title, up to the header's end. The
/// badge sits there, so checks on it cannot match text elsewhere on the page.
fn header_after_title<'a>(html: &'a str, title: &str) -> &'a str {
    let (_, rest) = html
        .split_once(&format!(">{title}</h2>"))
        .unwrap_or_else(|| panic!("the title {title} is in the header: {html}"));
    rest.split_once("</header>").expect("the header closes").0
}

async fn hsa_account_id(app: &SignedIn) -> Uuid {
    app.send(Method::POST, "/depositories", HSA_FORM).await;
    sqlx::query_scalar("SELECT id FROM accounts WHERE name = 'Fidelity HSA Cash'")
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_hsa_account_header_shows_the_tax_advantaged_badge() {
    let app = SignedIn::new().await;
    let id = hsa_account_id(&app).await;

    let response = app.get(&format!("/accounts/{id}")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let header = header_after_title(&html, "Fidelity HSA Cash");
    assert!(header.contains("Tax-Advantaged"), "{header}");
    assert!(
        header.contains(r#"title="Special tax benefits with conditions""#),
        "the badge explains its treatment: {header}"
    );
}

#[tokio::test]
async fn a_cash_account_header_shows_no_tax_treatment_badge() {
    let app = SignedIn::new().await;

    let response = app
        .get(&format!("/accounts/{}", identify("depository")))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let header = header_after_title(&html, "Checking Account");
    assert!(!header.contains("Tax-Advantaged"), "{header}");
    assert!(!header.contains("Special tax benefits"), "{header}");
}
