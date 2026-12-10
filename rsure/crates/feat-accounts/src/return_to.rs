//! Sure's `StoreLocation` and the `return_to` an account form's submit honours. A page opened with
//! `?return_to=` keeps that path for the next submit, so a form that does not carry the parameter
//! still goes back to where the user started.
//!
//! Sure keeps the value in the Rails session. RSure has no key/value session, so the value sits in
//! a signed cookie of its own, as the flash does, and is cleared as soon as a submit consumes it.

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::{Cookie, SameSite, SignedCookieJar};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kernel::AppState;

use crate::handlers::{Fields, cookies};

/// The cookie that holds the stored return_to. Its value is base64, so no cookie syntax is in it.
pub const COOKIE: &str = "_rsure_return_to";

/// Sure's `MAX_STORED_RETURN_TO_BYTES`: the session is a 4 KB cookie, so a longer target keeps only
/// its path.
const MAX_STORED_BYTES: usize = 1024;

/// Sure's `safe_return_to`: the value when it is a path on this site. It starts with one slash,
/// is not protocol-relative (`//host`, `/\host`) and has no control characters, so a crafted link
/// cannot send the user to another site.
pub fn safe(value: &str) -> Option<&str> {
    let rest = value.strip_prefix('/')?;
    let protocol_relative = rest.starts_with(['/', '\\']);
    (!protocol_relative && !value.chars().any(char::is_control)).then_some(value)
}

/// The `return_to` a page's query carries. The last of a repeated key wins, as Rails' params keep it.
pub(crate) fn query_value(query: &Fields) -> Option<&str> {
    query
        .iter()
        .rev()
        .find(|(key, _)| key == "return_to")
        .map(|(_, value)| value.as_str())
}

/// The cookie that keeps `value` (already checked with [`safe`]).
fn cookie(value: &str) -> Cookie<'static> {
    Cookie::build((COOKIE, URL_SAFE_NO_PAD.encode(value)))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .build()
}

/// The cookie removal that clears the stored return_to.
fn removal() -> Cookie<'static> {
    Cookie::build(COOKIE).path("/").build()
}

/// The stored return_to, when it still reads as a safe path.
fn stored(jar: &SignedCookieJar) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(jar.get(COOKIE)?.value()).ok()?;
    let value = String::from_utf8(bytes).ok()?;
    safe(&value).map(str::to_string)
}

/// Sure's `session.delete(:return_to)`: the stored return_to, cleared from the jar so a stale value
/// cannot reach a later flow.
pub fn take(jar: SignedCookieJar) -> (SignedCookieJar, Option<String>) {
    let value = stored(&jar);
    if jar.get(COOKIE).is_some() {
        (jar.remove(removal()), value)
    } else {
        (jar, value)
    }
}

/// Sure's `StoreLocation`, for a page the account forms render: a safe `return_to` on its query is
/// stored for the next submit. An unsafe one stores nothing and leaves an earlier value in place.
pub fn store(
    state: &AppState,
    headers: &HeaderMap,
    query: &Fields,
    response: Response,
) -> Response {
    let Some(value) = query_value(query).and_then(safe) else {
        return response;
    };
    let value = if value.len() > MAX_STORED_BYTES {
        value.split('?').next().unwrap_or(value)
    } else {
        value
    };
    let jar = cookies(headers, state);
    let jar = if value.len() <= MAX_STORED_BYTES {
        jar.add(cookie(value))
    } else {
        jar.remove(removal())
    };
    (jar, response).into_response()
}
