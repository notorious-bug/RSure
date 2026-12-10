//! Harness for the P3 page tests (the occurrence drawer and the allocation actions): the signed-in
//! test client, the rows Sure's tests build with ActiveRecord (series through the real
//! `series_create`, entries and transactions by SQL), and the `assert_select` checks as CSS queries.
#![allow(dead_code)]

use std::sync::Mutex;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Router};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use feat_recurring::engine::allocator::{AllocateInput, Allocator, AllocatorError, MatchInput};
use feat_recurring::engine::occurrence_generator::Clock;
use feat_recurring::engine::series_create;
use feat_recurring::web::occurrences::ScanLimit;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::{
    AllocationState, AmountStrategy, BillType, EndMode, Entry, RecurringAllocation,
    RecurringOccurrence, RecurringStatus, RecurringTransaction, Session, WeekendAdjust,
};
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// The clock the fixtures are computed from (Sure's `travel_to` in the fixture tests).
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

/// The clock of a test at the fixture date.
pub fn clock() -> Clock {
    Clock {
        today: today(),
        now: now(),
    }
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `n.days.from_now.to_date`.
pub fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

/// `n.months.ago.beginning_of_month + d.days`: a day of the month `months_ago` before this one.
pub fn month_ago_on(months_ago: u32, day: u32) -> NaiveDate {
    let current = today();
    let first =
        NaiveDate::from_ymd_opt(current.year(), current.month(), 1).expect("first of month");
    first
        .checked_sub_months(chrono::Months::new(months_ago))
        .expect("month in range")
        .with_day(day)
        .expect("day exists in month")
}

/// The id of a fixture label (`accounts(:depository)` is `label("depository")`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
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

/// The application with the recurring routes, as a test server over a fixture database.
pub struct App {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
}

impl App {
    /// A fresh database with Sure's fixtures.
    pub async fn new() -> Self {
        Self::build(None).await
    }

    /// Like [`App::new`], with the drawer's candidate scan limited to `limit` (Sure's
    /// `with_scan_limit`).
    pub async fn with_scan_limit(limit: i64) -> Self {
        Self::build(Some(limit)).await
    }

    async fn build(scan_limit: Option<i64>) -> Self {
        let db = fixture_db().await;
        let state = test_support::app_state(&db);
        let mut router = ui::context::layer(feat_recurring::routes(), &state).layer(
            axum::middleware::from_fn_with_state(state.clone(), kernel::localize::localize),
        );
        if let Some(limit) = scan_limit {
            router = router.layer(Extension(ScanLimit(limit)));
        }
        let router = kernel::auth::protect(router, &state).with_state(state.clone());
        App { db, state, router }
    }

    /// Signed in as a fixture user (`sign_in users(:name)`), with a new session.
    pub async fn sign_in(&self, user: &str) -> Client {
        let session = Session::create(&self.db, identify(user), None, None, now())
            .await
            .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&self.state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        let cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        let token = csrf::token(&self.state.config.secret_key_base, session.id);
        Client {
            router: self.router.clone(),
            secret: self.state.config.secret_key_base.clone(),
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }
}

/// A signed-in browser: the session cookie, the CSRF token, and the flash the last response left.
pub struct Client {
    router: Router,
    secret: String,
    cookie: String,
    token: String,
    /// The `_rsure_flash` cookie pair of the last response that set one.
    flash: Mutex<Option<String>>,
}

impl Client {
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

    /// `get path`.
    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// `get path, headers: { "Turbo-Frame" => "drawer" }`.
    pub async fn get_frame(&self, path: &str) -> Response {
        self.get_with(path, &[("Turbo-Frame", "drawer")]).await
    }

    /// A GET with extra request headers.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::empty()).expect("request built"))
            .await
    }

    /// `post path, params:` (form-encoded, with the authenticity token).
    pub async fn post(&self, path: &str, form: &str) -> Response {
        self.send(Method::POST, path, form, &[]).await
    }

    /// `patch path, params:`.
    pub async fn patch(&self, path: &str, form: &str) -> Response {
        self.send(Method::PATCH, path, form, &[]).await
    }

    /// `delete path`.
    pub async fn delete(&self, path: &str) -> Response {
        self.send(Method::DELETE, path, "", &[]).await
    }

    /// Sends `method` with `form` (URL-encoded pairs) and the authenticity token, with extra
    /// request headers.
    pub async fn send(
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

    /// The flash the last response left, as Sure's `flash` (`notice` and `alert`).
    pub fn flash(&self) -> Option<Flash> {
        let pair = self.flash.lock().expect("flash lock").clone()?;
        let value = pair.strip_prefix(FLASH_COOKIE)?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("_rsure_flash={value}")
                .parse()
                .expect("cookie header value"),
        );
        let jar = SignedCookieJar::from_headers(&headers, cookie_key(&self.secret));
        let (_, flash) = flash::take(jar);
        Some(flash)
    }

    /// `flash[:alert]`.
    pub fn alert(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.alert)
    }

    /// `flash[:notice]`.
    pub fn notice(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.notice)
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

/// The response status.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them.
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

// --- assert_select ---------------------------------------------------------------------------

fn select(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count(html: &str, selector: &str) -> usize {
    select(html, selector).len()
}

/// The whitespace-squished text of the first element matching the selector.
pub fn text_of(html: &str, selector: &str) -> Option<String> {
    select(html, selector).into_iter().next()
}

/// Whether an element matching `selector` has exactly this text (`assert_select sel, text:`).
pub fn has_text(html: &str, selector: &str, text: &str) -> bool {
    let wanted = text.split_whitespace().collect::<Vec<_>>().join(" ");
    select(html, selector).contains(&wanted)
}

/// Whether an element matching `selector` contains `text`.
pub fn contains_text(html: &str, selector: &str, text: &str) -> bool {
    let wanted = text.split_whitespace().collect::<Vec<_>>().join(" ");
    select(html, selector)
        .iter()
        .any(|found| found.contains(&wanted))
}

/// How many elements matching `inner` sit inside elements matching `outer`
/// (`assert_select outer do assert_select inner`).
pub fn nested_count(html: &str, outer: &str, inner: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let outer = scraper::Selector::parse(outer).expect("valid selector");
    let inner = scraper::Selector::parse(inner).expect("valid selector");
    document
        .select(&outer)
        .map(|element| element.select(&inner).count())
        .sum()
}

// --- rows ----------------------------------------------------------------------------------------

/// Sure's `family.recurring_transactions.create!` defaults: an active, manual bill of `amount` on
/// the account, due a month out. `tweak` overrides what a test varies. The series is saved through
/// `series_create`, which also generates its occurrences.
pub async fn bill(
    db: &Db,
    family: Uuid,
    name: &str,
    account: Option<Uuid>,
    amount: Decimal,
    tweak: impl FnOnce(&mut RecurringTransaction),
) -> RecurringTransaction {
    let mut row = RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: account,
        amount,
        amount_strategy: AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::new(75, 1),
        anchor_date: None,
        autopay: false,
        bill_type: BillType::Bill,
        cancelled_on: None,
        category_id: None,
        created_at: now(),
        currency: "USD".to_owned(),
        dedup_scope: String::new(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: i32::try_from(today().day()).unwrap_or(1),
        family_id: family,
        holiday_calendar: None,
        last_occurrence_date: today(),
        manual: true,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: json!({}),
        merchant_id: None,
        name: Some(name.to_owned()),
        next_expected_date: days_from_now(30),
        notes: None,
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: None,
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: now(),
        weekend_adjust: WeekendAdjust::None,
    };
    tweak(&mut row);
    series_create::create(db, clock(), &mut row, &[])
        .await
        .expect("series creates");
    row
}

/// `series.recurring_occurrences.order(:due_on)`.
pub async fn occurrences_of(db: &Db, series: Uuid) -> Vec<RecurringOccurrence> {
    sqlx::query_as(
        "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on",
    )
    .bind(series)
    .fetch_all(db)
    .await
    .expect("occurrences listed")
}

/// `series.recurring_occurrences.order(:due_on).first`.
pub async fn first_occurrence(db: &Db, series: Uuid) -> RecurringOccurrence {
    occurrences_of(db, series)
        .await
        .into_iter()
        .next()
        .expect("an occurrence exists")
}

/// A row of the occurrence table, by id.
pub async fn occurrence(db: &Db, id: Uuid) -> RecurringOccurrence {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("occurrence found")
}

/// A row of the series table, by id.
pub async fn series(db: &Db, id: Uuid) -> RecurringTransaction {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series found")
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

/// `account.entries.create!(date:, amount:, currency: "USD", name:, notes:, merchant:)`, with the
/// transaction it carries.
pub async fn entry(
    db: &Db,
    account: Uuid,
    date: NaiveDate,
    amount: Decimal,
    name: &str,
    notes: Option<&str>,
    merchant: Option<Uuid>,
) -> Entry {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, merchant_id, created_at, updated_at) \
         VALUES ('standard', $1, $2, $2) RETURNING id",
    )
    .bind(merchant)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query_as(
        "INSERT INTO entries (account_id, amount, currency, date, name, notes, entryable_type, \
         entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, 'Transaction', $6, $7, $7) RETURNING *",
    )
    .bind(account)
    .bind(amount)
    .bind(date)
    .bind(name)
    .bind(notes)
    .bind(transaction_id)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("entry inserted")
}

/// `entry.split!(parts)`: children carry the parent's account, date and currency, and the parent is
/// excluded afterwards. Returns the children in order.
pub async fn split(db: &Db, parent: &Entry, parts: &[(&str, Decimal)]) -> Vec<Entry> {
    let mut children = Vec::with_capacity(parts.len());
    for (name, amount) in parts {
        let transaction_id: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (kind, created_at, updated_at) VALUES ('standard', $1, $1) RETURNING id",
        )
        .bind(now())
        .fetch_one(db)
        .await
        .expect("part transaction inserted");
        let child: Entry = sqlx::query_as(
            "INSERT INTO entries (account_id, amount, currency, date, name, parent_entry_id, \
             entryable_type, entryable_id, user_modified, created_at, updated_at) \
             SELECT account_id, $2, currency, date, $3, $4, 'Transaction', $5, FALSE, $6, $6 \
             FROM entries WHERE id = $1 RETURNING *",
        )
        .bind(parent.id)
        .bind(amount)
        .bind(name)
        .bind(parent.id)
        .bind(transaction_id)
        .bind(now())
        .fetch_one(db)
        .await
        .expect("child entry inserted");
        children.push(child);
    }
    sqlx::query("UPDATE entries SET excluded = TRUE, updated_at = $2 WHERE id = $1")
        .bind(parent.id)
        .bind(now())
        .execute(db)
        .await
        .expect("parent excluded");
    children
}

