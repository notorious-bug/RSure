//! A signed-in browser for the budget page tests (copied from the taxonomy tests), plus HTML
//! query helpers. Each test binary uses a part of it.
#![allow(dead_code)]

use std::sync::Mutex;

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
use tower::ServiceExt;
use uuid::Uuid;

/// The flash cookie's name, as `kernel::auth::flash` writes it (`name=` is what a cleared one sends).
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

/// The clock the fixtures' ERB dates are computed from: the real clock, like Rails' `Date.current`.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// The id of a fixture label (`families(:dylan_family)` is `label("dylan_family")`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// The family `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// The family `families(:empty)`, which has no fixture data.
pub fn empty_family() -> Uuid {
    label("empty")
}

/// Inserts a family account for the given family and returns its id.
pub async fn insert_account(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, created_at, updated_at) \
         VALUES ($1, $2, 0, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
         RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// Inserts a transaction and its entry in `account_id`; returns the transaction id.
pub async fn insert_transaction(
    db: &Db,
    account_id: Uuid,
    category_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, merchant_id, created_at, updated_at) \
         VALUES ($1, $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(category_id)
    .bind(merchant_id)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, 'Test transaction', 'Transaction', $4, \
         (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(account_id)
    .bind(Decimal::from(10))
    .bind(now().date())
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry inserted");
    transaction_id
}

/// The category a transaction currently has.
pub async fn transaction_category(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// The merchant a transaction currently has.
pub async fn transaction_merchant(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT merchant_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// Whether the entry of a transaction is flagged `user_modified`.
pub async fn entry_user_modified(db: &Db, transaction_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT user_modified FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

/// Inserts a budget of `family_id` starting on `start` and returns its id.
pub async fn insert_budget(db: &Db, family_id: Uuid, start: NaiveDate) -> Uuid {
    let end = start
        .checked_add_months(chrono::Months::new(1))
        .expect("a valid month")
        .pred_opt()
        .expect("a previous day");
    sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(family_id)
    .bind(start)
    .bind(end)
    .fetch_one(db)
    .await
    .expect("budget inserted")
}

/// Inserts a budget category and returns its id.
pub async fn insert_budget_category(
    db: &Db,
    budget_id: Uuid,
    category_id: Uuid,
    budgeted_spending: Decimal,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(budget_id)
    .bind(category_id)
    .bind(budgeted_spending)
    .fetch_one(db)
    .await
    .expect("budget category inserted")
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

/// The budgeted spending of a budget category.
pub async fn budget_category_spending(db: &Db, id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT budgeted_spending FROM budget_categories WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("budget category found")
}

/// The fixture label of the user a browser is signed in as (`users(:family_admin)`).
pub const ADMIN: &str = "family_admin";
/// `users(:family_member)`: a member of the Dylan family.
pub const MEMBER: &str = "family_member";
/// `users(:intro_user)`: a guest of the empty family (Sure's `family_guest`).
pub const GUEST: &str = "intro_user";

/// A browser signed in as a fixture user: the session cookie, the CSRF token and the flash cookie
/// the last response left travel with every request, as a browser's cookie jar would send them.
/// The app's routes are mounted the way `app` mounts them (protected, with the render context).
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
        Self::as_user(ADMIN).await
    }
    /// Signed in as the fixture user `label` on a fresh database with Sure's fixtures.
    pub async fn as_user(label: &str) -> Self {
        let db = fixture_db().await;
        let state = test_support::app_state(&db);
        let session = Session::create(&db, identify(label), None, None, Utc::now().naive_utc())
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
                ui::context::layer(feat_budgets::routes(), &state),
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

    /// The Cookie header: the session cookie, plus the flash cookie the last response left.
    fn cookie_header(&self) -> String {
        match self.flash.lock().expect("flash lock").as_deref() {
            Some(flash) => format!("{}; {flash}", self.cookie),
            None => self.cookie.clone(),
        }
    }

    /// Keeps the flash cookie a response sets, or drops it when the response clears it.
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

    /// A GET with extra request headers, such as `Turbo-Frame` or `Accept`.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::empty()).expect("request built"))
            .await
    }

    /// Sends `method` with `form` (URL-encoded pairs such as `category[name]=Food`) and the
    /// authenticity token, as a browser's form submission does.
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

    /// Sends `method` with a JSON body, the way `fetch` sends the category quick-create request.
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

/// The status of a response.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them (`tag[name]=Test+Tag`).
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes everything but unreserved characters, as CGI.escape does (spaces as `+`).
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

/// A parsed HTML document, queried the way Rails' `assert_select` queries it.
pub fn document(html: &str) -> scraper::Html {
    scraper::Html::parse_document(html)
}

/// The number of elements matching `selector`.
pub fn select_count(document: &scraper::Html, selector: &str) -> usize {
    document
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .count()
}

/// The text of every element matching `selector`, whitespace collapsed.
pub fn select_texts(document: &scraper::Html, selector: &str) -> Vec<String> {
    document
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// The `(text, href)` of every link of the page, the text stripped.
pub fn select_links(document: &scraper::Html) -> Vec<(String, String)> {
    document
        .select(&scraper::Selector::parse("a[href]").expect("valid selector"))
        .map(|link| {
            (
                rails_text(link),
                link.value().attr("href").unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The text of an element as Rails' `assert_select ..., text:` reads it: all of it, stripped, with
/// the whitespace inside left as the page has it.
pub fn rails_text(element: scraper::ElementRef<'_>) -> String {
    element.text().collect::<String>().trim().to_string()
}

/// `text =~ /<before>\s*<after>/`
pub fn matches_spaced(text: &str, before: &str, after: &str) -> bool {
    text.match_indices(before)
        .any(|(index, _)| text[index + before.len()..].trim_start().starts_with(after))
}

/// `text =~ /<a>.*<b>.*<c>/`: `.` stops at a line break, so the parts must follow each other on
/// one line.
pub fn matches_in_line(text: &str, parts: &[&str]) -> bool {
    text.lines().any(|line| {
        let mut rest = line;
        for part in parts {
            match rest.find(part) {
                Some(index) => rest = &rest[index + part.len()..],
                None => return false,
            }
        }
        true
    })
}

/// The value of attribute `name` of the first element matching `selector`.
pub fn select_attr(document: &scraper::Html, selector: &str, name: &str) -> Option<String> {
    document
        .select(&scraper::Selector::parse(selector).expect("valid selector"))
        .next()
        .and_then(|element| element.value().attr(name))
        .map(str::to_string)
}

/// Whether an error is a unique-constraint violation.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == "23505")
}

/// Masks the values a page renders per run (CSRF tokens, random element ids, signed stream
/// sources, the content digest of the compiled stylesheet, which changes with every class the
/// templates use), so snapshots of a page stay stable between runs.
pub fn redact_volatile(html: &str) -> String {
    [
        ("csrf-token\" content=\"", "CSRF_TOKEN"),
        ("authenticity_token\" value=\"", "CSRF_TOKEN"),
        ("turbo-stream-source src=\"", "STREAM_SRC"),
        ("dialog-title-", "DIALOG_TITLE"),
        ("menu-", "MENU"),
        ("/assets/tailwind-", "DIGEST.css"),
    ]
    .into_iter()
    .fold(html.to_string(), |page, (marker, placeholder)| {
        mask_after(&page, marker, placeholder)
    })
}

/// Replaces what follows each `marker` up to the next quote with `placeholder`.
fn mask_after(html: &str, marker: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        let (head, tail) = rest.split_at(pos + marker.len());
        out.push_str(head);
        out.push_str(placeholder);
        rest = match tail.find('"') {
            Some(end) => &tail[end..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}
