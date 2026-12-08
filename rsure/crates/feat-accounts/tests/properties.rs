//! Properties: their new, create, edit and update forms, the balances screen and the address.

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

/// The accountable id of an account (the `properties` row for a property).
async fn accountable_id(app: &SignedIn, account_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_new_property_form_posts_to_the_create_route() {
    let app = SignedIn::new().await;

    let response = app.get("/properties/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(r#"action="/properties""#), "{html}");
    assert!(
        html.contains(r#"name="account[accountable_attributes][year_built]""#),
        "{html}"
    );
}

#[tokio::test]
async fn creating_a_property_stores_its_year_and_area() {
    let app = SignedIn::new().await;

    let id = create_property(&app).await;

    let (year, area): (i32, i32) = sqlx::query_as(
        "SELECT p.year_built, p.area_value FROM properties p \
           JOIN accounts a ON a.accountable_id = p.id WHERE a.id = $1",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!((year, area), (1990, 1500));
}

#[tokio::test]
async fn the_edit_form_patches_the_property_with_its_stored_year() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let response = app.get(&format!("/properties/{id}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(&format!(r#"action="/properties/{id}""#)),
        "{html}"
    );
    assert!(html.contains(r#"value="1990""#), "{html}");
}

#[tokio::test]
async fn updating_a_property_changes_its_year_built() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}"),
            "account[name]=Cabin&account[balance]=250000.00\
             &account[accountable_attributes][year_built]=2001\
             &account[accountable_attributes][area_value]=1500\
             &account[accountable_attributes][area_unit]=sqft",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let year: i32 = sqlx::query_scalar(
        "SELECT p.year_built FROM properties p JOIN accounts a ON a.accountable_id = p.id \
          WHERE a.id = $1",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(year, 2001);
}

#[tokio::test]
async fn updating_the_balance_records_a_reconciliation_for_today() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/balances"),
            "account[balance]=300000.00",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
    let anchors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND v.kind = 'reconciliation'",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(anchors, 1);
}

#[tokio::test]
async fn the_address_form_posts_address_fields() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let response = app.get(&format!("/properties/{id}/address")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(r#"name="address[line1]""#), "{html}");
    assert!(html.contains(r#"name="address[locality]""#), "{html}");
}

#[tokio::test]
async fn updating_the_address_stores_it_for_the_property() {
    let app = SignedIn::new().await;
    let id = create_property(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/address"),
            "address[line1]=1+Main+St&address[locality]=Springfield",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let stored: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT line1, locality FROM addresses \
          WHERE addressable_type = 'Property' AND addressable_id = $1",
    )
    .bind(accountable_id(&app, id).await)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(
        stored,
        (
            Some("1 Main St".to_string()),
            Some("Springfield".to_string())
        )
    );
}
