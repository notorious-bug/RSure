//! `GET /transactions/new` and `POST /transactions`: the form, the create, and the 422 re-render.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;

/// The form fields for a valid lunch on the checking account, already URL-encoded.
fn lunch(account: &str) -> String {
    format!(
        "entry%5Bname%5D=Lunch&entry%5Bdate%5D=2026-03-10&entry%5Bamount%5D=12.50\
         &entry%5Bcurrency%5D=USD&entry%5Bnature%5D=outflow&entry%5Baccount_id%5D={account}\
         &entry%5Bexcluded%5D=0"
    )
}

fn checking() -> String {
    identify("depository").to_string()
}

async fn stored_amount(app: &SignedIn, name: &str) -> Option<Decimal> {
    sqlx::query_scalar("SELECT amount FROM entries WHERE name = $1")
        .bind(name)
        .fetch_optional(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_new_form_offers_the_family_accounts_and_a_csrf_token() {
    let app = SignedIn::new().await;

    let response = app.get("/transactions/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("name=\"entry[name]\""), "{html}");
    assert!(html.contains("name=\"authenticity_token\""), "{html}");
    assert!(html.contains("Checking Account"), "{html}");
    for (field, controller) in [
        ("category_id", "category-select"),
        ("merchant_id", "merchant-select"),
    ] {
        assert!(html.contains(&format!("data-controller=\"{controller}\"")));
        assert!(html.contains(&format!("name=\"entry[entryable_attributes][{field}]\"")));
    }
    assert!(html.contains("name=\"entry[entryable_attributes][tag_ids][]\""));
}

#[tokio::test]
async fn a_valid_outflow_is_created_and_redirects_to_its_account() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/transactions", &lunch(&checking()))
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/accounts/{}", identify("depository"))
    );
    assert_eq!(
        stored_amount(&app, "Lunch").await,
        Some(Decimal::from_str("12.50").unwrap())
    );
}

#[tokio::test]
async fn transaction_form_can_save_and_clear_tags() {
    let app = SignedIn::new().await;
    let tag = identify("one");
    let form = lunch(&checking());
    let field = "entry%5Bentryable_attributes%5D%5Btag_ids%5D%5B%5D";
    let response = app
        .send(
            Method::POST,
            "/transactions",
            &format!("{form}&{field}={tag}"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let (entry, transaction): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT id, entryable_id FROM entries WHERE name = 'Lunch'")
            .fetch_one(&*app.db)
            .await
            .unwrap();
    let stored_tags =
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1";
    let tags: Vec<uuid::Uuid> = sqlx::query_scalar(stored_tags)
        .bind(transaction)
        .fetch_all(&*app.db)
        .await
        .unwrap();
    assert_eq!(tags, [tag]);

    let response = app
        .send(
            Method::PATCH,
            &format!("/transactions/{entry}"),
            &format!("{form}&{field}="),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let tags: Vec<uuid::Uuid> = sqlx::query_scalar(stored_tags)
        .bind(transaction)
        .fetch_all(&*app.db)
        .await
        .unwrap();
    assert!(tags.is_empty());
}

#[tokio::test]
async fn an_inflow_is_stored_negative() {
    let app = SignedIn::new().await;
    let fields =
        lunch(&checking()).replace("entry%5Bnature%5D=outflow", "entry%5Bnature%5D=inflow");

    app.send(Method::POST, "/transactions", &fields).await;

    assert_eq!(
        stored_amount(&app, "Lunch").await,
        Some(Decimal::from_str("-12.50").unwrap())
    );
}

#[tokio::test]
async fn a_blank_name_and_date_re_render_the_form_with_422() {
    let app = SignedIn::new().await;
    let fields = lunch(&checking())
        .replace("entry%5Bname%5D=Lunch", "entry%5Bname%5D=")
        .replace("entry%5Bdate%5D=2026-03-10", "entry%5Bdate%5D=");

    let response = app.send(Method::POST, "/transactions", &fields).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains("be blank"), "{html}");
    assert!(html.contains("name=\"entry[name]\""), "{html}");
    assert_eq!(stored_amount(&app, "Lunch").await, None);
}

#[tokio::test]
async fn an_account_outside_the_family_is_rejected_with_422() {
    let app = SignedIn::new().await;
    let unknown = identify("no_such_account").to_string();

    let response = app
        .send(Method::POST, "/transactions", &lunch(&unknown))
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stored_amount(&app, "Lunch").await, None);
}

#[tokio::test]
async fn name_suggestions_return_matching_history_as_combobox_options() {
    let app = SignedIn::new().await;
    app.send(Method::POST, "/transactions", &lunch(&checking()))
        .await;
    let response = app
        .get("/transactions/name_suggestions?q=lun&for_id=entry_name")
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[axum::http::header::CONTENT_TYPE],
        "text/vnd.turbo-stream.html"
    );
    let html = body(response).await;
    assert!(html.contains("target=\"entry_name__hw_combobox_pagination__wrapper\""));
    assert!(html.contains("data-value=\"Lunch\""));
    assert!(!html.contains("data-value=\"Starbucks\""));
}

#[tokio::test]
async fn the_excluded_checkbox_is_saved() {
    let app = SignedIn::new().await;
    let fields = lunch(&checking()).replace("entry%5Bexcluded%5D=0", "entry%5Bexcluded%5D=1");

    app.send(Method::POST, "/transactions", &fields).await;

    let excluded: bool = sqlx::query_scalar("SELECT excluded FROM entries WHERE name = 'Lunch'")
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert!(excluded);
}

#[tokio::test]
async fn a_created_transaction_appears_on_the_list() {
    let app = SignedIn::new().await;
    app.send(Method::POST, "/transactions", &lunch(&checking()))
        .await;

    let html = body(app.get("/transactions").await).await;

    assert!(html.contains("Lunch"), "{html}");
}

#[tokio::test]
async fn a_successful_create_sets_the_created_flash() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/transactions", &lunch(&checking()))
        .await;

    let flash: Vec<String> = response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect();
    assert!(
        flash
            .iter()
            .any(|cookie| cookie.starts_with("_rsure_flash=")),
        "{flash:?}"
    );
}

#[tokio::test]
async fn a_failed_create_sets_no_flash() {
    let app = SignedIn::new().await;
    let fields = lunch(&checking()).replace("entry%5Bname%5D=Lunch", "entry%5Bname%5D=");

    let response = app.send(Method::POST, "/transactions", &fields).await;

    assert!(
        response
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap().starts_with("_rsure_flash=")),
    );
}
