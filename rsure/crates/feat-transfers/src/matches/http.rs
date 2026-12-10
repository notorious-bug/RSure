//! Request and response helpers of the match pages: the submitted fields, the flash a redirect
//! carries, Sure's `redirect_back_or_to`, and the layout choice (a Turbo Frame request renders the
//! bare body). Private to this crate; the same shapes live in `feat-taxonomy`'s `http` module.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{CurrentUser, cookie_key};
use ui::html::Html;
use ui::layouts::{Layout, Page};

/// A submitted form as ordered `(name, value)` pairs; repeated keys (`transfer_ids[]`) stay.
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

fn cookies(headers: &HeaderMap, state: &AppState) -> SignedCookieJar {
    SignedCookieJar::from_headers(headers, cookie_key(&state.config.secret_key_base))
}

/// `redirect_to path`, a 302.
pub(crate) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// Redirects to `path` and leaves `flash` for the page it lands on.
pub(crate) fn redirect_with(
    headers: &HeaderMap,
    state: &AppState,
    path: &str,
    flash: &Flash,
) -> Response {
    (flash::set(cookies(headers, state), flash), redirect(path)).into_response()
}

/// `redirect_back_or_to path`: back to the page on this host that sent the request.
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

/// The response for a settings-layout page (`render layout: "settings"`): the bare body inside a
/// Turbo Frame, otherwise the body in the layout. The flash the previous request left is shown and
/// cleared on a full page only.
pub(crate) async fn render_page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    page: Page,
    status: StatusCode,
) -> Response {
    if ui::context::turbo_frame_request_id().is_some() {
        return (status, HtmlResponse(page.body.0)).into_response();
    }
    let jar = cookies(headers, state);
    let (jar, notice) = flash::take(jar);
    let html: Html = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice)
        .settings(&page);
    (jar, (status, HtmlResponse(html.0))).into_response()
}

/// The hidden authenticity token every form of the page carries, empty when there is no session.
pub(crate) fn csrf_field() -> String {
    ui::context::csrf_token()
        .map(|token| {
            format!(
                "<input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\">",
                ui::html::escape(&token)
            )
        })
        .unwrap_or_default()
}

/// Whether the request accepts a Turbo Stream answer (Turbo's form submissions do).
pub(crate) fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// A Turbo Stream answer that removes the element with `dom_id` (`turbo_stream.remove`).
pub(crate) fn turbo_stream_remove(dom_id: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!("<turbo-stream action=\"remove\" target=\"{dom_id}\"></turbo-stream>"),
    )
        .into_response()
}

/// A dialog Turbo loads into the modal frame: the dialog alone.
pub(crate) fn modal_fragment(dialog: Html) -> Response {
    (StatusCode::OK, HtmlResponse(dialog.0)).into_response()
}
