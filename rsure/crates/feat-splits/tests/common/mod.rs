//! Setup shared by the split and attachment tests: a fixture database, a signed-in session of the
//! fixture family's admin, a temporary storage folder, and requests sent the way a browser sends
//! them. The router is wrapped as `app::app()` wraps feature routes.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDate, Utc};
use feat_splits::service::SplitPart;
use kernel::AppState;
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::models::Session;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use tower::ServiceExt;
use uuid::Uuid;

pub fn family_id() -> Uuid {
    identify("dylan_family")
}

pub fn other_family_id() -> Uuid {
    identify("empty")
}

pub struct SignedIn {
    pub db: TestDb,
    pub state: AppState,
    pub storage: PathBuf,
    router: Router,
    cookie: String,
    token: String,
}

impl SignedIn {
    pub async fn new() -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let base = test_support::app_state(&db);
        let storage = std::env::temp_dir().join(format!("rsure-storage-{}", Uuid::new_v4()));
        let mut config = (*base.config).clone();
        config.data_dir = storage.clone();
        let state = AppState {
            config: Arc::new(config),
            ..base
        };
        let session = Session::create(
            &db,
            identify("family_admin"),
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
        let token = csrf::token(&state.config.secret_key_base, session.id);
        SignedIn {
            router: kernel::auth::protect(
                ui::context::layer(feat_splits::routes(), &state),
                &state,
            )
            .with_state(state.clone()),
            db,
            state,
            storage,
            cookie,
            token,
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::COOKIE, &self.cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// A form submission: `fields` are plain `(name, value)` pairs, encoded here.
    pub async fn form(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Response {
        self.form_accepting(method, path, fields, "text/html").await
    }

    pub async fn form_accepting(
        &self,
        method: Method,
        path: &str,
        fields: &[(&str, &str)],
        accept: &str,
    ) -> Response {
        let mut pairs = vec![("authenticity_token", self.token.as_str())];
        pairs.extend_from_slice(fields);
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &self.cookie)
                    .header(header::ACCEPT, accept)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(encode(&pairs)))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// A multipart upload with the CSRF token in the header, as Turbo sends it.
    pub async fn upload(&self, path: &str, parts: &[Part<'_>], accept: &str) -> Response {
        let boundary = "----rsure-test-boundary";
        let mut body: Vec<u8> = Vec::new();
        for part in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            match part.filename {
                Some(filename) => body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
                        part.name,
                        part.content_type.unwrap_or("application/octet-stream")
                    )
                    .as_bytes(),
                ),
                None => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", part.name)
                        .as_bytes(),
                ),
            }
            body.extend_from_slice(part.bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        self.router
            .clone()
            .oneshot(
                Request::post(path)
                    .header(header::COOKIE, &self.cookie)
                    .header(header::ACCEPT, accept)
                    .header("x-csrf-token", &self.token)
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    pub async fn delete(&self, path: &str, accept: &str) -> Response {
        self.form_accepting(Method::DELETE, path, &[], accept).await
    }
}

impl Drop for SignedIn {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.storage);
    }
}

/// A part of a multipart body.
pub struct Part<'a> {
    pub name: &'a str,
    pub filename: Option<&'a str>,
    pub content_type: Option<&'a str>,
    pub bytes: &'a [u8],
}

pub fn file<'a>(name: &'a str, content_type: &'a str, bytes: &'a [u8]) -> Part<'a> {
    Part {
        name,
        filename: Some("test.txt"),
        content_type: Some(content_type),
        bytes,
    }
}

pub fn field<'a>(name: &'a str, value: &'a str) -> Part<'a> {
    Part {
        name,
        filename: None,
        content_type: None,
        bytes: value.as_bytes(),
    }
}

fn encode(pairs: &[(&str, &str)]) -> String {
    fn escape(text: &str) -> String {
        text.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect()
    }
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", escape(k), escape(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string()
}

