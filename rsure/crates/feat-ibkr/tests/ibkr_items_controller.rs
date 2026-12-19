//! Ported from `test/controllers/ibkr_items_controller_test.rb`: the IBKR connection screens, the
//! Turbo answers of the Providers panel, and the account setup actions.

mod common;
#[path = "common/web_helpers.rs"]
mod web_helpers;

use axum::http::{Method, StatusCode, header};
use feat_ibkr::models::PROVIDER_TYPE;
use kernel::db::Db;
use kernel::test_support::identify;
use provider_core::account_provider::ensure_link;
use uuid::Uuid;
use web_helpers::{SignedIn, body, location};

const TURBO: &str = "text/vnd.turbo-stream.html, text/html, application/xhtml+xml";
const TURBO_ONLY: &str = "text/vnd.turbo-stream.html";

fn configured_item() -> Uuid {
    identify("configured_item")
}

fn main_account() -> Uuid {
    identify("main_account")
}

fn investment() -> Uuid {
    identify("investment")
}

/// The family's `ibkr_items` row count (`@user.family.ibkr_items.count`).
async fn item_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ibkr_items WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn account_provider_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM account_providers")
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn account_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn item_name(app: &SignedIn, id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM ibkr_items WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn item_syncing(app: &SignedIn, id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM syncs WHERE syncable_type = 'IbkrItem' \
           AND syncable_id = $1 AND status IN ('pending', 'syncing'))",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

/// The decrypted credentials of a connection, read through the model.
async fn item_credentials(app: &SignedIn, id: Uuid) -> (String, String) {
    let mut conn = app.db.acquire().await.unwrap();
    let item = feat_ibkr::models::item::find(&mut conn, identify("dylan_family"), id)
        .await
        .unwrap()
        .expect("the connection exists");
    (
        item.query_id.expect("query id").as_str().to_string(),
        item.token.expect("token").as_str().to_string(),
    )
}

/// An investment account of the family with no link, as a manual account the setup can link.
async fn insert_investment_account(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, currency, balance, cash_balance, accountable_type, created_at, updated_at) \
         VALUES ($1, $2, 'USD', 2500, 2500, 'Investment', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

// Redirecting back to Bank sync would collapse the open connection row.
#[tokio::test]
async fn sync_from_the_panel_re_renders_the_panel_in_place() {
    let app = SignedIn::new().await;
    let response = app
        .send_with(
            Method::POST,
            &format!("/ibkr_items/{}/sync?source=panel", configured_item()),
            "",
            &[(header::ACCEPT, TURBO_ONLY)],
        )
        .await;
    let html = body(response).await;

    assert!(
        html.contains(r#"action="replace" target="ibkr-providers-panel""#),
        "{html}"
    );
    assert!(html.contains("Sync started"), "{html}");
    assert!(item_syncing(&app, configured_item()).await);
}

// The Accounts page's Sync button posts here too, without the panel's source.
#[tokio::test]
async fn sync_from_the_accounts_page_goes_back_to_it() {
    let app = SignedIn::new().await;
    let response = app
        .send_with(
            Method::POST,
            &format!("/ibkr_items/{}/sync", configured_item()),
            "",
            &[
                (header::ACCEPT, TURBO),
                (header::HOST, "localhost"),
                (header::REFERER, "http://localhost/accounts"),
            ],
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "http://localhost/accounts");
}

#[tokio::test]
async fn select_existing_account_renders_available_ibkr_accounts() {
    let app = SignedIn::new().await;
    let response = app
        .get(&format!(
            "/ibkr_items/select_existing_account?account_id={}",
            investment()
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(body(response).await.contains("Main IBKR"));
}

#[tokio::test]
async fn create_redirects_to_accounts_on_success() {
    let app = SignedIn::new().await;
    let before = item_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/ibkr_items",
            "ibkr_item[query_id]=QUERYNEW&ibkr_item[token]=TOKENNEW",
        )
        .await;

    assert_eq!(item_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/accounts");
}

#[tokio::test]
async fn update_redirects_to_accounts_on_success() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/ibkr_items/{}", configured_item()),
            "ibkr_item[query_id]=&ibkr_item[token]=",
        )
        .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/accounts");
}

#[tokio::test]
async fn invalid_create_from_the_page_shows_the_error_in_the_panel() {
    let app = SignedIn::new().await;

    let response = app
        .send_with(
            Method::POST,
            "/ibkr_items",
            "ibkr_item[query_id]=&ibkr_item[token]=",
            &[(header::ACCEPT, TURBO_ONLY)],
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(r#"action="replace" target="ibkr-providers-panel""#));
    assert!(html.contains("can&#39;t be blank"), "{html}");
}

#[tokio::test]
async fn update_from_the_page_re_renders_the_panel_in_place_instead_of_leaving_for_accounts() {
    let app = SignedIn::new().await;

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/ibkr_items/{}", configured_item()),
            "ibkr_item[query_id]=&ibkr_item[token]=",
            &[(header::ACCEPT, TURBO_ONLY)],
        )
        .await;
    let html = body(response).await;

    assert!(html.contains(r#"action="replace" target="ibkr-providers-panel""#));
    assert!(html.contains(r#"id="ibkr-providers-panel""#));
}

#[tokio::test]
async fn complete_account_setup_creates_investment_account_and_provider_link() {
    let app = SignedIn::new().await;
    let accounts_before = account_count(&app).await;
    let links_before = account_provider_count(&app).await;

    let response = app
        .send(
            Method::POST,
            &format!("/ibkr_items/{}/complete_account_setup", configured_item()),
            &format!("account_ids[]={}", main_account()),
        )
        .await;

    assert_eq!(account_count(&app).await, accounts_before + 1);
    assert_eq!(account_provider_count(&app).await, links_before + 1);
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/accounts");

    let (accountable_type, subtype, linked): (String, String, bool) = sqlx::query_as(
        "SELECT a.accountable_type, i.subtype, \
           EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
         FROM accounts a JOIN investments i ON i.id = a.accountable_id \
         WHERE a.family_id = $1 ORDER BY a.created_at DESC LIMIT 1",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(accountable_type, "Investment");
    assert_eq!(subtype, "brokerage");
    assert!(linked);
}

#[tokio::test]
async fn link_existing_account_links_manual_investment_account() {
    let app = SignedIn::new().await;
    let links_before = account_provider_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/ibkr_items/link_existing_account",
            &format!(
                "account_id={}&ibkr_account_id={}",
                investment(),
                main_account()
            ),
        )
        .await;

    assert_eq!(account_provider_count(&app).await, links_before + 1);
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/accounts/{}", investment()));
}

#[tokio::test]
async fn link_existing_account_rejects_already_linked_ibkr_account() {
    let app = SignedIn::new().await;
    let original = investment();
    let replacement = insert_investment_account(
        &app.db,
        identify("dylan_family"),
        "Replacement Brokerage Account",
    )
    .await;
    let mut conn = app.db.acquire().await.unwrap();
    ensure_link(
        &mut conn,
        PROVIDER_TYPE,
        main_account(),
        original,
        common::now(),
    )
    .await
    .unwrap();
    drop(conn);
    let links_before = account_provider_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/ibkr_items/link_existing_account",
            &format!(
                "account_id={replacement}&ibkr_account_id={}",
                main_account()
            ),
        )
        .await;

    assert_eq!(account_provider_count(&app).await, links_before);
    assert_eq!(location(&response), format!("/accounts/{replacement}"));
    assert_eq!(
        app.flash().alert.as_deref(),
        Some("This Interactive Brokers account is already linked.")
    );
    let linked_to: Uuid = sqlx::query_scalar(
        "SELECT account_id FROM account_providers WHERE provider_type = 'IbkrAccount' AND provider_id = $1",
    )
    .bind(main_account())
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(linked_to, original);
}

#[tokio::test]
async fn select_accounts_leaves_the_add_account_modal_for_settings_at_the_top_level() {
    let app = SignedIn::new().await;
    sqlx::query("UPDATE ibkr_items SET scheduled_for_deletion = true WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app
        .get_with(
            "/ibkr_items/select_accounts",
            &[(header::HeaderName::from_static("turbo-frame"), "modal")],
        )
        .await;

    // A redirect would be followed inside the frame and the flash lost.
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(r#"<turbo-frame id="modal">"#));
    assert!(html.contains(r#"action="redirect""#));
    assert!(html.contains("/settings/providers"));
    assert_eq!(
        app.flash().alert.as_deref(),
        Some("Interactive Brokers is not configured.")
    );
}

#[tokio::test]
async fn create_adds_a_second_connection_with_a_unique_default_name() {
    let app = SignedIn::new().await;
    let before = item_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/ibkr_items",
            "ibkr_item[query_id]=QUERY2&ibkr_item[token]=TOKEN2",
        )
        .await;

    assert_eq!(item_count(&app).await, before + 1);
    assert_eq!(location(&response), "/accounts");
    let newest: Option<String> = sqlx::query_scalar(
        "SELECT name FROM ibkr_items WHERE family_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(newest.as_deref(), Some("Interactive Brokers 2"));
}

#[tokio::test]
async fn create_keeps_the_connection_name_the_user_typed() {
    let app = SignedIn::new().await;

    app.send(
        Method::POST,
        "/ibkr_items",
        "ibkr_item[name]=IBKR+Ireland&ibkr_item[query_id]=QUERY2&ibkr_item[token]=TOKEN2",
    )
    .await;

    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ibkr_items WHERE family_id = $1 AND name = 'IBKR Ireland')",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert!(exists);
}

#[tokio::test]
async fn update_renames_a_connection_and_keeps_credentials_when_left_blank() {
    let app = SignedIn::new().await;

    app.send(
        Method::PATCH,
        &format!("/ibkr_items/{}", configured_item()),
        "ibkr_item[name]=IBKR+US&ibkr_item[query_id]=&ibkr_item[token]=",
    )
    .await;

    assert_eq!(
        item_name(&app, configured_item()).await.as_deref(),
        Some("IBKR US")
    );
    assert_eq!(
        item_credentials(&app, configured_item()).await,
        ("QUERY123".to_string(), "TOKEN123".to_string())
    );
}

#[tokio::test]
async fn update_with_a_blank_name_keeps_the_current_name() {
    let app = SignedIn::new().await;

    app.send(
        Method::PATCH,
        &format!("/ibkr_items/{}", configured_item()),
        "ibkr_item[name]=&ibkr_item[query_id]=&ibkr_item[token]=",
    )
    .await;

    assert_eq!(
        item_name(&app, configured_item()).await.as_deref(),
        Some("Interactive Brokers")
    );
}

#[tokio::test]
async fn select_accounts_opens_the_connection_given_by_ibkr_item_id() {
    let app = SignedIn::new().await;
    let second = insert_item(&app, "IBKR Ireland", "Q2", "T2").await;

    let response = app
        .get(&format!(
            "/ibkr_items/select_accounts?ibkr_item_id={second}"
        ))
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/ibkr_items/{second}/setup_accounts")
    );
}

#[tokio::test]
async fn select_existing_account_only_lists_accounts_from_the_chosen_connection() {
    let app = SignedIn::new().await;
    let second = insert_item(&app, "IBKR US", "Q2", "T2").await;
    common::insert_ibkr_account(&app.db, second, Some("U7654321"), "US IBKR", "USD").await;

    let response = app
        .get(&format!(
            "/ibkr_items/select_existing_account?account_id={}&ibkr_item_id={second}",
            investment()
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("US IBKR"));
    assert!(!html.contains("Main IBKR"));
}

#[tokio::test]
async fn invalid_create_keeps_the_typed_connection_name_but_never_the_credentials() {
    let app = SignedIn::new().await;

    let response = app
        .send_with(
            Method::POST,
            "/ibkr_items",
            "ibkr_item[name]=IBKR+Ireland&ibkr_item[query_id]=&ibkr_item[token]=SECRET-TOKEN",
            &[(header::ACCEPT, TURBO_ONLY)],
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(html.contains(r#"value="IBKR Ireland""#));
    assert!(!html.contains("SECRET-TOKEN"));
}

#[tokio::test]
async fn select_existing_account_skips_connections_scheduled_for_deletion() {
    let app = SignedIn::new().await;
    sqlx::query("UPDATE ibkr_items SET scheduled_for_deletion = true WHERE id = $1")
        .bind(configured_item())
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app
        .get(&format!(
            "/ibkr_items/select_existing_account?account_id={}",
            investment()
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(!body(response).await.contains("Main IBKR"));
}

/// Inserts a connection for the fixture family with the given credentials and returns its id.
async fn insert_item(app: &SignedIn, name: &str, query: &str, token: &str) -> Uuid {
    use provider_core::encrypted::{DeterministicText, RandomText};
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO ibkr_items (id, family_id, name, status, query_id, token, pending_account_setup, \
           created_at, updated_at) VALUES ($1, $2, $3, 'good', $4, $5, true, now(), now())",
    )
    .bind(id)
    .bind(identify("dylan_family"))
    .bind(name)
    .bind(DeterministicText::new(query))
    .bind(RandomText::new(token))
    .execute(&*app.db)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn a_member_who_is_not_an_admin_cannot_add_a_connection() {
    let app = SignedIn::member().await;
    let before = item_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/ibkr_items",
            "ibkr_item[query_id]=QUERY2&ibkr_item[token]=TOKEN2",
        )
        .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(item_count(&app).await, before);
}

#[tokio::test]
async fn a_member_who_is_not_an_admin_is_sent_home_from_the_providers_page() {
    let app = SignedIn::member().await;

    let response = app.get("/settings/providers").await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/");
}
