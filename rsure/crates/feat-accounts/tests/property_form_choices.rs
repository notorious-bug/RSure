//! A property's form offers Sure's property types and area units, and its three screens share a
//! tab nav that marks the one open.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};
use uuid::Uuid;

const PROPERTY: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

/// Creates a property through the create route and returns its account id.
async fn create_property(app: &SignedIn) -> Uuid {
    let response = app.send(Method::POST, "/properties", PROPERTY).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
        .strip_prefix("/accounts/")
        .expect("the create redirects to the account page")
        .parse()
        .unwrap()
}

#[tokio::test]
async fn the_property_form_offers_sures_property_types() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let html = body(app.get(&format!("/properties/{id}/edit")).await).await;

    for value in ["apartment", "plot", "commercial", "rented", "agri_land"] {
        assert!(html.contains(&format!(r#"value="{value}""#)), "{html}");
    }
    assert!(html.contains("Agricultural Land"), "{html}");
}

#[tokio::test]
async fn the_property_form_offers_square_feet_and_square_meters() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let html = body(app.get(&format!("/properties/{id}/edit")).await).await;

    assert!(html.contains(r#"value="sqft""#), "{html}");
    assert!(html.contains(r#"value="sqm""#), "{html}");
    assert!(html.contains("Square Meters"), "{html}");
}

#[tokio::test]
async fn each_property_screen_shows_the_tabs_and_marks_only_the_open_one() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;
    let overview = format!("/properties/{id}/edit");
    let address = format!("/properties/{id}/address");
    let value = format!("/properties/{id}/balances");

    for (open, path) in [
        (&overview, &overview),
        (&address, &address),
        (&value, &value),
    ] {
        let html = body(app.get(path).await).await;

        for href in [&overview, &address, &value] {
            assert!(
                html.contains(&format!(r#"href="{href}""#)),
                "{path}: {html}"
            );
        }
        assert!(
            html.contains(r#"aria-label="Property details""#),
            "{path}: {html}"
        );
        assert_eq!(html.matches(r#"aria-current="page""#).count(), 1, "{path}");
        assert!(
            html.contains(&format!(r#"href="{open}" aria-current="page""#)),
            "{path}: the open tab should be {open}: {html}"
        );
    }
}
