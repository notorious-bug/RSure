//! Fixtures, the signed-in test client and raw-SQL helpers for the recurring-transactions page tests
//! (WS-23b, task P1). Each test binary uses a part of it.
#![allow(dead_code)]

use std::sync::Mutex;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use feat_recurring::engine::series_create;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::{RecurringTransaction, Session};
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;
use uuid::Uuid;

use super::common;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document.select(&selector).count()
}

/// The text of the first element matching the CSS selector, whitespace-squished.
pub fn text_of(html: &str, selector: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .next()
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    identify("dylan_family")
}

/// The id of a fixture label, as `accounts(:depository)` is `label("depository")`.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// `recurring_transactions(:netflix_subscription)`.
pub async fn fixture_series(db: &Db) -> RecurringTransaction {
    series_create::load(db, label("netflix_subscription"))
        .await
        .expect("query")
        .expect("fixture series exists")
}

/// The stored status of a series, as text.
pub async fn status_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series found")
}

/// What Sure's `create_series` helper in the controller test is given.
pub struct SeriesArgs<'a> {
    pub name: &'a str,
    pub account_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    pub status: &'a str,
    pub payment_url: Option<&'a str>,
    pub amount: rust_decimal::Decimal,
    pub bill_type: &'a str,
}

/// `@family.recurring_transactions.create!(...)` with Sure's helper defaults: due on the 5th, last
/// paid a month ago, next due five days from now, USD. Returns the new id.
pub async fn create_series(db: &Db, family_id: Uuid, args: SeriesArgs<'_>) -> Uuid {
    let today = kernel::period::today_in("UTC");
    let last = today - chrono::Months::new(1);
    let next = today + chrono::Duration::days(5);
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO recurring_transactions \
         (family_id, account_id, merchant_id, name, amount, currency, bill_type, dedup_scope, \
          expected_day_of_month, last_occurrence_date, next_expected_date, status, payment_url, \
          manual, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'USD', $6, $4, 5, $7, $8, $9, $10, false, $11, $11) \
         RETURNING id",
    )
    .bind(family_id)
    .bind(args.account_id)
    .bind(args.merchant_id)
    .bind(args.name)
    .bind(args.amount)
    .bind(args.bill_type)
    .bind(last)
    .bind(next)
    .bind(args.status)
    .bind(args.payment_url)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("series inserted")
}

/// The transaction behind an entry.
pub async fn transaction_of(db: &Db, entry_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_one(db)
        .await
        .expect("entry row")
}
/// The newest series of `family_id` with this name.
pub async fn series_named(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM recurring_transactions WHERE family_id = $1 AND name = $2 \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("series with that name")
}

/// The stored recurrence rules of a series, as (frequency, interval, weekday), in position order.
pub async fn rules_of(db: &Db, series_id: Uuid) -> Vec<(String, i32, Option<i32>)> {
    sqlx::query_as(
        "SELECT frequency, \"interval\", weekday FROM recurrence_rules \
         WHERE recurring_transaction_id = $1 ORDER BY position",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("rules")
}

/// The materialized occurrence dates of a series.
pub async fn occurrence_dates(db: &Db, series_id: Uuid) -> Vec<chrono::NaiveDate> {
    sqlx::query_scalar("SELECT due_on FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on")
        .bind(series_id)
        .fetch_all(db)
        .await
        .expect("occurrences")
}

/// A category owned by `family_id`.
pub async fn insert_category(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, created_at, updated_at) VALUES ($1, $2, $3, $3) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("category inserted")
}
/// Sets the family's category lock, which the category selects read from their data attribute.
pub async fn set_categories_locked(db: &Db, family_id: Uuid, locked: bool) {
    sqlx::query("UPDATE families SET categories_locked = $1 WHERE id = $2")
        .bind(locked)
        .bind(family_id)
        .execute(db)
        .await
        .expect("family updated");
}
/// A transaction and its entry on `account_id`, dated `days_ago` days before today. Outflows are
/// positive, as Sure's entries are.
pub async fn create_entry(
    db: &Db,
    account_id: Uuid,
    name: &str,
    amount: rust_decimal::Decimal,
    days_ago: i64,
    category_id: Option<Uuid>,
) -> Uuid {
    let now = Utc::now().naive_utc();
    let date = kernel::period::today_in("UTC") - chrono::Duration::days(days_ago);
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, created_at, updated_at) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(category_id)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query_scalar(
        "INSERT INTO entries \
         (account_id, amount, currency, date, name, entryable_id, entryable_type, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, 'Transaction', $6, $6) RETURNING id",
    )
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(name)
    .bind(transaction_id)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("entry inserted")
}
/// Whether a row with this id exists in `table`.
pub async fn row_exists(db: &Db, table: &'static str, id: Uuid) -> bool {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(db)
        .await
        .expect("exists query")
}

/// How many rows of `table` there are.
pub async fn row_count(db: &Db, table: &'static str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(db)
        .await
        .expect("count query")
}

/// Sets the signed-in user's preview-features preference (`preferences["preview_features_enabled"]`).
pub async fn set_preview_features(db: &Db, user_id: Uuid, enabled: bool) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || jsonb_build_object('preview_features_enabled', $2::boolean) WHERE id = $1",
    )
    .bind(user_id)
    .bind(enabled)
    .execute(db)
    .await
    .expect("preference updated");
}

/// The signed-in browser of a fixture user: the session cookie, the CSRF token and the flash
/// cookie the last response left travel with every request.
pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
    flash: Mutex<Option<String>>,
}

impl SignedIn {
    /// Signed in as `family_admin` on a fresh database with Sure's fixtures, with the Bills preview
    /// enabled as the controller test's `setup` does.
    pub async fn admin() -> Self {
        let db = common::fixture_db().await;
        set_preview_features(&db, identify("family_admin"), true).await;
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
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        let cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        let token = csrf::token(&state.config.secret_key_base, session.id);
        SignedIn {
            // As the app stacks them: the request runs in its locale around the protected pages.
            router: kernel::auth::protect(
                ui::context::layer(feat_recurring::routes(), &state),
                &state,
            )
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .with_state(state.clone()),
            db,
            state,
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }

    /// Turns the Bills preview off for the signed-in user (`@user.update!(preferences: ...)`).
    pub async fn disable_preview(&self) {
        set_preview_features(&self.db, identify("family_admin"), false).await;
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

    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// A GET with extra request headers, such as `Turbo-Frame`.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::empty()).expect("request built"))
            .await
    }

    /// Sends `method` with `form` (URL-encoded pairs) and the authenticity token.
    pub async fn send(&self, method: Method, path: &str, form: &str) -> Response {
        self.send_with(method, path, form, &[]).await
    }

    /// Like [`send`](Self::send), with extra request headers such as `Referer`.
    pub async fn send_with(
        &self,
        method: Method,
        path: &str,
        form: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        let body = if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::from(body)).expect("request built"))
            .await
    }

    /// Sends a POST with no body, as a button's `button_to` does, with the token in the query.
    pub async fn post(&self, path: &str) -> Response {
        self.send(Method::POST, path, "").await
    }

    /// A POST with extra request headers (`Referer`), no form fields.
    pub async fn post_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        self.send_with(Method::POST, path, "", headers).await
    }
}

/// The response body as text.
pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body read");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

/// The `Location` header of a redirect.
pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .expect("location header")
        .to_string()
}

/// The status of a response.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them (`recurring_transaction[name]=Rent`).
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes everything but unreserved characters (spaces as `+`).
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A parsed HTML document.
pub fn document(html: &str) -> scraper::Html {
    scraper::Html::parse_document(html)
}
