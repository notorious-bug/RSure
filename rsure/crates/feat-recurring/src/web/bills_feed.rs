//! `BillsFeedsController` (`GET /bills_feed/:token`): a read-only iCal feed of the upcoming bills, for
//! calendar apps. Sessionless, so the token carries the access: a signed pair of the member's id and
//! a stamp of the family's stored feed token. Resetting the stored token changes the stamp and so
//! revokes every link at once; the preview gate and the family's recurring switch are checked on
//! every request, so a retained link dies as soon as either turns off.
//!
//! Sure signs the pair with `Rails.application.message_verifier("bills-user-feed")`. RSure keeps the
//! same payload and purpose, signed with HMAC-SHA256 under a key derived from the app secret, as
//! `base64url(json([user_id, stamp])) "--" hex(hmac)`.
//!
//! Sure's feed has no line folding; the escaping is `escape_ical` below.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use kernel::AppError;
use kernel::AppState;
use kernel::db::Db;
use kernel::i18n::t_in;
use kernel::models::{Family, User};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::web::bills::data;
use crate::web::bills::row::Row;

/// Days ahead the feed lists occurrences (`HORIZON_DAYS`).
pub const HORIZON_DAYS: i64 = 90;

/// The purpose the token is signed for, as Sure's `message_verifier("bills-user-feed")`.
const PURPOSE: &str = "bills-user-feed";

/// The feed route.
pub fn routes() -> Router<AppState> {
    Router::new().route("/bills_feed/{token}", get(show))
}

fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

/// `GET /bills_feed/:token`: the feed, or 404 for any token that is not a live member's.
pub async fn show(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Result<Response, AppError> {
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let Some((user_id, stamp)) = verify(&state.config.secret_key_base, &token) else {
        return Ok(not_found());
    };
    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(internal)?;
    let Some(user) = user else {
        return Ok(not_found());
    };
    let family: Option<Family> = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(user.family_id)
        .fetch_optional(&state.db)
        .await
        .map_err(internal)?;
    let Some(family) = family else {
        return Ok(not_found());
    };
    let live_stamp = family
        .bills_feed_token
        .as_deref()
        .filter(|token| !token.is_empty())
        .map(stamp_of);
    if live_stamp.as_deref() != Some(stamp.as_str()) {
        return Ok(not_found());
    }
    // Preview-gated like every bills surface: the member the token names decides.
    if !user.preferences().preview_features_enabled() || family.recurring_transactions_disabled {
        return Ok(not_found());
    }

    let timezone = family.timezone.clone().unwrap_or_else(|| "UTC".to_string());
    let today = kernel::period::today_in(&timezone);
    let currency = family
        .currency
        .clone()
        .filter(|currency| !currency.is_empty())
        .unwrap_or_else(|| "USD".to_string());
    let occurrences: Vec<kernel::models::RecurringOccurrence> = sqlx::query_as(
        "SELECT o.* FROM recurring_occurrences o \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE o.family_id = $1 AND o.status = 'scheduled' AND rt.status = 'active' \
           AND rt.amount > 0 AND o.due_on BETWEEN $2 AND $3 \
         ORDER BY o.due_on, o.id",
    )
    .bind(family.id)
    .bind(today)
    .bind(today + chrono::Duration::days(HORIZON_DAYS))
    .fetch_all(&state.db)
    .await
    .map_err(internal)?;
    let rows = data::rows_for(&state.db, family.id, occurrences, today, &currency)
        .await
        .map_err(internal)?;

    let locale = family
        .locale
        .clone()
        .filter(|locale| !locale.is_empty())
        .unwrap_or_else(|| "en".to_string());
    let body = ical(&rows, &locale, Utc::now().naive_utc());
    Ok((
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8")],
        body,
    )
        .into_response())
}

/// The feed's text (`BillsFeedsController#to_ical`): one event per occurrence, then the calendar's
/// closing line, with the blank line Sure's heredoc leaves before it.
pub fn ical(rows: &[Row], locale: &str, now: chrono::NaiveDateTime) -> String {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let mut events = String::new();
    for row in rows {
        let amount = kernel::money::Money::new(row.expected, &row.occurrence.currency).format();
        events.push_str(&format!(
            "BEGIN:VEVENT\nUID:{id}@sure-bills\nDTSTAMP:{stamp}\nDTSTART;VALUE=DATE:{start}\nSUMMARY:{summary} ({amount})\nEND:VEVENT\n",
            id = row.occurrence.id,
            start = row.effective_due_on().format("%Y%m%d"),
            summary = escape_ical(&row.display_name()),
            amount = escape_ical(&amount),
        ));
    }
    format!(
        "BEGIN:VCALENDAR\nVERSION:2.0\nPRODID:-//Sure//Bills//EN\nX-WR-CALNAME:{name}\n{events}\nEND:VCALENDAR\n",
        name = escape_ical(&t_in(locale, "bills.feed.calendar_name")),
    )
}

/// `escape_ical`: backslashes doubled; commas and semicolons escaped; newlines become spaces.
pub fn escape_ical(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace(';', "\\;")
        .replace('\n', " ")
}

/// The stamp of a family token: the first 16 hex digits of its SHA-256 (`bills_feed_stamp`).
pub fn stamp_of(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))[..16].to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

