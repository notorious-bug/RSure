//! Request and response helpers of the transfers pages: the submitted fields, the flash a redirect
//! carries, Sure's `redirect_back_or_to` and `stream_redirect_*` (`StreamExtensions`), and the
//! layout choice (a Turbo Frame request renders the bare body, as `turbo_frame_request?` does).

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use ui::html::Html;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

/// A submitted form, as ordered `(name, value)` pairs. Rails' bracketed names (`transfer[amount]`)
/// and repeated keys (`transfer[tag_ids][]`) stay as submitted.
pub(crate) type Fields = Vec<(String, String)>;

/// The last value submitted for `name`, as Rails' params keep the last of a repeated scalar.
pub(crate) fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Every value submitted for `name`, in order.
pub(crate) fn values<'a>(fields: &'a Fields, name: &str) -> Vec<&'a str> {
    fields
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// A submitted value that is present once blanks are dropped (Rails' `presence`).
pub(crate) fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// A submitted UUID: `None` when absent, blank or not a UUID.
pub(crate) fn uuid_of(value: Option<&str>) -> Option<Uuid> {
    present(value).and_then(|value| Uuid::parse_str(value).ok())
}

/// The cookie jar of the request, which carries the flash.
pub(crate) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `redirect_back_or_to path, notice:` (or `alert:`): back to the page on this host that sent the
/// request, with the flash left for the page it lands on.
pub(crate) fn redirect_back_or_to(
    jar: SignedCookieJar,
    headers: &HeaderMap,
    fallback: &str,
    flash: &Flash,
) -> Response {
    let target = back_or(headers, fallback);
    (flash::set(jar, flash), redirect(&target)).into_response()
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

/// A Turbo Stream answer that redirects the browser (`turbo_stream.action(:redirect, path)`).
pub(crate) fn turbo_stream_redirect(path: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!("<turbo-stream action=\"redirect\" target=\"{path}\"></turbo-stream>"),
    )
        .into_response()
}

/// Sure's `stream_redirect_back_or_to`: a Turbo Stream redirect to the referring page, with the
/// flash left for the page it lands on.
pub(crate) fn stream_redirect_back_or_to(
    jar: SignedCookieJar,
    headers: &HeaderMap,
    fallback: &str,
    flash: &Flash,
) -> Response {
    let target = back_or(headers, fallback);
    (flash::set(jar, flash), turbo_stream_redirect(&target)).into_response()
}

/// Sure's `stream_redirect_to`: a Turbo Stream redirect, with no flash.
pub(crate) fn stream_redirect_to(url: &str) -> Response {
    turbo_stream_redirect(url)
}

/// The response for a page. Inside a Turbo Frame it is the bare body; otherwise the body goes into
/// the application layout. The flash the previous request left is shown and cleared on a full page
/// only, so a frame never takes the notice meant for the page.
pub(crate) async fn page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    title: &str,
    body: Html,
    status: StatusCode,
) -> Response {
    if ui::context::turbo_frame_request_id().is_some() {
        return (jar, (status, HtmlResponse(body.0))).into_response();
    }
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let page = Page::new(body)
        .title(title)
        .breadcrumbs(&[("Home", Some("/")), ("Transactions", Some("/transactions"))]);
    let html = layout.application(&page);
    (jar, (status, HtmlResponse(html.0))).into_response()
}
