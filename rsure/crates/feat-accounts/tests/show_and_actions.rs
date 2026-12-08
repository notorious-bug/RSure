//! The account page and the actions on it: exclude from reports, disable, sync.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};
use kernel::hooks::{AccountTab, Hooks};
use kernel::models::AccountableType;
use kernel::test_support::identify;
use uuid::Uuid;

fn depository_path() -> String {
    format!("/accounts/{}", identify("depository"))
}

#[tokio::test]
async fn the_account_page_shows_its_name_and_balance() {
    let app = SignedIn::new().await;

    let response = app.get(&depository_path()).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("Checking Account"), "{html}");
    assert!(html.contains("$5,000.00"), "{html}");
}

#[tokio::test]
async fn an_unknown_account_is_not_found() {
    let app = SignedIn::new().await;

    let response = app.get(&format!("/accounts/{}", Uuid::from_u128(7))).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

fn ledger_and_other_tabs(hooks: &mut Hooks) {
    hooks.add_account_tab(
        &[AccountableType::Depository],
        AccountTab::new("ledger", "accounts.show.tabs.activity", 1, |_s, _c| async {
            Ok("<p>ledger body</p>".to_string())
        }),
    );
    hooks.add_account_tab(
        &[AccountableType::Depository],
        AccountTab::new("other", "accounts.show.tabs.activity", 2, |_s, _c| async {
            Ok("<p>other body</p>".to_string())
        }),
    );
}

#[tokio::test]
async fn the_page_lists_the_tabs_other_crates_register_for_its_type() {
    let app = SignedIn::with_hooks(ledger_and_other_tabs).await;

    let html = body(app.get(&depository_path()).await).await;

    assert!(
        html.contains(&format!("href=\"{}?tab=ledger\"", depository_path())),
        "{html}"
    );
    assert!(
        html.contains(&format!("href=\"{}?tab=other\"", depository_path())),
        "{html}"
    );
}

#[tokio::test]
async fn the_first_tab_renders_when_none_is_asked_for() {
    let app = SignedIn::with_hooks(ledger_and_other_tabs).await;

    let html = body(app.get(&depository_path()).await).await;

    assert!(html.contains("ledger body"), "{html}");
    assert!(!html.contains("other body"), "{html}");
}

#[tokio::test]
async fn the_tab_named_in_the_query_renders() {
    let app = SignedIn::with_hooks(ledger_and_other_tabs).await;

    let html = body(app.get(&format!("{}?tab=other", depository_path())).await).await;

    assert!(html.contains("other body"), "{html}");
    assert!(!html.contains("ledger body"), "{html}");
}

#[tokio::test]
async fn excluding_an_account_from_reports_flips_its_menu_entry_and_redirects_to_the_list() {
    let app = SignedIn::new().await;
    let path = format!("{}/toggle_exclude_from_reports", depository_path());

    let response = app.send(Method::PATCH, &path, "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    let html = body(app.get(&depository_path()).await).await;
    assert!(html.contains("Include in reports"), "{html}");
}

#[tokio::test]
async fn a_disabled_account_drops_out_of_the_sidebar_and_enabling_it_brings_it_back() {
    let app = SignedIn::with_hooks(feat_accounts::register_hooks).await;
    assert!(app.sidebar().await.contains("Checking Account"));

    let path = format!("{}/toggle_active", depository_path());
    let response = app.send(Method::PATCH, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!app.sidebar().await.contains("Checking Account"));

    app.send(Method::PATCH, &path, "").await;
    assert!(app.sidebar().await.contains("Checking Account"));
}

async fn pending_syncs(app: &SignedIn) -> i64 {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1 \
           AND status = 'pending'",
    )
    .bind(identify("depository"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    count
}

#[tokio::test]
async fn syncing_an_account_requests_a_sync_and_returns_to_its_page() {
    let app = SignedIn::new().await;
    let path = format!("/accounts/{}/sync", identify("depository"));

    let response = app.send(Method::POST, &path, "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), depository_path());
    assert!(pending_syncs(&app).await >= 1);
}

#[tokio::test]
async fn an_action_without_the_authenticity_token_is_refused() {
    let app = SignedIn::new().await;
    let path = format!("{}/toggle_exclude_from_reports", depository_path());

    let response = app.send_without_token(Method::PATCH, &path).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
