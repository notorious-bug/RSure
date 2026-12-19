//! The market data and sync parts of the Hosting settings page (`/settings/hosting`).
//!
//! Ported from `test/controllers/settings/hostings_controller_test.rb`. Skipped groups, with the
//! reason for each:
//! - AI, LLM, OpenAI, Anthropic, Jev, external assistant and categorization tests: the page does not
//!   render those panels, and their settings are out of scope for WS-30.
//! - Provider API key, provider selection and securities provider tests (Twelve Data, Tiingo, EODHD,
//!   Alpha Vantage, T-Invest, Mansa, property valuation keys, offline marking): this page does not
//!   render or save them in RSure.
//! - Web push, brand logo, invite code, demo refresh and onboarding tests: panels not rendered here.
//! - Clear cache and page cache tests: the danger zone has no clear-cache button, and the page cache
//!   rows are not rendered because RSure has no page cache to report on.
//! - Super admin and family admin authorization tests: RSure is single-user, so any signed-in user may
//!   save and reset, and the self-hosting guard does not exist.
//! - Market data cron job tests and the debug log on a failed schedule sync: the scheduler reads these
//!   settings on each tick in RSure, so saving them creates no job.
//! - `plaid_transactions_refresh_mode` tests: a Plaid setting.

use std::sync::Mutex;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::models::{Session, Settings};
use kernel::test_support::{self, TestDb, identify};
use market_data::jobs::ResetEnqueue;
use market_data::web::hosting::reset_flash;
use serde_json::json;
use tower::ServiceExt;

const HOSTING_PATH: &str = "/settings/hosting";
const RESET_PATH: &str = "/settings/hosting/reset_market_data";

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// A browser signed in as `users(:family_admin)` on a fresh database with Sure's fixtures. Its session
/// cookie, CSRF token and flash cookie travel with every request, as a browser's cookie jar would.
struct SignedIn {
    db: TestDb,
    router: Router,
    cookie: String,
    token: String,
    flash: Mutex<Option<String>>,
}

impl SignedIn {
    async fn admin() -> Self {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.expect("fixtures load");
        let state = test_support::app_state(&db);
        let session = Session::create(
            &db,
            identify("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .expect("session created");
        let set_cookie = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id))
            .into_response();
        let cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header")
            .split(';')
            .next()
            .unwrap_or_default()
            .to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        let router =
            kernel::auth::protect(ui::context::layer(market_data::routes(), &state), &state)
                .with_state(state);
        SignedIn {
            db,
            router,
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }

    fn cookie_header(&self) -> String {
        match self.flash.lock().expect("flash lock").as_deref() {
            Some(flash) => format!("{}; {flash}", self.cookie),
            None => self.cookie.clone(),
        }
    }

    fn remember_flash(&self, response: &Response) {
        for value in response.headers().get_all(header::SET_COOKIE) {
            let Ok(value) = value.to_str() else { continue };
            if !value.starts_with(FLASH_COOKIE) {
                continue;
            }
            let pair = value.split(';').next().unwrap_or_default();
            let cleared = pair == FLASH_COOKIE;
            *self.flash.lock().expect("flash lock") = (!cleared).then(|| pair.to_string());
        }
    }

    async fn run(&self, request: Request<Body>) -> Response {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        self.remember_flash(&response);
        response
    }

    async fn get(&self, path: &str) -> Response {
        self.run(
            Request::get(path)
                .header(header::COOKIE, self.cookie_header())
                .body(Body::empty())
                .expect("request built"),
        )
        .await
    }

    /// Sends `method` with URL-encoded `form` pairs and the authenticity token, as a browser form does.
    async fn send(&self, method: Method, path: &str, form: &str) -> Response {
        let body = if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        };
        self.run(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, self.cookie_header())
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .expect("request built"),
        )
        .await
    }
}

/// The response body as text.
async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body read");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

/// The `Location` header of a redirect.
fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .expect("location header")
        .to_string()
}

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
fn count(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document.select(&selector).count()
}

