//! Request and response helpers the split and attachment pages share: Sure's
//! `redirect_back_or_to`, flash notices and Turbo Stream answers.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use ui::html::{Html, escape};
use ui::layouts::{Layout, Page, parts};

/// A submitted form, as ordered `(name, value)` pairs.
pub(crate) type Fields = Vec<(String, String)>;

pub(crate) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `redirect_to path, notice:` (or `alert:`): the flash waits for the page it lands on.
pub(crate) fn redirect_with(jar: SignedCookieJar, path: &str, flash: &Flash) -> Response {
    (flash::set(jar, flash), redirect(path)).into_response()
}

/// `redirect_back_or_to path, notice:`: back to the page on this host that sent the request.
pub(crate) fn redirect_back_or_to(
    jar: SignedCookieJar,
    headers: &HeaderMap,
    fallback: &str,
    flash: &Flash,
) -> Response {
    redirect_with(jar, &back_or(headers, fallback), flash)
}

/// The page on this host that sent the request (its `Referer`), else `fallback`.
pub(crate) fn back_or(headers: &HeaderMap, fallback: &str) -> String {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok());
    if let (Some(host), Some(referer)) = (host, referer)
        && let Some(rest) = referer
            .strip_prefix("http://")
            .or_else(|| referer.strip_prefix("https://"))
        && let Some(path) = rest.strip_prefix(host)
        && path.starts_with('/')
    {
        return path.to_string();
    }
    fallback.to_string()
}

/// Whether the request accepts a Turbo Stream answer (Turbo's form submissions do).
pub(crate) fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// `turbo_stream.replace target, partial`.
pub(crate) fn turbo_replace(target: &str, html: &Html) -> String {
    format!(
        "<turbo-stream action=\"replace\" target=\"{}\"><template>{html}</template></turbo-stream>",
        escape(target)
    )
}

/// `flash_notification_stream_items`: each message appended to the notification tray.
pub(crate) fn flash_stream(flash: &Flash) -> String {
    let mut html = String::new();
    if let Some(message) = flash.notice.as_deref().filter(|m| !m.is_empty()) {
        html.push_str(&parts::notice(message, None).0);
    }
    if let Some(message) = flash.alert.as_deref().filter(|m| !m.is_empty()) {
        html.push_str(&parts::alert(message).0);
    }
    if html.is_empty() {
        return String::new();
    }
    format!(
        "<turbo-stream action=\"append\" target=\"notification-tray\"><template>{html}</template></turbo-stream>"
    )
}

pub(crate) fn turbo_stream_response(body: String) -> Response {
    (
        [(
            header::CONTENT_TYPE,
            "text/vnd.turbo-stream.html; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// The response for a dialog: inside a Turbo Frame it is the bare dialog, otherwise it goes into
/// the application layout, with the flash the previous request left.
pub(crate) async fn dialog_page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    title: &str,
    body: Html,
) -> Response {
    if ui::context::turbo_frame_request_id().is_some() {
        return (jar, HtmlResponse(body.0)).into_response();
    }
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let page = Page::new(body)
        .title(title)
        .breadcrumbs(&[("Home", Some("/")), ("Transactions", Some("/transactions"))]);
    (jar, HtmlResponse(layout.application(&page).0)).into_response()
}
