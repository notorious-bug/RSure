//! Sure's `depositories_controller_test` for where a create goes back to: the form's `return_to`,
//! the `return_to` the account form page stored, and the open-redirect guard.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use kernel::test_support::identify;
use uuid::Uuid;

/// The account id of the named account in the fixture family.
async fn account_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE name = $1 AND family_id = $2")
        .bind(name)
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

const CHECKING: &str = "account[name]=Return+To+Checking&account[currency]=USD\
     &account[balance]=100&account[accountable_type]=Depository";

#[tokio::test]
async fn create_falls_back_to_the_stored_return_to_when_no_form_param_is_present() {
    let app = SignedIn::new().await;
    // StoreLocation captures the query parameter for the next submit.
    assert_eq!(
        app.get("/accounts/new?return_to=/transactions")
            .await
            .status(),
        StatusCode::OK
    );

    let response = app.send(Method::POST, "/depositories", CHECKING).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
}

#[tokio::test]
async fn create_prefers_the_form_return_to_over_the_session_value() {
    let app = SignedIn::new().await;
    app.get("/accounts/new?return_to=/transactions").await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &format!("{CHECKING}&account[return_to]=/budgets"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/budgets");
}

#[tokio::test]
async fn create_ignores_an_external_return_to() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            "account[name]=Evil+RT+Checking&account[currency]=USD&account[balance]=100\
             &account[accountable_type]=Depository&account[return_to]=https://evil.example/phish",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let created = account_id(&app, "Evil RT Checking").await;
    assert_eq!(location(&response), format!("/accounts/{created}"));
}
