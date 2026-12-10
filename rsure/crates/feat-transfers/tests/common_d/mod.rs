//! Fixtures, raw-SQL helpers and a signed-in browser for the match pages' tests (task D). Stands in
//! for Sure's `EntriesTestHelper` (`create_transaction`) and the integration session (`sign_in`).
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use std::sync::Mutex;
use tower::ServiceExt;
pub use uuid::Uuid;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// The clock the fixtures' ERB dates are computed from. `Date.current` in Sure's tests is its date.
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

/// The id of a fixture label, as `accounts(:depository)` gives it.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// An entry and the transaction it wraps, as Sure's `create_transaction` returns the entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leg {
    pub entry: Uuid,
    pub transaction: Uuid,
}

/// Sure's `create_transaction(amount:, account:, date:, name:, kind:)`: a transaction and its entry
/// in `account_id`. The entry id is what the pages address (`transaction_id` in the routes).
pub async fn create_transaction(
    db: &Db,
    account_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
    name: &str,
    kind: &str,
) -> Leg {
    let transaction: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(kind)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    let entry: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, entryable_id, \
         user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, $5, 'Transaction', $6, FALSE, now(), now()) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(name)
    .bind(transaction)
    .fetch_one(db)
    .await
    .expect("entry inserted");
    Leg { entry, transaction }
}

/// A `create_transaction` in the default `standard` kind, named "Transaction".
pub async fn standard(db: &Db, account_id: Uuid, amount: i64, date: NaiveDate) -> Leg {
    create_transaction(
        db,
        account_id,
        Decimal::from(amount),
        date,
        "Transaction",
        "standard",
    )
    .await
}

/// Inserts a USD depository of the dylan family, as `@user.family.accounts.create!` does.
pub async fn new_account(db: &Db, name: &str) -> Uuid {
    let accountable: Uuid = sqlx::query_scalar(
        "INSERT INTO depositories (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .expect("depository inserted");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, accountable_id, accountable_type, \
         created_at, updated_at) \
         VALUES ($1, $2, 0, 'USD', $3, 'Depository', now(), now()) RETURNING id",
    )
    .bind(dylan_family())
    .bind(name)
    .bind(accountable)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// The inflow transaction of a transfer.
pub async fn inflow_of(db: &Db, transfer_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT inflow_transaction_id FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .fetch_one(db)
        .await
        .expect("transfer found")
}

/// Sure's `Transfer.create!(inflow_transaction:, outflow_transaction:)`: a pending transfer between
/// two legs, its amount the outflow's absolute amount. Returns the transfer id.
pub async fn pending_transfer(db: &Db, inflow: Uuid, outflow: Uuid, amount: Decimal) -> Uuid {
    let mut tx = db.begin().await.expect("transaction begins");
    let transfer = feat_transfers::model::create(
        &mut tx,
        inflow,
        outflow,
        kernel::models::TransferStatus::Pending,
        amount,
    )
    .await
    .expect("transfer created");
    tx.commit().await.expect("commit");
    transfer.id
}

/// Sure's `transfer.confirm!`.
pub async fn confirm_transfer(db: &Db, transfer_id: Uuid) {
    let mut tx = db.begin().await.expect("transaction begins");
    feat_transfers::model::confirm(&mut tx, transfer_id)
        .await
        .expect("transfer confirmed");
    tx.commit().await.expect("commit");
}

/// The family's Investment Contributions category (Sure's `investment_contributions_category`).
pub async fn investment_category(db: &Db, family_id: Uuid) -> Uuid {
    let mut conn = db.acquire().await.expect("connection");
    feat_transfers::model::investment_contributions_category(&mut conn, family_id)
        .await
        .expect("category found")
        .id
}

/// The stored kind of a transaction.
pub async fn kind_of(db: &Db, transaction_id: Uuid) -> String {
    sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// The stored category of a transaction.
pub async fn category_of(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// Whether an entry is flagged `user_modified`.
pub async fn entry_user_modified(db: &Db, transaction_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT user_modified FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

/// The pending or confirmed transfer a transaction belongs to, if any.
pub async fn transfer_of(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
    )
    .bind(transaction_id)
    .fetch_optional(db)
    .await
    .expect("transfer query runs")
}

/// The status of a transfer, as stored.
pub async fn transfer_status(db: &Db, transfer_id: Uuid) -> String {
    sqlx::query_scalar("SELECT status::text FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .fetch_one(db)
        .await
        .expect("transfer found")
}

/// Whether a transfer row exists.
pub async fn transfer_exists(db: &Db, transfer_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE id = $1)")
        .bind(transfer_id)
        .fetch_one(db)
        .await
        .expect("exists query")
}

/// Records a `rejected_transfers` row for the pair (Sure's `RejectedTransfer.create!`).
pub async fn reject_pair(db: &Db, inflow: Uuid, outflow: Uuid) {
    sqlx::query(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, $2, now(), now())",
    )
    .bind(inflow)
    .bind(outflow)
    .execute(db)
    .await
    .expect("rejection inserted");
}

/// Whether a `rejected_transfers` row exists for the pair (Sure's `RejectedTransfer.exists?`).
pub async fn rejection_exists(db: &Db, inflow: Uuid, outflow: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM rejected_transfers \
         WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2)",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_one(db)
    .await
    .expect("exists query")
}

/// Counts the rows of a table (`Transfer.count` and friends).
pub async fn count(db: &Db, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(db)
        .await
        .expect("count runs")
}

/// The family's `auto_match_transfers_disabled` flag.
pub async fn auto_match_disabled(db: &Db, family_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT auto_match_transfers_disabled FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await
        .expect("family found")
}

/// Sets the family's `auto_match_transfers_disabled` flag without callbacks.
pub async fn set_auto_match_disabled(db: &Db, family_id: Uuid, disabled: bool) {
    sqlx::query("UPDATE families SET auto_match_transfers_disabled = $2 WHERE id = $1")
        .bind(family_id)
        .bind(disabled)
        .execute(db)
        .await
        .expect("flag set");
}

/// Sure's `@family.auto_match_transfers!`, with the default tolerance.
pub async fn auto_match_transfers(db: &Db, family_id: Uuid) {
    feat_transfers::auto_match::auto_match_transfers(
        db,
        family_id,
        None,
        feat_transfers::candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto matching runs");
}

/// The queued jobs of a name, with their args (Sure's `enqueued_jobs`).
pub async fn enqueued_jobs(db: &Db, name: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar("SELECT args FROM rsure_jobs WHERE name = $1 AND state = 'pending'")
        .bind(name)
        .fetch_all(db)
        .await
        .expect("jobs read")
}

/// A browser signed in as a fixture user: the session cookie, the CSRF token and the flash cookie
/// the last response left travel with every request, as a browser's cookie jar would send them.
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
        self.run(
            Request::get(path)
                .header(header::COOKIE, self.cookie_header())
                .body(Body::empty())
                .expect("request built"),
        )
        .await
    }

    /// Sends `method` with URL-encoded `form` pairs and the authenticity token.
    pub async fn send(&self, method: Method, path: &str, form: &str) -> Response {
        self.send_with(method, path, form, &[]).await
    }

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

/// Whether the response sets a flash cookie (Sure's `flash[:notice]` on a redirect).
pub fn sets_flash(response: &Response) -> bool {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.starts_with(FLASH_COOKIE) && value != FLASH_COOKIE)
}

