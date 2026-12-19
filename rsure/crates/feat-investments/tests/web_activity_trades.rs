//! Sure's `test/controllers/accounts_controller_test.rb` cases for the trade rows of the account
//! activity feed. The feed is feat-entries'; a trade's row is this crate's, mounted through the
//! activity-row hook in `register_hooks`. The harness is the one of `web_holdings_tab.rs`.

mod common;
mod web_support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::hooks::Hooks;
use kernel::models::Session;
use kernel::money::Money;
use kernel::test_support::{self, TestDb};
use rust_decimal::Decimal;
use tower::ServiceExt;
use uuid::Uuid;
use web_support::{attr_of, body, count, has_text, label, status};

/// The account page as the app serves it: feat-accounts' routes with every tab this crate and its
/// neighbours register, signed in as the fixture family's admin.
struct AccountPage {
    db: TestDb,
    router: Router,
    cookie: String,
}

impl AccountPage {
    async fn new() -> Self {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let mut hooks = Hooks::default();
        feat_accounts::register_hooks(&mut hooks);
        feat_entries::register_hooks(&mut hooks);
        feat_investments::register_hooks(&mut hooks);
        market_data::provider::override_providers(market_data::provider::Providers::default());
        let state = AppState {
            hooks: Arc::new(hooks),
            ..test_support::app_state(&db)
        };
        let session = Session::create(
            &db,
            label("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .unwrap();
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = set_cookie.split(';').next().unwrap().to_string();
        let router =
            kernel::auth::protect(ui::context::layer(feat_accounts::routes(), &state), &state)
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    kernel::localize::localize,
                ))
                .with_state(state.clone());
        AccountPage { db, router, cookie }
    }

    async fn get(&self, path: &str) -> Response {
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }
}

/// The fixture's trade entry on the investment account: the entry id, the trade id and the stored
/// amount (`entries(:trade)`).
async fn trade_entry(page: &AccountPage) -> (Uuid, Uuid, Decimal) {
    sqlx::query_as(
        "SELECT id, entryable_id, amount FROM entries \
         WHERE account_id = $1 AND entryable_type = 'Trade'",
    )
    .bind(label("investment"))
    .fetch_one(&*page.db)
    .await
    .unwrap()
}

/// Sure: test/controllers/accounts_controller_test.rb: "show delegates whole-row trade clicks to the drawer link"
#[tokio::test]
async fn show_delegates_whole_row_trade_clicks_to_the_drawer_link() {
    let page = AccountPage::new().await;
    let (entry, trade, _) = trade_entry(&page).await;

    let response = page
        .get(&format!("/accounts/{}", label("investment")))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let row = format!("turbo-frame#trade_{trade} [data-controller='clickable-row']");
    assert_eq!(
        attr_of(&html, &row, "data-action"),
        Some("click->clickable-row#open".to_string())
    );
    let drawer_link = format!("turbo-frame#trade_{trade} a[data-clickable-row-target='link']");
    assert_eq!(
        attr_of(&html, &drawer_link, "href"),
        Some(format!("/entries/{entry}"))
    );
}

/// Sure: test/controllers/accounts_controller_test.rb: "account activity marks trade amounts as privacy-sensitive"
#[tokio::test]
async fn account_activity_marks_trade_amounts_as_privacy_sensitive() {
    let page = AccountPage::new().await;
    let (entry, _, amount) = trade_entry(&page).await;
    let expected = Money::try_new(-amount, "USD").unwrap().format();

    let response = page
        .get(&format!("/accounts/{}", label("investment")))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let amount_selector = format!("turbo-frame#entry_{entry} p.privacy-sensitive");
    assert!(has_text(&html, &amount_selector, &expected), "{expected}");
    assert_eq!(count(&html, &amount_selector), 1);
}