/// `entry.update!(excluded: true)`.
pub async fn exclude(db: &Db, entry: Uuid) {
    sqlx::query("UPDATE entries SET excluded = TRUE, updated_at = $2 WHERE id = $1")
        .bind(entry)
        .bind(now())
        .execute(db)
        .await
        .expect("entry excluded");
}

/// `RecurringMatchRejection.create!(recurring_transaction:, entry:)`.
pub async fn reject_pairing(db: &Db, series: Uuid, entry: Uuid) {
    sqlx::query(
        "INSERT INTO recurring_match_rejections (id, recurring_transaction_id, entry_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(series)
    .bind(entry)
    .bind(now())
    .execute(db)
    .await
    .expect("rejection inserted");
}

/// `Allocator.new(occurrence).allocate!(entry:, amount:, paid_on:)`, as the engine writes it.
pub async fn allocate(
    db: &Db,
    family: Uuid,
    occurrence: Uuid,
    entry: Option<Uuid>,
    amount: Option<Decimal>,
    paid_on: Option<NaiveDate>,
) -> Result<RecurringAllocation, AllocatorError> {
    Allocator::new(family, occurrence, clock())
        .allocate(
            db,
            AllocateInput {
                entry_id: entry,
                amount,
                paid_on,
                source: None,
                cap_at_remaining: false,
                categorize: false,
            },
        )
        .await
}

/// `Allocator.new(occurrence).allocate_matched!(entry:, state: "suggested", confidence: 0.7,
/// signals: { name: 0.35 })`.
pub async fn suggest(db: &Db, family: Uuid, occurrence: Uuid, entry: Uuid) -> RecurringAllocation {
    Allocator::new(family, occurrence, clock())
        .allocate_matched(
            db,
            MatchInput {
                entry_id: entry,
                state: AllocationState::Suggested,
                confidence: Decimal::new(7, 1),
                signals: json!({ "name": 0.35 }),
            },
        )
        .await
        .expect("suggestion written")
        .expect("the suggestion is written")
}

/// `series.recurring_occurrences.create!(family:, original_due_on:, due_on:, currency:)`.
pub async fn insert_occurrence(
    db: &Db,
    family: Uuid,
    series: Uuid,
    original_due_on: NaiveDate,
    due_on: NaiveDate,
    currency: &str,
) -> RecurringOccurrence {
    sqlx::query_as(
        "INSERT INTO recurring_occurrences \
         (id, family_id, recurring_transaction_id, original_due_on, due_on, currency, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'scheduled', $7, $7) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(family)
    .bind(series)
    .bind(original_due_on)
    .bind(due_on)
    .bind(currency)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("occurrence inserted")
}

/// `occurrence.allocations`, every state, in creation order.
pub async fn allocations_of(db: &Db, occurrence: Uuid) -> Vec<RecurringAllocation> {
    sqlx::query_as(
        "SELECT * FROM recurring_allocations WHERE recurring_occurrence_id = $1 ORDER BY created_at, id",
    )
    .bind(occurrence)
    .fetch_all(db)
    .await
    .expect("allocations listed")
}

/// `occurrence.allocations.sole`.
pub async fn sole_allocation(db: &Db, occurrence: Uuid) -> RecurringAllocation {
    let mut rows = allocations_of(db, occurrence).await;
    assert_eq!(rows.len(), 1, "exactly one allocation");
    rows.remove(0)
}

/// `user.update!(preferences: ... merge("preview_features_enabled" => true))`.
pub async fn enable_preview(db: &Db, user: &str) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || \
         '{\"preview_features_enabled\": true}'::jsonb WHERE id = $1",
    )
    .bind(identify(user))
    .execute(db)
    .await
    .expect("preference set");
}

/// `user.update!(locale: ...)`.
pub async fn set_locale(db: &Db, user: &str, locale: &str) {
    sqlx::query("UPDATE users SET locale = $2 WHERE id = $1")
        .bind(identify(user))
        .bind(locale)
        .execute(db)
        .await
        .expect("locale set");
}

/// `family.update!(recurring_transactions_disabled: value)`.
pub async fn set_recurring_disabled(db: &Db, family: Uuid, value: bool) {
    sqlx::query("UPDATE families SET recurring_transactions_disabled = $2 WHERE id = $1")
        .bind(family)
        .bind(value)
        .execute(db)
        .await
        .expect("family updated");
}

/// `user.family`.
pub async fn family_of(db: &Db, user: &str) -> Uuid {
    sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(identify(user))
        .fetch_one(db)
        .await
        .expect("user found")
}

/// A decimal literal.
pub fn d(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}
