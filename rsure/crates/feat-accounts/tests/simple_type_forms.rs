//! The simple account types' new, create, edit and update routes, as their forms use them.

mod common;

use axum::http::{Method, StatusCode, header};
use common::{SignedIn, body, location};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Sure's `Account` validates the name's presence, and the form shows the full message.
const NAME_BLANK: &str = "Name can&#39;t be blank";

/// The fields of a depository form, as the browser posts them (without the token).
fn depository_fields(name: &str, balance: &str) -> String {
    format!(
        "account[name]={name}&account[balance]={balance}&account[currency]=USD\
         &account[opening_balance_date]=2025-01-15&account[accountable_attributes][subtype]=savings"
    )
}

async fn account_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM accounts WHERE family_id = $1")
        .bind(common::family_id())
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn account_name(app: &SignedIn, id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// Whether the response leaves the flash cookie for the next page.
fn sets_flash(response: &axum::response::Response) -> bool {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .any(|value| {
            value
                .to_str()
                .unwrap_or_default()
                .starts_with("_rsure_flash=")
        })
}

#[tokio::test]
async fn the_new_depository_form_posts_to_the_create_route() {
    let app = SignedIn::new().await;

    let response = app.get("/depositories/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(r#"action="/depositories""#), "{html}");
    assert!(html.contains(r#"name="account[name]""#), "{html}");
    assert!(
        html.contains(r#"name="account[accountable_attributes][subtype]""#),
        "{html}"
    );
}

#[tokio::test]
async fn the_edit_form_patches_the_account() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app.get(&format!("/depositories/{id}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(&format!(r#"action="/depositories/{id}""#)),
        "{html}"
    );
    assert!(html.contains(r#"name="_method" value="patch""#), "{html}");
}

#[tokio::test]
async fn editing_an_account_the_family_does_not_own_is_not_found() {
    let app = SignedIn::new().await;

    let response = app
        .get(&format!("/depositories/{}/edit", Uuid::new_v4()))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn creating_a_depository_redirects_and_flashes_the_notice() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &depository_fields("Rainy day", "1500.00"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(location(&response).starts_with("/accounts/"));
    assert!(
        sets_flash(&response),
        "the create leaves a flash for the account page"
    );
}

#[tokio::test]
async fn a_create_with_a_blank_name_redraws_the_form_with_422() {
    let app = SignedIn::new().await;
    let before = account_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &depository_fields("", "1500.00"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(NAME_BLANK), "{html}");
    assert!(html.contains(r#"name="account[name]""#), "{html}");
    assert_eq!(account_count(&app).await, before);
}

#[tokio::test]
async fn a_create_with_a_blank_balance_names_the_balance_as_blank() {
    let app = SignedIn::new().await;
    let before = account_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &depository_fields("Rainy day", ""),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("Balance can&#39;t be blank"), "{html}");
    assert_eq!(account_count(&app).await, before);
}

#[tokio::test]
async fn a_create_with_a_non_numeric_balance_saves_it_as_zero() {
    // Sure validates only the balance's presence on create: "abc" reads as 0 with String#to_d.
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            &depository_fields("Rainy day", "abc"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(balance_of_named(&app, "Rainy day").await, Decimal::ZERO);
}

#[tokio::test]
async fn an_update_with_a_blank_balance_keeps_the_current_balance() {
    // Sure's update assigns the balance only when it is present, so a blank one changes nothing.
    let app = SignedIn::new().await;
    let id = identify("depository");
    let before = balance_of(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Renamed&account[balance]=",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(account_name(&app, id).await, "Renamed");
    assert_eq!(balance_of(&app, id).await, before);
}

async fn balance_of(app: &SignedIn, id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn balance_of_named(app: &SignedIn, name: &str) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE family_id = $1 AND name = $2")
        .bind(common::family_id())
        .bind(name)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn updating_a_depository_renames_it_and_redirects_with_a_flash() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app
        .send(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Renamed&account[balance]=1500.00",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
    assert!(sets_flash(&response));
    assert_eq!(account_name(&app, id).await, "Renamed");
}

#[tokio::test]
async fn updating_a_changed_balance_records_a_reconciliation() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app
        .send(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Checking&account[balance]=9876.54",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let anchors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN valuations v ON v.id = e.entryable_id \
          WHERE e.account_id = $1 AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation' \
            AND e.amount = 9876.54",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(anchors, 1);
}

#[tokio::test]
async fn the_account_type_select_is_labelled_from_the_locale() {
    let app = SignedIn::new().await;

    let response = app.get("/depositories/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    // Sure's depository select is labelled with the model's attribute name. The label is tied to
    // the select by id, which this form builder names after the nested attribute.
    assert!(
        html.contains(r#"for="account[accountable_attributes]_subtype">Account type</label>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"id="account[accountable_attributes]_subtype""#),
        "{html}"
    );
}

#[tokio::test]
async fn an_update_with_a_blank_name_redraws_the_edit_form_with_422() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let before = account_name(&app, id).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=&account[balance]=1500.00",
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(NAME_BLANK), "{html}");
    assert_eq!(account_name(&app, id).await, before);
}
