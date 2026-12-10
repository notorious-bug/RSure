//! Sure's `properties_controller_test` for the messages of the property updates: an active
//! property's overview, balances and address screens answer with their notice inline on the page,
//! and a draft's wizard steps redirect with no notice.

mod common;

use axum::http::{Method, StatusCode, header};
use common::{SignedIn, active_property, body, location};
use uuid::Uuid;

const ACTIVE: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

/// Creates a draft property through the create route, which goes to its balances step.
async fn create_draft(app: &SignedIn) -> Uuid {
    let response = app
        .send(
            Method::POST,
            "/properties",
            "account[name]=Land&account[currency]=EUR&account[subtype]=plot",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
        .strip_prefix("/properties/")
        .and_then(|rest| rest.strip_suffix("/balances"))
        .expect("the create of a draft redirects to its balances step")
        .parse()
        .unwrap()
}

/// Whether the response sets the flash cookie, which carries a notice to the next page.
fn sets_flash(response: &axum::response::Response) -> bool {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .any(|cookie| {
            cookie
                .to_str()
                .unwrap_or_default()
                .starts_with("_rsure_flash=")
        })
}

#[tokio::test]
async fn updates_property_overview() {
    let app = SignedIn::new().await;
    let active = active_property(&app, ACTIVE).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{active}"),
            "account[name]=Updated+Cabin",
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!sets_flash(&response));
    let html = body(response).await;
    assert!(
        html.contains("Property details updated successfully."),
        "{html}"
    );

    let draft = create_draft(&app).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{draft}"),
            "account[name]=Updated+Land",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/properties/{draft}/balances"));
    assert!(!sets_flash(&response));
}

#[tokio::test]
async fn updates_property_overview_refuses_a_blank_name_with_sures_message() {
    let app = SignedIn::new().await;
    let active = active_property(&app, ACTIVE).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{active}"),
            "account[name]=",
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        html.contains("Unable to update property details."),
        "{html}"
    );
}

#[tokio::test]
async fn updates_balances_tab() {
    let app = SignedIn::new().await;
    let active = active_property(&app, ACTIVE).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{active}/balances"),
            "account[balance]=300000.00",
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!sets_flash(&response));
    let html = body(response).await;
    assert!(html.contains("Balance updated successfully."), "{html}");

    let draft = create_draft(&app).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{draft}/balances"),
            "account[balance]=300000.00&account[purchase_date]=2025-01-15",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/properties/{draft}/address"));
    assert!(!sets_flash(&response));
}

#[tokio::test]
async fn updates_address_tab() {
    let app = SignedIn::new().await;
    let active = active_property(&app, ACTIVE).await;
    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{active}/address"),
            "address[line1]=2+Main+St&address[locality]=Springfield",
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!sets_flash(&response));
    let html = body(response).await;
    assert!(html.contains("Address updated successfully."), "{html}");
}
