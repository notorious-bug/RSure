//! Fixtures, the signed-in test client and raw-SQL helpers for the transfers page tests (task C).
//! Each test binary uses a part of it.
#![allow(dead_code)]

use std::sync::Mutex;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDate, NaiveDateTime, Utc};
use feat_transfers::model;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::{Session, TransferStatus};
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use tower::ServiceExt;
use uuid::Uuid;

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

/// The clock the fixtures' ERB dates are computed from.
pub fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .expect("a valid date")
        .and_hms_opt(10, 0, 0)
        .expect("a valid time")
}

/// Sure's `Date.current` in the tests.
pub fn today() -> NaiveDate {
    now().date()
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now())
        .await
        .expect("fixtures load");
    db
}

/// The id of a fixture label (`accounts(:depository)` is `label("depository")`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// A transfer's id by its fixture label, `transfers(:one)`.
pub fn fixture_transfer() -> Uuid {
    label("one")
}

/// A transfer and its legs.
#[derive(Debug, Clone, Copy)]
pub struct Legs {
    pub transfer: Uuid,
    /// The transaction id of the inflow leg.
    pub inflow: Uuid,
    /// The transaction id of the outflow leg.
    pub outflow: Uuid,
}

/// Inserts a transaction with its entry in `account_id` and returns the transaction id. `amount`
/// keeps Sure's sign: positive for outflows, negative for inflows.
pub async fn insert_transaction(
    db: &Db,
    account_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
    name: &str,
    kind: &str,
) -> Uuid {
    let now = now();
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, created_at, updated_at) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(kind)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, 'Transaction', $5, $6, $6)",
    )
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(name)
    .bind(transaction_id)
    .bind(now)
    .execute(db)
    .await
    .expect("entry inserted");
    transaction_id
}

/// Creates a pending transfer between two fresh transactions, as Sure's `Transfer.create!` does.
pub async fn pending_transfer(db: &Db, from: Uuid, to: Uuid, amount: Decimal) -> Legs {
    let outflow = insert_transaction(db, from, amount, today(), "Outflow", "funds_movement").await;
    let inflow = insert_transaction(db, to, -amount, today(), "Inflow", "funds_movement").await;
    let mut conn = db.acquire().await.expect("connection");
    let transfer = model::create(&mut conn, inflow, outflow, TransferStatus::Pending, amount)
        .await
        .expect("transfer created");
    Legs {
        transfer: transfer.id,
        inflow,
        outflow,
    }
}

/// The transfer of the fixtures, `transfers(:one)`, with its legs.
pub fn fixture_legs() -> Legs {
    Legs {
        transfer: fixture_transfer(),
        inflow: label("transfer_in"),
        outflow: label("transfer_out"),
    }
}

/// The category id held by a transaction.
pub async fn transaction_category(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// The transaction kind as stored.
pub async fn transaction_kind(db: &Db, transaction_id: Uuid) -> String {
    sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// The tag ids applied to a transaction.
pub async fn transaction_tag_ids(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1 \
         ORDER BY tag_id",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("taggings listed")
}

/// Whether a transaction's attribute carries a lock (`locked?`).
pub async fn attribute_locked(db: &Db, transaction_id: Uuid, attr: &str) -> bool {
    sqlx::query_scalar(
        "SELECT COALESCE(locked_attributes ? $2, false) FROM transactions WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(attr)
    .fetch_one(db)
    .await
    .expect("transaction found")
}

/// The entry amount of a transaction.
pub async fn entry_amount(db: &Db, transaction_id: Uuid) -> Decimal {
    sqlx::query_scalar(
        "SELECT amount FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

/// The entry idempotency key of a transaction.
pub async fn entry_idempotency_key(db: &Db, transaction_id: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT idempotency_key FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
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

/// Whether a transfer's transaction (any transfer) exists for these two legs.
pub async fn transfer_exists_for(db: &Db, inflow: Uuid, outflow: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2)",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_one(db)
    .await
    .expect("exists query")
}

/// The signed-in browser of a fixture user, as taxonomy's test client: the session cookie, the CSRF
/// token and the flash cookie the last response left travel with every request.
pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    cookie: String,
    token: String,
    flash: Mutex<Option<String>>,
}

impl SignedIn {
    /// Signed in as `family_admin` on a fresh database with Sure's fixtures.
    pub async fn admin() -> Self {
        let db = fixture_db().await;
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
            router: kernel::auth::protect(
                ui::context::layer(feat_transfers::routes(), &state),
                &state,
            )
            .with_state(state.clone()),
            db,
            state,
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

    /// Like [`send`](Self::send), with extra request headers such as `Accept`.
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

    /// Sends `method` with a JSON body and the CSRF header, as `fetch` does.
    pub async fn send_json(&self, method: Method, path: &str, json: &str) -> Response {
        self.run(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, self.cookie_header())
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(csrf::HEADER, &self.token)
                .body(Body::from(json.to_string()))
                .expect("request built"),
        )
        .await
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

/// Stores an exchange rate, as Sure's `ExchangeRate.create!` does.
pub async fn insert_exchange_rate(db: &Db, from: &str, to: &str, date: NaiveDate, rate: Decimal) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(rate)
    .execute(db)
    .await
    .expect("exchange rate inserted");
}

/// The family's "today" (`Date.current` in Sure), computed from the family's zone as the handler does.
pub async fn family_today(db: &Db) -> NaiveDate {
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(dylan_family())
            .fetch_one(db)
            .await
            .expect("family found");
    kernel::period::today_in(timezone.as_deref().unwrap_or(""))
}

/// The status of a response.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them (`transfer[amount]=100`).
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