/// The HTML from `start` up to (not including) `end`, for pinning one section in a snapshot.
fn section_between(html: &str, start: &str, end: &str) -> String {
    let from = html.find(start).expect("section start present");
    let to = html[from..].find(end).map_or(html.len(), |at| from + at);
    html[from..to].to_string()
}

/// Masks the CSRF token, which changes with each session.
fn mask_token(html: &str) -> String {
    let marker = "name=\"authenticity_token\" value=\"";
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(marker) {
        let value_start = at + marker.len();
        out.push_str(&rest[..value_start]);
        out.push_str("TOKEN");
        rest = &rest[value_start..];
        rest = rest.find('"').map_or("", |end| &rest[end..]);
    }
    out.push_str(rest);
    out
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "should get edit when self hosting is enabled"
#[tokio::test]
async fn should_get_edit_when_self_hosting_is_enabled() {
    let browser = SignedIn::admin().await;

    let response = browser.get(HOSTING_PATH).await;

    assert_eq!(response.status(), StatusCode::OK);
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "only super admins see the market data reset"
/// (RSure is single-user, so the reset is offered to the one signed-in user.)
#[tokio::test]
async fn the_market_data_reset_is_offered_to_the_signed_in_user() {
    let browser = SignedIn::admin().await;

    let html = body(browser.get(HOSTING_PATH).await).await;

    assert_eq!(count(&html, &format!("form[action='{RESET_PATH}']")), 1);
    assert_eq!(
        count(
            &html,
            "input[type=checkbox][name='setting[market_data_sync_enabled]']"
        ),
        1
    );
    assert_eq!(
        count(&html, "input[name='setting[market_data_sync_time]']"),
        1
    );
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "can update market data sync settings when self hosting is enabled"
#[tokio::test]
async fn can_update_market_data_sync_settings() {
    let browser = SignedIn::admin().await;

    let response = browser
        .send(
            Method::PATCH,
            HOSTING_PATH,
            "setting[market_data_sync_enabled]=1&setting[market_data_sync_time]=18%3A30",
        )
        .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), HOSTING_PATH);
    assert!(
        Settings::market_data_sync_enabled(&browser.db)
            .await
            .unwrap()
    );
    assert_eq!(
        Settings::market_data_sync_time(&browser.db).await.unwrap(),
        "18:30"
    );
    assert_eq!(
        Settings::market_data_sync_timezone(&browser.db)
            .await
            .unwrap(),
        "UTC"
    );
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "rejects an invalid market data sync time"
#[tokio::test]
async fn rejects_an_invalid_market_data_sync_time() {
    let browser = SignedIn::admin().await;
    let original = Settings::market_data_sync_time(&browser.db).await.unwrap();

    let response = browser
        .send(
            Method::PATCH,
            HOSTING_PATH,
            "setting[market_data_sync_time]=not-a-time",
        )
        .await;

    assert_eq!(location(&response), HOSTING_PATH);
    assert_eq!(
        Settings::market_data_sync_time(&browser.db).await.unwrap(),
        original
    );
    let page = body(browser.get(HOSTING_PATH).await).await;
    assert!(
        page.contains("Invalid sync time format"),
        "the alert shows on the next page"
    );
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "still applies market_data_sync_enabled when market_data_sync_time in the same request is invalid"
#[tokio::test]
async fn still_applies_market_data_sync_enabled_when_the_time_in_the_same_request_is_invalid() {
    let browser = SignedIn::admin().await;
    Settings::set(&browser.db, "market_data_sync_enabled", json!(false))
        .await
        .unwrap();

    let response = browser
        .send(
            Method::PATCH,
            HOSTING_PATH,
            "setting[market_data_sync_enabled]=1&setting[market_data_sync_time]=not-a-time",
        )
        .await;

    assert_eq!(location(&response), HOSTING_PATH);
    assert!(
        Settings::market_data_sync_enabled(&browser.db)
            .await
            .unwrap()
    );
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "super admin can reset market data for the whole instance"
#[tokio::test]
async fn can_reset_market_data() {
    let browser = SignedIn::admin().await;

    let response = browser.send(Method::DELETE, RESET_PATH, "").await;

    assert_eq!(location(&response), HOSTING_PATH);
    let page = body(browser.get(HOSTING_PATH).await).await;
    assert!(
        page.contains("Market data reset queued."),
        "the queued notice shows on the next page"
    );
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "a second market data reset is not queued while one is pending"
/// (The queue is task I's. This checks the notice the page shows for that outcome.)
#[test]
fn a_second_market_data_reset_says_it_is_already_queued() {
    let flash = reset_flash(ResetEnqueue::AlreadyQueued);

    assert_eq!(
        flash.notice.as_deref(),
        Some("A market data reset is already queued or running.")
    );
    assert_eq!(flash.alert, None);
}

/// Sure: test/controllers/settings/hostings_controller_test.rb: "a market data reset that cannot be queued says so"
/// (The queue is task I's. This checks the alert the page shows for that outcome.)
#[test]
fn a_market_data_reset_that_cannot_be_queued_says_so() {
    let flash = reset_flash(ResetEnqueue::Failed);

    assert_eq!(
        flash.alert.as_deref(),
        Some("The market data reset could not be queued. Nothing was deleted; please try again.")
    );
    assert_eq!(flash.notice, None);
}

/// RSure-only (no Sure test): the auto sync toggle and time save as Sure's `update` does. The duplicate
/// `auto_sync_enabled` keys mimic the hidden "0" and checkbox "1" a toggle submits; the last one wins.
#[tokio::test]
async fn can_update_auto_sync_settings() {
    let browser = SignedIn::admin().await;

    let response = browser
        .send(
            Method::PATCH,
            HOSTING_PATH,
            "setting[auto_sync_enabled]=0&setting[auto_sync_enabled]=1&setting[auto_sync_time]=03%3A15",
        )
        .await;

    assert_eq!(location(&response), HOSTING_PATH);
    assert!(Settings::auto_sync_enabled(&browser.db).await.unwrap());
    assert_eq!(
        Settings::auto_sync_time(&browser.db).await.unwrap(),
        "03:15"
    );
    assert_eq!(
        Settings::auto_sync_timezone(&browser.db).await.unwrap(),
        "UTC"
    );
}

/// RSure-only: `Setting.valid_auto_sync_time?` rejects out-of-range and malformed times, and leaves the
/// stored time alone.
#[tokio::test]
async fn rejects_out_of_range_auto_sync_times() {
    let browser = SignedIn::admin().await;
    let original = Settings::auto_sync_time(&browser.db).await.unwrap();

    for time in ["24:00", "12:60", "1:5", "", "9:30:00"] {
        let response = browser
            .send(
                Method::PATCH,
                HOSTING_PATH,
                &format!("setting[auto_sync_time]={time}"),
            )
            .await;
        assert_eq!(location(&response), HOSTING_PATH, "time {time:?}");
        assert_eq!(
            Settings::auto_sync_time(&browser.db).await.unwrap(),
            original,
            "time {time:?}"
        );
    }
}

/// RSure-only: a one-digit hour is accepted, as `[01]?\d` accepts it in Sure.
#[tokio::test]
async fn accepts_a_one_digit_hour() {
    let browser = SignedIn::admin().await;

    browser
        .send(
            Method::PATCH,
            HOSTING_PATH,
            "setting[auto_sync_time]=9%3A05",
        )
        .await;

    assert_eq!(Settings::auto_sync_time(&browser.db).await.unwrap(), "9:05");
}

/// RSure-only: the rendered sync section, with the CSRF token masked, pinned against review.
#[tokio::test]
async fn sync_section_markup() {
    let browser = SignedIn::admin().await;

    let html = body(browser.get(HOSTING_PATH).await).await;
    let section = section_between(&html, "Sync Settings", "Danger Zone");

    insta::assert_snapshot!(mask_token(&section));
}
