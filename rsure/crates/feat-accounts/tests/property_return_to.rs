//! Sure's `properties_controller_test` for the return_to handling of the setup wizard: a draft
//! property's address step activates it and goes back to the page the wizard was started from.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use uuid::Uuid;

const ADDRESS: &str = "address[line1]=789+Activate+St&address[locality]=New+York\
     &address[region]=NY&address[country]=US&address[postal_code]=10001";

/// A draft property, as the create step leaves it: it goes on to its balances step.
async fn draft_property(app: &SignedIn, name: &str) -> Uuid {
    let response = app
        .send(
            Method::POST,
            "/properties",
            &format!("account[name]={name}&account[currency]=USD"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    location(&response)
        .strip_prefix("/properties/")
        .and_then(|rest| rest.strip_suffix("/balances"))
        .expect("a new property is a draft that goes to its balances step")
        .parse()
        .unwrap()
}

async fn status(app: &SignedIn, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn address_update_on_draft_account_honors_stored_return_to_over_the_account_page() {
    let app = SignedIn::new().await;
    let id = draft_property(&app, "Draft+Property+RT").await;
    // The wizard does not thread return_to as a form param, so the session value is the carrier.
    app.get("/accounts/new?return_to=/transactions").await;

    let response = app
        .send(Method::PATCH, &format!("/properties/{id}/address"), ADDRESS)
        .await;

    assert_eq!(status(&app, id).await, "active");
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
}

#[tokio::test]
async fn address_update_ignores_an_external_stored_return_to() {
    let app = SignedIn::new().await;
    let id = draft_property(&app, "Draft+Property+Evil").await;
    // A hostile ?return_to is rejected when it is stored, so the wizard falls back to the account.
    app.get("/accounts/new?return_to=https://evil.example/phish")
        .await;

    let response = app
        .send(Method::PATCH, &format!("/properties/{id}/address"), ADDRESS)
        .await;

    assert_eq!(status(&app, id).await, "active");
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
}

#[tokio::test]
async fn address_update_tolerates_a_non_string_stored_return_to_without_raising() {
    let app = SignedIn::new().await;
    let id = draft_property(&app, "Draft+Property+Array").await;
    // `?return_to[]=` is an array in Rails; here it is a different key and is not stored at all.
    app.get("/accounts/new?return_to%5B%5D=/transactions").await;

    let response = app
        .send(Method::PATCH, &format!("/properties/{id}/address"), ADDRESS)
        .await;

    assert_eq!(status(&app, id).await, "active");
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
}
