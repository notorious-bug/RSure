//! Request and response helpers for the rules pages: submitted fields, flash redirects,
//! `redirect_back_or_to`, and the layout choice (a Turbo Frame request renders the bare body).

use axum::extract::{FromRequest, Request};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{CurrentUser, cookie_key};
use ui::html::Html;
use ui::layouts::{Layout, Page};

/// A submitted form, as ordered `(name, value)` pairs. Rails' bracketed names and repeated keys
/// (`items[]`) stay as submitted.
pub(super) type Fields = Vec<(String, String)>;

/// The last value submitted for `name`.
pub(super) fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Every value submitted for `name`, in order.
pub(super) fn values<'a>(fields: &'a Fields, name: &str) -> Vec<&'a str> {
    fields
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// The fields of a request body: a urlencoded form, or the JSON body the sortable list sends
/// (`{"items": [...]}` becomes repeated `items[]` fields).
pub(super) struct Body(pub Fields);

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let is_json = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("json"));
        if is_json {
            let axum::Json(value): axum::Json<serde_json::Value> =
                axum::Json::from_request(request, state)
                    .await
                    .map_err(IntoResponse::into_response)?;
            return Ok(Body(json_fields(&value)));
        }
        let axum::extract::Form(fields): axum::extract::Form<Fields> =
            axum::extract::Form::from_request(request, state)
                .await
                .map_err(IntoResponse::into_response)?;
        Ok(Body(fields))
    }
}

fn json_fields(value: &serde_json::Value) -> Fields {
    let mut fields = Fields::new();
    if let Some(object) = value.as_object() {
        for (key, value) in object {
            match value {
                serde_json::Value::Array(items) => {
                    for item in items {
                        if let Some(text) = scalar_text(item) {
                            fields.push((format!("{key}[]"), text));
                        }
                    }
                }
                other => {
                    if let Some(text) = scalar_text(other) {
                        fields.push((key.clone(), text));
                    }
                }
            }
        }
    }
    fields
}

fn scalar_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        serde_json::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn cookies(headers: &HeaderMap, state: &AppState) -> SignedCookieJar {
    SignedCookieJar::from_headers(headers, cookie_key(&state.config.secret_key_base))
}

/// `redirect_to path`, a 302.
pub(super) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// Redirects to `path` and leaves `flash` for the page it lands on.
pub(super) fn redirect_with(
    headers: &HeaderMap,
    state: &AppState,
    path: &str,
    flash: &Flash,
) -> Response {
    (flash::set(cookies(headers, state), flash), redirect(path)).into_response()
}

/// `redirect_back_or_to path`: back to the page on this host that sent the request.
pub(super) fn back_or(headers: &HeaderMap, fallback: &str) -> String {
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

/// A Turbo Stream response that redirects the browser (`turbo_stream.action(:redirect, path)`).
pub(super) fn turbo_stream_redirect(path: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!("<turbo-stream action=\"redirect\" target=\"{path}\"></turbo-stream>"),
    )
        .into_response()
}

/// Whether the request accepts a Turbo Stream answer.
pub(super) fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// Which layout a page renders in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shell {
    Application,
    Settings,
}

/// The response for a page: the bare body inside a Turbo Frame, otherwise the body in the layout.
/// The flash is shown and cleared on a full page only.
pub(super) async fn page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    shell: Shell,
    page: Page,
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
        Shell::Settings => layout.settings(&page),
    };
    (jar, (status, HtmlResponse(html.0))).into_response()
}

pub(super) fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}