/// The flash a redirect left, as `(notice, alert)`.
pub fn flash(response: &Response) -> (Option<String>, Option<String>) {
    let jar = SignedCookieJar::from_headers(
        &{
            let mut headers = axum::http::HeaderMap::new();
            for value in response.headers().get_all(header::SET_COOKIE) {
                let cookie = value
                    .to_str()
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap()
                    .to_string();
                headers.append(header::COOKIE, cookie.parse().unwrap());
            }
            headers
        },
        cookie_key("test-secret-key-base"),
    );
    let (_, flash) = kernel::auth::flash::take(jar);
    (flash.notice, flash.alert)
}

pub fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

// ------------------------------------------------------------------ records

/// A transaction entry: `EntriesTestHelper#create_transaction`.
pub struct Created {
    pub entry_id: Uuid,
    pub transaction_id: Uuid,
}

pub async fn create_transaction(db: &TestDb, account: &str, name: &str, amount: i64) -> Created {
    create_transaction_in(db, identify(account), name, Decimal::from(amount), "USD").await
}

pub async fn create_transaction_in(
    db: &TestDb,
    account_id: Uuid,
    name: &str,
    amount: Decimal,
    currency: &str,
) -> Created {
    let now = Utc::now().naive_utc();
    let transaction_id = Uuid::new_v4();
    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transactions (id, kind, created_at, updated_at) VALUES ($1, 'standard', $2, $2)",
    )
    .bind(transaction_id)
    .bind(now)
    .execute(&**db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
           entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Transaction', $7, $8, $8)",
    )
    .bind(entry_id)
    .bind(account_id)
    .bind(amount)
    .bind(currency)
    .bind(NaiveDate::from_ymd_opt(2026, 3, 10).unwrap())
    .bind(name)
    .bind(transaction_id)
    .bind(now)
    .execute(&**db)
    .await
    .unwrap();
    Created {
        entry_id,
        transaction_id,
    }
}

pub fn part(name: &str, amount: i64) -> SplitPart {
    SplitPart {
        name: name.to_string(),
        amount: Decimal::from(amount),
        notes: None,
        category_id: None,
        merchant_id: None,
        tag_ids: Vec::new(),
        excluded: false,
    }
}

/// `@entry.split!(parts)`, through the service: the ids of the parts, in order.
pub async fn split(app: &SignedIn, entry_id: Uuid, parts: &[SplitPart]) -> Vec<Uuid> {
    assert!(
        feat_splits::service::split_once(&app.state, family_id(), entry_id, parts, false)
            .await
            .unwrap()
    );
    children(&app.db, entry_id).await
}

pub async fn children(db: &TestDb, entry_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM entries WHERE parent_entry_id = $1 ORDER BY created_at, id")
        .bind(entry_id)
        .fetch_all(&**db)
        .await
        .unwrap()
}

pub async fn entry_count(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM entries")
        .fetch_one(&**db)
        .await
        .unwrap()
}

pub async fn excluded(db: &TestDb, entry_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT excluded FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

pub async fn transaction_of(db: &TestDb, entry_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

/// `link_split_part_to_loan`: the part is the outflow leg of a transfer to the loan account.
pub async fn link_split_part_to_loan(db: &TestDb, part_entry: Uuid, status: &str) -> (Uuid, Uuid) {
    let (amount, currency): (Decimal, String) =
        sqlx::query_as("SELECT amount, currency FROM entries WHERE id = $1")
            .bind(part_entry)
            .fetch_one(&**db)
            .await
            .unwrap();
    let loan = create_transaction_in(db, identify("loan"), "Payment", -amount, &currency).await;
    let part_transaction = transaction_of(db, part_entry).await;
    let transfer_id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO transfers (id, inflow_transaction_id, outflow_transaction_id, status, amount, \
           created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6)",
    )
    .bind(transfer_id)
    .bind(loan.transaction_id)
    .bind(part_transaction)
    .bind(status)
    .bind(amount.abs())
    .bind(now)
    .execute(&**db)
    .await
    .unwrap();
    (transfer_id, loan.transaction_id)
}
