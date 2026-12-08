//! A property's form offers Sure's property types and area units, selects the stored ones, and its
//! three screens share a tab nav that marks the one open.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};
use uuid::Uuid;

const PROPERTY: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

/// A townhouse (a key of Sure's `Property::SUBTYPES`) with a stored area unit other than the default.
const TOWNHOUSE_IN_METERS: &str = "account[name]=Flat&account[balance]=180000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][subtype]=townhouse\
    &account[accountable_attributes][area_value]=90&account[accountable_attributes][area_unit]=sqm";

/// Creates a property through the create route with `fields` and returns its account id.
async fn create_property(app: &SignedIn, fields: &str) -> Uuid {
    let response = app.send(Method::POST, "/properties", fields).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
        .strip_prefix("/accounts/")
        .expect("the create redirects to the account page")
        .parse()
        .unwrap()
}

/// Sure's `Property::SUBTYPES` keys, in Sure's order.
const SURE_SUBTYPES: [&str; 10] = [
    "single_family_home",
    "multi_family_home",
    "condominium",
    "townhouse",
    "investment_property",
    "second_home",
    "apartment",
    "plot",
    "commercial",
    "agri_land",
];

#[tokio::test]
async fn the_property_form_offers_sures_subtypes_in_sures_order_after_a_prompt() {
    let app = SignedIn::new().await;
    let id = create_property(&app, PROPERTY).await;

    let html = body(app.get(&format!("/properties/{id}/edit")).await).await;

    assert!(
        html.contains(r#"<option value="">Select type</option>"#),
        "{html}"
    );
    let positions: Vec<usize> = SURE_SUBTYPES
        .iter()
        .map(|key| {
            html.find(&format!(r#"value="{key}""#))
                .unwrap_or_else(|| panic!("{key} is missing: {html}"))
        })
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{html}");
    assert!(html.contains("Single Family Home"), "{html}");
    assert!(html.contains("Agricultural Land"), "{html}");
}

#[tokio::test]
async fn the_property_form_offers_square_feet_and_square_meters() {
    let app = SignedIn::new().await;
    let id = create_property(&app, PROPERTY).await;

    let html = body(app.get(&format!("/properties/{id}/edit")).await).await;

    assert!(html.contains(r#"value="sqft""#), "{html}");
    assert!(html.contains(r#"value="sqm""#), "{html}");
    assert!(html.contains("Square Meters"), "{html}");
}

#[tokio::test]
async fn the_edit_form_preselects_the_stored_subtype_and_area_unit() {
    let app = SignedIn::new().await;
    let id = create_property(&app, TOWNHOUSE_IN_METERS).await;

    let html = body(app.get(&format!("/properties/{id}/edit")).await).await;

    assert!(
        html.contains(r#"<option selected="selected" value="townhouse">"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<option selected="selected" value="sqm">"#),
        "{html}"
    );
    assert!(
        !html.contains(r#"<option selected="selected" value="sqft">"#),
        "{html}"
    );
}

#[tokio::test]
async fn the_new_property_form_defaults_to_square_feet_and_shows_the_prompt() {
    let app = SignedIn::new().await;

    let html = body(app.get("/properties/new").await).await;

    assert!(
        html.contains(r#"<option selected="selected" value="sqft">"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<option value="">Select type</option>"#),
        "{html}"
    );
}

#[tokio::test]
async fn each_property_screen_shows_the_tabs_and_marks_only_the_open_one() {
    let app = SignedIn::new().await;
    let id = create_property(&app, PROPERTY).await;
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
