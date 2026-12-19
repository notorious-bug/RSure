//! Fixtures and helpers shared by the rules tests. Each test binary uses a part of it.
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

/// The clock the fixtures' ERB dates are computed from.
pub fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .expect("a valid date")
        .and_hms_opt(10, 0, 0)
        .expect("a valid time")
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

/// Whether a row with this id exists in `table`.
pub async fn row_exists(db: &Db, table: &'static str, id: Uuid) -> bool {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(db)
        .await
        .expect("exists query")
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
            router: kernel::auth::protect(ui::context::layer(feat_rules::routes(), &state), &state)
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

/// A saved rule of `family_id`: a name condition and an action, or what `input` says.
pub async fn save_rule(
    db: &Db,
    family_id: Uuid,
    input: &feat_rules::save::RuleInput,
) -> feat_rules::model::Rule {
    feat_rules::save::save_rule(
        db,
        family_id,
        None,
        input,
        feat_rules::save::SaveOptions::default(),
    )
    .await
    .expect("rule saved")
}

/// `Rule::Action.new(action_type:, value:)`.
pub fn action(action_type: &str, value: Option<&str>) -> feat_rules::save::ActionInput {
    feat_rules::save::ActionInput {
        action_type: Some(action_type.to_string()),
        value: value.map(str::to_string),
        ..Default::default()
    }
}

/// `Rule::Condition.new(condition_type:, operator:, value:)`.
pub fn condition(
    condition_type: &str,
    operator: &str,
    value: Option<&str>,
) -> feat_rules::save::ConditionInput {
    feat_rules::save::ConditionInput {
        condition_type: Some(condition_type.to_string()),
        operator: Some(operator.to_string()),
        value: value.map(str::to_string),
        ..Default::default()
    }
}

/// A transaction rule with one `exclude_transaction` action, as the layout tests build them.
pub async fn simple_rule(
    db: &Db,
    family_id: Uuid,
    name: &str,
    group: Option<Uuid>,
) -> feat_rules::model::Rule {
    let input = feat_rules::save::RuleInput {
        name: Some(name.to_string()),
        resource_type: Some("transaction".into()),
        rule_group_id: group.map(Some),
        actions: vec![action("exclude_transaction", None)],
        ..Default::default()
    };
    save_rule(db, family_id, &input).await
}

/// The family's rules in `ordered` order, by name.
pub async fn ordered_names(db: &Db, family_id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT COALESCE(name, '') FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
    .expect("rules read")
}

/// What a test's transaction is made of.
#[derive(Clone, Debug)]
pub struct Tx<'a> {
    pub name: &'a str,
    pub amount: i64,
    pub date: NaiveDate,
    pub source: Option<&'a str>,
    pub notes: Option<&'a str>,
    pub extra: Option<serde_json::Value>,
}

impl<'a> Tx<'a> {
    pub fn named(name: &'a str) -> Self {
        Tx {
            name,
            amount: 10,
            date: now().date(),
            source: None,
            notes: None,
            extra: None,
        }
    }
}

/// Inserts a transaction with its entry; returns `(transaction_id, entry_id)`.
pub async fn create_tx(db: &Db, account_id: Uuid, tx: Tx<'_>) -> (Uuid, Uuid) {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (extra, created_at, updated_at) \
         VALUES (COALESCE($1, '{}'::jsonb), (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(&tx.extra)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    let entry_id: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, amount, currency, date, name, notes, source, entryable_type, \
         entryable_id, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, $6, 'Transaction', $7, \
         (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(account_id)
    .bind(Decimal::from(tx.amount))
    .bind(tx.date)
    .bind(tx.name)
    .bind(tx.notes)
    .bind(tx.source)
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry inserted");
    (transaction_id, entry_id)
}

/// A plain transaction named `name`.
pub async fn create_transaction(db: &Db, account_id: Uuid, name: &str) -> Uuid {
    create_tx(db, account_id, Tx::named(name)).await.0
}

pub async fn create_category(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, created_at, updated_at) \
         VALUES ($1, $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("category inserted")
}

