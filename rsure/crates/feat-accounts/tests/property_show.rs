//! A property's account page links to the property's own edit form, as Sure's menu does.

mod common;

use axum::http::Method;
use common::{SignedIn, body, location};

const PROPERTY: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

#[tokio::test]
async fn the_page_of_a_property_links_to_its_edit_form() {
    let app = SignedIn::new().await;
    let created = app.send(Method::POST, "/properties", PROPERTY).await;
    let page = location(&created);
    let id = page
        .strip_prefix("/accounts/")
        .expect("the create redirects to the account page");

    let html = body(app.get(&page).await).await;

    assert!(
        html.contains(&format!(r#"href="/properties/{id}/edit""#)),
        "{html}"
    );
}
