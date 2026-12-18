//! Request and response helpers shared by the tags and merchants pages: the submitted fields, the
//! flash a redirect carries, Sure's `redirect_back_or_to` and `safe_return_to`, Turbo Stream
//! answers, the JSON error body, and the layout choice (a Turbo Frame request renders the bare
//! body, as `turbo_frame_request?` does in Sure).

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{CurrentUser, cookie_key};
use ui::html::Html;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

/// A submitted form, as ordered `(name, value)` pairs. Rails' bracketed names (`tag[name]`) and
/// repeated keys (`source_ids[]`) stay as submitted.
pub(crate) type Fields = Vec<(String, String)>;

/// The last value submitted for `name`, as Rails' params keep the last of a repeated scalar.
pub(crate) fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Every value submitted for `name`, in order (`source_ids[]`).
pub(crate) fn values<'a>(fields: &'a Fields, name: &str) -> Vec<&'a str> {
    fields
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// A submitted value that is present once blanks are dropped (Rails' `presence`).
pub(crate) fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// A field that is present but does not hold a UUID. Rails would fail to find the record it names,
/// so the request is refused rather than read as an absent value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MalformedUuid;

/// A UUID field: `None` when absent or blank, `MalformedUuid` when it does not parse.
pub(crate) fn uuid_field(fields: &Fields, name: &str) -> Result<Option<Uuid>, MalformedUuid> {
    match non_blank(field(fields, name)) {
        None => Ok(None),
        Some(value) => Uuid::parse_str(value).map(Some).map_err(|_| MalformedUuid),
    }
}

/// The response to a request whose UUID field does not parse.
pub(crate) fn malformed_uuid() -> Response {
    StatusCode::BAD_REQUEST.into_response()
}

/// The signed cookie jar of the request, which carries the flash.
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

/// `safe_return_to`: a `return_to` that stays on this site, a path starting with one slash.
pub(crate) fn safe_return_to(return_to: Option<&str>) -> Option<&str> {
    let path = return_to?;
    let unsafe_char = path.chars().any(|c| c.is_whitespace() || c.is_control());
    (!unsafe_char && path.starts_with('/') && !path.starts_with("//") && !path.contains("://"))
        .then_some(path)
}

/// Which layout a page renders in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    /// `layout "application"`.
    Application,
    /// `render layout: "settings"`.
    Settings,
}

/// The response for a page. Inside a Turbo Frame it is the bare body; otherwise the body goes
/// into the layout. The flash the previous request left is shown and cleared on a full page only,
/// so a frame never takes the notice meant for the page.
pub(crate) async fn page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    shell: Shell,
    mut page: Page,
    status: StatusCode,
) -> Response {
    if ui::context::turbo_frame_request_id().is_some() {
        return (status, HtmlResponse(page.body.0)).into_response();
    }
    let jar = cookies(headers, state);
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let html: Html = match shell {
        Shell::Application => layout.application(&page),
        Shell::Settings => {
            page.settings_nav = ui::layouts::settings_nav(path);
            layout.settings(&page)
        }
    };
    (jar, (status, HtmlResponse(html.0))).into_response()
}

/// A Turbo Stream response that redirects the browser (`turbo_stream.action(:redirect, path)`).
pub(crate) fn turbo_stream_redirect(path: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!("<turbo-stream action=\"redirect\" target=\"{path}\"></turbo-stream>"),
    )
        .into_response()
}

/// Whether the request accepts a Turbo Stream answer (Turbo's form submissions do).
pub(crate) fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// A `422 Unprocessable Entity` JSON body with the Rails shape `{ "errors": [...] }`.
pub(crate) fn json_errors(messages: &[String]) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        axum::Json(serde_json::json!({ "errors": messages })),
    )
        .into_response()
}