fn mac_for(secret: &str) -> Hmac<Sha256> {
    // Sure derives the verifier key from the app secret and the purpose; HMAC takes keys of any length.
    let mut key_mac =
        <Hmac<Sha256>>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    key_mac.update(PURPOSE.as_bytes());
    let key = key_mac.finalize().into_bytes();
    <Hmac<Sha256>>::new_from_slice(&key).expect("HMAC accepts keys of any length")
}

fn sign(secret: &str, payload: &str) -> String {
    let mut mac = mac_for(secret);
    mac.update(payload.as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// Mints a member's feed token for the family's current stored token (`bills_feed_token_for`).
pub fn token_for(secret: &str, user_id: Uuid, family_token: &str) -> String {
    let payload = URL_SAFE_NO_PAD
        .encode(serde_json::json!([user_id.to_string(), stamp_of(family_token)]).to_string());
    let signature = sign(secret, &payload);
    format!("{payload}--{signature}")
}

/// Checks a feed token and returns the member and stamp it names; `None` for a forged or old token.
pub fn verify(secret: &str, token: &str) -> Option<(Uuid, String)> {
    let (payload, signature) = token.rsplit_once("--")?;
    // Constant-time comparison (`ActiveSupport::SecurityUtils.secure_compare` in Sure).
    let signature = unhex(signature)?;
    let mut mac = mac_for(secret);
    mac.update(payload.as_bytes());
    mac.verify_slice(&signature).ok()?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let items = value.as_array()?;
    let user_id = Uuid::parse_str(items.first()?.as_str()?).ok()?;
    let stamp = items.get(1)?.as_str()?.to_string();
    Some((user_id, stamp))
}

/// A fresh family feed token: 32 random bytes, URL-safe.
pub fn new_family_token() -> String {
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `bills_feed_token!`: the family's token, generated on first use.
pub async fn ensure_token(db: &Db, family_id: Uuid) -> Result<String, AppError> {
    let current: Option<String> =
        sqlx::query_scalar("SELECT bills_feed_token FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await
            .map_err(internal)?;
    match current.filter(|token| !token.is_empty()) {
        Some(token) => Ok(token),
        None => reset_token(db, family_id).await,
    }
}

/// `reset_bills_feed_token!`: a new token, which revokes every previously shared link.
pub async fn reset_token(db: &Db, family_id: Uuid) -> Result<String, AppError> {
    let token = new_family_token();
    sqlx::query("UPDATE families SET bills_feed_token = $2, updated_at = now() WHERE id = $1")
        .bind(family_id)
        .bind(&token)
        .execute(db)
        .await
        .map_err(internal)?;
    Ok(token)
}
