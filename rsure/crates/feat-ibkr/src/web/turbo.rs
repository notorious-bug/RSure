//! Turbo Stream answers and redirects for the IBKR forms.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ui::html::escape;
use ui::layouts::parts;

/// Whether the request accepts a Turbo Stream answer.
pub fn accepts_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// The referer when it points at this host (Sure's `redirect_back_or_to` with `url_from`).
pub fn same_host_referer(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let referer = headers.get(header::REFERER)?.to_str().ok()?;
    let rest = referer
        .strip_prefix("http://")
        .or_else(|| referer.strip_prefix("https://"))?;
    let path = rest.strip_prefix(host)?;
    (path.is_empty() || path.starts_with('/') || path.starts_with('?')).then(|| referer.to_string())
}

/// A Turbo Stream response with the given status and streams.
pub fn stream(status: StatusCode, streams: &str) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            "text/vnd.turbo-stream.html; charset=utf-8",
        )],
        streams.to_string(),
    )
        .into_response()
}

/// `turbo_stream.replace(target, partial)`.
pub fn replace(target: &str, html: &str) -> String {
    format!(
        "<turbo-stream action=\"replace\" target=\"{}\"><template>{html}</template></turbo-stream>",
        escape(target)
    )
}

/// `turbo_stream.action(:redirect, url)`.
pub fn redirect(target: &str) -> String {
    format!(
        "<turbo-stream action=\"redirect\" target=\"{}\"></turbo-stream>",
        escape(target)
    )
}

/// The flash notification a stream appends to the notification tray (`flash_notification_stream_items`).
pub fn flash_stream(notice: Option<&str>, alert: Option<&str>) -> String {
    let mut html = String::new();
    if let Some(message) = notice.filter(|m| !m.is_empty()) {
        html.push_str(&parts::notice(message, None).0);
    }
    if let Some(message) = alert.filter(|m| !m.is_empty()) {
        html.push_str(&parts::alert(message).0);
    }
    if html.is_empty() {
        return String::new();
    }
    format!(
        "<turbo-stream action=\"append\" target=\"notification-tray\"><template>{html}</template></turbo-stream>"
    )
}

/// A redirect to `path` with `status`, carrying the flash cookie in `jar`.
pub fn redirect_with(
    jar: axum_extra::extract::cookie::SignedCookieJar,
    flash: &kernel::auth::flash::Flash,
    path: &str,
    status: StatusCode,
) -> Response {
    (
        kernel::auth::flash::set(jar, flash),
        (status, [(header::LOCATION, path.to_string())]),
    )
        .into_response()
}

/// A redirect to `path` with no flash.
pub fn redirect_to(path: &str, status: StatusCode) -> Response {
    (status, [(header::LOCATION, path.to_string())]).into_response()
}
