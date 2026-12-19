//! Port of the WS-10 deferrals that render through the account page (`accounts#show`): the holdings
//! tab and the investment account's chart and tooltip, as Sure's `test/controllers/accounts_controller_test.rb`
//! tests them. The page is feat-accounts'; this crate's tab is mounted through `register_hooks`.
//!
//! The investment value tooltip and the negative-positions status are rendered by feat-accounts; they
//! are tested here because this crate's holdings tab is mounted on the same page, and the trades that
//! make a position negative are this crate's.

mod common;
mod web_support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Duration, Utc};
use common::{create_trade, days_ago};
use feat_investments::engine::materializer::{self, Strategy};
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::hooks::Hooks;
use kernel::models::Session;
use kernel::test_support::{self, TestDb};
use rust_decimal::Decimal;
use tower::ServiceExt;
use uuid::Uuid;
use web_support::{body, contains_text, count, has_text, label, status, today};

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

/// `entries.create!(entryable: Transaction.new)` on the account: a plain transaction entry.
async fn create_transaction_entry(
    db: &TestDb,
    account: Uuid,
    name: &str,
    date: chrono::NaiveDate,
    amount: i64,
) {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(&**db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', 'Transaction', $5, now(), now())",
    )
    .bind(account)
    .bind(name)
    .bind(date)
    .bind(rust_decimal::Decimal::from(amount))
    .bind(transaction_id)
    .execute(&**db)
    .await
    .unwrap();
}

/// Sure: test/controllers/accounts_controller_test.rb: "renders investment account with gains chart view"
#[tokio::test]
async fn renders_investment_account_with_gains_chart_view() {
    let page = AccountPage::new().await;

    let response = page
        .get(&format!(
            "/accounts/{}?chart_view=gains",
            label("investment")
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(count(&html, "option[value=gains][selected]") >= 1);
    assert!(has_text(
        &html,
        "p",
        &ui::i18n::t("UI.account.chart.title.total_gains")
    ));
}

/// Sure: test/controllers/accounts_controller_test.rb: "show omits the scheduled projection from the investment value tooltip without scheduled entries"
#[tokio::test]
async fn show_omits_the_scheduled_projection_from_the_investment_value_tooltip_without_scheduled_entries()
 {
    let page = AccountPage::new().await;

    let response = page
        .get(&format!("/accounts/{}", label("investment")))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let projected = ui::i18n::t("investments.value_tooltip.projected");
    assert_eq!(count_with_text(&html, "[role='tooltip']", &projected), 0);
}

/// Sure: test/controllers/accounts_controller_test.rb: "show adds the scheduled projection to the investment value tooltip"
#[tokio::test]
async fn show_adds_the_scheduled_projection_to_the_investment_value_tooltip() {
    let page = AccountPage::new().await;
    create_transaction_entry(
        &page.db,
        label("investment"),
        "Scheduled deposit",
        today() + Duration::days(3),
        200,
    )
    .await;

    let response = page
        .get(&format!("/accounts/{}", label("investment")))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let projected = ui::i18n::t("investments.value_tooltip.projected");
    assert!(count_with_text(&html, "[role='tooltip']", &projected) >= 1);
}

/// Sure: test/controllers/accounts_controller_test.rb: "show lists positions that went below zero in the account status"
#[tokio::test]
async fn show_lists_positions_that_went_below_zero_in_the_account_status() {
    let page = AccountPage::new().await;
    let investment = label("investment");
    // An import that records a sale without its purchase, as a provider or CSV can.
    create_trade(
        &page.db,
        investment,
        label("msft"),
        Decimal::from(-3),
        days_ago(3),
        Decimal::from(400),
    )
    .await;
    materializer::materialize_holdings(&page.db, investment, Strategy::Forward, today(), None)
        .await
        .unwrap();

    let response = page.get(&format!("/accounts/{investment}")).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(contains_text(
        &html,
        "[data-testid='account-health-status']",
        "Microsoft (MSFT): below zero from"
    ));
}

/// The elements matching `selector` whose text contains `text`.
fn count_with_text(html: &str, selector: &str, text: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .filter(|element| element.text().collect::<String>().contains(text))
        .count()
}

/// Sure: test/controllers/accounts_controller_test.rb: "activity pagination keeps activity tab when loaded from holdings tab"
#[tokio::test]
async fn activity_pagination_keeps_activity_tab_when_loaded_from_holdings_tab() {
    let page = AccountPage::new().await;
    let investment = label("investment");

    for i in 0..11 {
        create_transaction_entry(
            &page.db,
            investment,
            &format!("Test investment activity {i}"),
            today() - Duration::days(i),
            10 + i,
        )
        .await;
    }

    let response = page
        .get(&format!("/accounts/{investment}?tab=holdings"))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(count(&html, "a[href*='page=2'][href*='tab=activity']") >= 1);
    assert_eq!(count(&html, "a[href*='page=2'][href*='tab=holdings']"), 0);
}