pub async fn create_tag(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tags (family_id, name, created_at, updated_at) \
         VALUES ($1, $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("tag inserted")
}

pub async fn entry_name(db: &Db, transaction_id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT name FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

pub async fn entry_notes(db: &Db, transaction_id: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT notes FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

pub async fn tag_ids(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("taggings read");
    ids.sort();
    ids
}

/// `transaction.lock_attr!(attribute)`.
pub async fn lock_transaction_attribute(db: &Db, transaction_id: Uuid, attribute: &str) {
    sqlx::query(
        "UPDATE transactions SET locked_attributes = COALESCE(locked_attributes, '{}'::jsonb) \
         || jsonb_build_object($2::text, to_char(now(), 'YYYY-MM-DD\"T\"HH24:MI:SS')) WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(attribute)
    .execute(db)
    .await
    .expect("attribute locked");
}

/// `transaction.entry.lock_attr!(attribute)`.
pub async fn lock_entry_attribute(db: &Db, transaction_id: Uuid, attribute: &str) {
    sqlx::query(
        "UPDATE entries SET locked_attributes = COALESCE(locked_attributes, '{}'::jsonb) \
         || jsonb_build_object($2::text, to_char(now(), 'YYYY-MM-DD\"T\"HH24:MI:SS')) \
         WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .bind(attribute)
    .execute(db)
    .await
    .expect("attribute locked");
}

/// The names of the transactions of `account_id` that `conditions` match, sorted.
pub async fn matching_names(
    db: &Db,
    family_id: Uuid,
    account_id: Uuid,
    conditions: Vec<feat_rules::save::ConditionInput>,
) -> Vec<String> {
    let input = feat_rules::save::RuleInput {
        resource_type: Some("transaction".into()),
        conditions,
        actions: vec![action("exclude_transaction", None)],
        ..Default::default()
    };
    let rule = save_rule(db, family_id, &input).await;
    let def = feat_rules::model::load_def(db, rule)
        .await
        .expect("rule loaded");
    let ids = feat_rules::matching::matching_ids(db, &def, None)
        .await
        .expect("conditions match");
    let mut names: Vec<String> = sqlx::query_scalar(
        "SELECT e.name FROM entries e WHERE e.entryable_type = 'Transaction' \
         AND e.entryable_id = ANY($1) AND e.account_id = $2",
    )
    .bind(&ids)
    .bind(account_id)
    .fetch_all(db)
    .await
    .expect("names read");
    names.sort();
    names.dedup();
    names
}

/// What `create_rule` of Sure's runner test builds, in one value.
#[derive(Clone, Default)]
pub struct RuleSpec {
    pub category: Option<Uuid>,
    pub tags: Vec<Uuid>,
    pub name: Option<String>,
    pub notes: Option<String>,
    pub append_notes: Option<String>,
    pub stop_processing: bool,
    pub inactive: bool,
    pub effective_date: Option<NaiveDate>,
}

/// A rule named `name` that matches transaction names containing `matching`.
pub async fn create_rule(
    db: &Db,
    family_id: Uuid,
    name: &str,
    matching: &str,
    spec: RuleSpec,
) -> feat_rules::model::Rule {
    let mut actions = Vec::new();
    if let Some(category) = spec.category {
        actions.push(action(
            "set_transaction_category",
            Some(&category.to_string()),
        ));
    }
    if !spec.tags.is_empty() {
        let ids: Vec<String> = spec.tags.iter().map(Uuid::to_string).collect();
        actions.push(action("set_transaction_tags", Some(&ids.join(","))));
    }
    if let Some(value) = &spec.name {
        actions.push(action("set_transaction_name", Some(value)));
    }
    if let Some(value) = &spec.notes {
        actions.push(action("set_transaction_notes", Some(value)));
    }
    if let Some(value) = &spec.append_notes {
        actions.push(action("append_transaction_notes", Some(value)));
    }
    let input = feat_rules::save::RuleInput {
        name: Some(name.to_string()),
        resource_type: Some("transaction".into()),
        active: Some(!spec.inactive),
        stop_processing: Some(spec.stop_processing),
        effective_date: Some(spec.effective_date),
        conditions: vec![condition("transaction_name", "like", Some(matching))],
        actions,
        ..Default::default()
    };
    save_rule(db, family_id, &input).await
}

/// The family's active rules in run order, run as the nightly sync runs them.
pub async fn run_active_rules(db: &Db, family_id: Uuid) -> Vec<feat_rules::model::RuleRun> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE family_id = $1 AND active = TRUE ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
    .expect("rule ids");
    feat_rules::runner::Runner::new(family_id, ids, feat_rules::runner::ExecutionType::Scheduled)
        .run(db)
        .await
        .expect("rules ran")
}

/// The category a transaction has, by name.
pub async fn category_name(db: &Db, transaction_id: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT c.name FROM transactions t LEFT JOIN categories c ON c.id = t.category_id WHERE t.id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("transaction found")
}
