//! Sure's `depositories_controller_test` for the Turbo answers of the account forms: an edit saved
//! through Turbo returns to the page it was opened on, a failed one re-renders the form, and the
//! edit form submits through Turbo while the new-account form posts the page. Also the manual half
//! of the category matcher toggle, which a manual account never offers.

mod common;

use axum::http::{Method, StatusCode, header};
use common::{SignedIn, body};
use kernel::test_support::identify;
use scraper::{Html, Selector};
use uuid::Uuid;

const TURBO: &str = "text/vnd.turbo-stream.html";

/// The account id of the named account in the fixture family.
async fn account_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE name = $1 AND family_id = $2")
        .bind(name)
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// The `data-turbo` attribute of the form posting to `action`, which the page must render.
fn form_data_turbo(html: &str, action: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let selector = Selector::parse(&format!("form[action='{action}']")).unwrap();
    let form = doc
        .select(&selector)
        .next()
        .unwrap_or_else(|| panic!("no form posts to {action}"));
    form.value().attr("data-turbo").map(str::to_string)
}

async fn stored_name(app: &SignedIn, id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_edit_saved_through_turbo_returns_to_the_page_it_was_opened_on_with_a_refresh() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Checking Account").await;
    let referer = format!("http://rsure.test/accounts/{id}?tab=activity");

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Renamed&account[accountable_type]=Depository",
            &[
                (header::ACCEPT, TURBO),
                (header::HOST, "rsure.test"),
                (header::REFERER, referer.as_str()),
            ],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    assert!(
        text.contains(&format!(
            "<turbo-stream action=\"redirect\" target=\"{referer}\"></turbo-stream>"
        )),
        "{text}"
    );
    assert_eq!(stored_name(&app, id).await, "Renamed");
    // The flash the redirect carries is the update notice, shown on the next full page. Sure names
    // the type by its class name humanized ("Depository"), not its display label ("Cash").
    let shown = body(app.get(&format!("/accounts/{id}")).await).await;
    assert!(shown.contains("Depository account updated"), "{shown}");
}

#[tokio::test]
async fn an_edit_saved_through_turbo_ignores_a_referer_from_another_host() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Checking Account").await;

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Renamed&account[accountable_type]=Depository",
            &[
                (header::ACCEPT, TURBO),
                (header::HOST, "rsure.test"),
                (header::REFERER, "https://evil.example/phish"),
            ],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    assert!(
        text.contains(&format!("target=\"/accounts/{id}\"")),
        "{text}"
    );
    assert!(!text.contains("evil.example"), "{text}");
}

#[tokio::test]
async fn an_edit_that_fails_through_turbo_re_renders_the_form() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Checking Account").await;

    let response = app
        .send_with(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=&account[accountable_type]=Depository",
            &[(header::ACCEPT, "text/vnd.turbo-stream.html, text/html")],
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let text = body(response).await;
    assert_ne!(
        form_data_turbo(&text, &format!("/depositories/{id}")).as_deref(),
        Some("false")
    );
    assert_eq!(stored_name(&app, id).await, "Checking Account");
}

#[tokio::test]
async fn the_edit_form_submits_through_turbo_and_the_new_account_form_posts_the_page() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Checking Account").await;

    let edit = body(app.get(&format!("/depositories/{id}/edit")).await).await;
    assert_ne!(
        form_data_turbo(&edit, &format!("/depositories/{id}")).as_deref(),
        Some("false")
    );

    let new = body(app.get("/depositories/new").await).await;
    assert_eq!(
        form_data_turbo(&new, "/depositories").as_deref(),
        Some("false")
    );
}

/// The manual half of Sure's "edit form renders category matcher toggle only for accounts that
/// support it". The linked half needs a provider-linked account and is deferred by name.
#[tokio::test]
async fn edit_form_does_not_render_the_category_matcher_toggle_for_a_manual_account() {
    let app = SignedIn::new().await;
    let id = account_id(&app, "Checking Account").await;

    let response = app.get(&format!("/depositories/{id}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let doc = Html::parse_document(&body(response).await);
    let toggle = Selector::parse("input[name='account[enable_category_matcher]']").unwrap();
    assert_eq!(doc.select(&toggle).count(), 0);
}
