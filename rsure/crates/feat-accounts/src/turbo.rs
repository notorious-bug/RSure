//! Turbo's answers to the account forms. A form submitted through Turbo is answered with a Turbo
//! Stream that redirects the browser (Sure's `turbo_stream.action(:redirect, url)`), so the page
//! the form was opened on is visited again as a refresh.

use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use ui::html::escape;

/// Whether the request accepts a Turbo Stream answer, as Turbo's form submits do.
pub fn accepts_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// Sure's `url_from(request.referer)`: the referer when it points at this host, else `None`. A
/// referer on another host is never followed.
pub fn same_host_referer(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let referer = headers.get(header::REFERER)?.to_str().ok()?;
    let rest = referer
        .strip_prefix("http://")
        .or_else(|| referer.strip_prefix("https://"))?;
    let path = rest.strip_prefix(host)?;
    (path.is_empty() || path.starts_with('/') || path.starts_with('?')).then(|| referer.to_string())
}

/// A Turbo Stream that redirects the browser to `target`.
pub fn redirect_stream(target: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!(
            "<turbo-stream action=\"redirect\" target=\"{}\"></turbo-stream>",
            escape(target)
        ),
    )
        .into_response()
}
