//! CSRF protection for signed-in requests (Rails' `verify_authenticity_token`).
//!
//! Every session has one token, derived from the secret key base and the session id, so it needs
//! no storage and stops working when the session ends. A form carries it in `authenticity_token`
//! and Turbo or `fetch` in `X-CSRF-Token`. Multipart forms must use the header, as the body is not
//! parsed. Browsers without a session (login, registration) use a random token from a signed
//! cookie instead, see [`anonymous_token`].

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

use axum_extra::extract::cookie::{Cookie, SameSite, SignedCookieJar};

use super::{CurrentUser, cookie_key};
use crate::AppState;

/// Cookie holding the token of a browser with no session.
pub const ANONYMOUS_COOKIE: &str = "csrf_token";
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

/// The token of a browser with no session yet, for the login and registration forms. It is a
/// random value kept in a signed cookie, so another site can't make the browser post a login for
/// an account it chose. Return the jar in the response that renders the form.
pub fn anonymous_token(jar: SignedCookieJar) -> (SignedCookieJar, String) {
    if let Some(existing) = jar.get(ANONYMOUS_COOKIE) {
        let value = existing.value().to_string();
        return (jar, value);
    }
    let value: String = rand::random::<[u8; 32]>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let cookie = Cookie::build((ANONYMOUS_COOKIE, value.clone()))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .build();
    (jar.add(cookie), value)
}

/// Compares in constant time.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |diff, (x, y)| diff | (x ^ y))
            == 0
}

/// Route layer: unsafe methods need a valid token or get `422 Unprocessable Entity`, like Rails'
/// `InvalidAuthenticityToken`. Signed-in requests (after [`super::require_login`]) are checked
/// against their session's token, all others against the cookie of [`anonymous_token`].
pub async fn verify_csrf(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    );
    if safe {
        return next.run(request).await;
    }
    let secret = state.config.secret_key_base.clone();
    let accepts: Box<dyn Fn(&str) -> bool + Send> = match request.extensions().get::<CurrentUser>()
    {
        Some(current) => {
            let session_id = current.session.id;
            Box::new(move |candidate| valid(&secret, session_id, candidate))
        }
        None => {
            let jar = SignedCookieJar::from_headers(
                request.headers(),
                cookie_key(&state.config.secret_key_base),
            );
            let expected = jar.get(ANONYMOUS_COOKIE).map(|c| c.value().to_string());
            Box::new(move |candidate| {
                expected
                    .as_deref()
                    .is_some_and(|expected| same(expected, candidate.trim()))
            })
        }
    };

    let from_header = request
        .headers()
        .get(HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(&accepts);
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
    let from_form =
        fields.is_ok_and(|Form(fields)| fields.get(FORM_FIELD).is_some_and(|value| accepts(value)));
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

/// The CSRF token for a page being rendered, for `Layout::csrf_token` and form fields: the
/// session's token for a signed-in request (after [`super::require_login`]), otherwise the
/// browser's anonymous one, created on first use. Return [`PageCsrf::into_parts`]'s jar in the
/// response so a new anonymous token reaches the browser.
pub struct PageCsrf {
    pub token: String,
    jar: SignedCookieJar,
}

impl PageCsrf {
    pub fn into_parts(self) -> (SignedCookieJar, String) {
        (self.jar, self.token)
    }
}

impl axum::extract::FromRequestParts<AppState> for PageCsrf {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = SignedCookieJar::from_headers(
            &parts.headers,
            cookie_key(&state.config.secret_key_base),
        );
        if let Some(current) = parts.extensions.get::<CurrentUser>() {
            return Ok(Self {
                token: current.csrf_token(&state.config.secret_key_base),
                jar,
            });
        }
        let (jar, token) = anonymous_token(jar);
        Ok(Self { token, jar })
    }
}