/// Form-encodes `pairs` as a browser submits them (`transfer_match[method]=new`).
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes everything but unreserved characters, as CGI.escape does.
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

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count_in(html: &str, selector: &str) -> usize {
    scraper::Html::parse_document(html)
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .count()
}

/// The text of the elements matching the selector, whitespace collapsed.
pub fn texts_in(html: &str, selector: &str) -> Vec<String> {
    scraper::Html::parse_document(html)
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// The value of attribute `name` of every element matching the selector.
pub fn attr_all_in(html: &str, selector: &str, name: &str) -> Vec<String> {
    scraper::Html::parse_document(html)
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .filter_map(|element| element.value().attr(name))
        .map(str::to_string)
        .collect()
}

/// The value of attribute `name` of the first element matching the selector.
pub fn attr_in(html: &str, selector: &str, name: &str) -> Option<String> {
    scraper::Html::parse_document(html)
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .next()
        .and_then(|element| element.value().attr(name))
        .map(str::to_string)
}

/// Masks the values a page renders per run (CSRF tokens, random ids, stream sources) so snapshots
/// stay stable between runs.
pub fn redact_volatile(html: &str) -> String {
    let mut out = html.to_string();
    for marker in [
        "csrf-token\" content=\"",
        "authenticity_token\" value=\"",
        "turbo-stream-source src=\"",
        "aria-labelledby=\"dialog-title-",
        "id=\"tooltip-",
        "aria-describedby=\"tooltip-",
        "id=\"menu-",
        "/assets/tailwind-",
    ] {
        let mut rebuilt = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(pos) = rest.find(marker) {
            let (head, tail) = rest.split_at(pos + marker.len());
            rebuilt.push_str(head);
            rebuilt.push_str("REDACTED");
            rest = match tail.find('"') {
                Some(end) => &tail[end..],
                None => "",
            };
        }
        rebuilt.push_str(rest);
        out = rebuilt;
    }
    redact_uuids(&out)
}

/// Replaces every UUID-shaped run (`8-4-4-4-12` hex digits) with `UUID`: the legs and transfers a
/// fixture run creates get new ids each time, and a snapshot must not depend on them.
fn redact_uuids(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(first) = rest.chars().next() {
        match rest.get(..36) {
            Some(candidate) if is_uuid(candidate.as_bytes()) => {
                out.push_str("UUID");
                rest = &rest[36..];
            }
            _ => {
                out.push(first);
                rest = &rest[first.len_utf8()..];
            }
        }
    }
    out
}

fn is_uuid(candidate: &[u8]) -> bool {
    candidate.iter().enumerate().all(|(i, byte)| match i {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

/// The status of a response.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}
