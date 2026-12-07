//! CSRF protection for signed-in requests (Rails' `verify_authenticity_token`).
//!
//! Every session has one token, derived from the secret key base and the session id, so it needs
//! no storage and stops working when the session ends. A form carries it in `authenticity_token`
//! and Turbo or `fetch` in `X-CSRF-Token`. Multipart forms must use the header, as the body is not
//! parsed. Requests with no signed-in user are not checked: there is nothing to protect yet, and
//! the session cookie is `SameSite=Lax`.

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::extract::{Form, FromRequest, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

use super::CurrentUser;
use crate::AppState;

pub const HEADER: &str = "x-csrf-token";
pub const FORM_FIELD: &str = "authenticity_token";
const MAX_FORM_BYTES: usize = 2 * 1024 * 1024;

fn mac(secret_key_base: &str, session_id: Uuid) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret_key_base.as_bytes())
        .expect("any key length");
    mac.update(format!("csrf:{session_id}").as_bytes());
    mac
}

/// The token to put in forms and in the `csrf-token` meta tag of a session.
pub fn token(secret_key_base: &str, session_id: Uuid) -> String {
    mac(secret_key_base, session_id)
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn valid(secret_key_base: &str, session_id: Uuid, candidate: &str) -> bool {
    let Some(bytes) = decode_hex(candidate.trim()) else {
        return false;
    };
    mac(secret_key_base, session_id)
        .verify_slice(&bytes)
        .is_ok()
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

impl CurrentUser {
    pub fn csrf_token(&self, secret_key_base: &str) -> String {
        token(secret_key_base, self.session.id)
    }
}

/// Route layer, applied after [`super::require_login`]: unsafe methods need a valid token or
/// get `422 Unprocessable Entity`, like Rails' `InvalidAuthenticityToken`.
pub async fn verify_csrf(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    );
    let Some(session_id) = request
        .extensions()
        .get::<CurrentUser>()
        .map(|current| current.session.id)
    else {
        return next.run(request).await;
    };
    if safe {
        return next.run(request).await;
    }
    let secret = state.config.secret_key_base.as_str();

    let from_header = request
        .headers()
        .get(HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| valid(secret, session_id, value));
    if from_header {
        return next.run(request).await;
    }

    let is_form = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    if !is_form {
        return rejected();
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_FORM_BYTES).await else {
        return rejected();
    };
    let probe = Request::builder()
        .method(Method::POST)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(bytes.clone()))
        .expect("a static request");
    let fields = Form::<HashMap<String, String>>::from_request(probe, &()).await;
    let from_form = fields.is_ok_and(|Form(fields)| {
        fields
            .get(FORM_FIELD)
            .is_some_and(|value| valid(secret, session_id, value))
    });
    if from_form {
        next.run(Request::from_parts(parts, Body::from(bytes)))
            .await
    } else {
        rejected()
    }
}

fn rejected() -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        "Can't verify CSRF token authenticity.",
    )
        .into_response()
}
