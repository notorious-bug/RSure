//! Request and response helpers the household pages share.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::models::Role;
use ui::html::Html;
use ui::layouts::{Layout, Page};

pub(crate) const PROFILE: &str = "/settings/profile";

/// A submitted form, as `name[field]` keys to values.
pub(crate) type Fields = std::collections::HashMap<String, String>;

/// Sure's `Current.user.admin?`: admins and super admins.
pub(crate) fn admin(current: &CurrentUser) -> bool {
    matches!(current.user.role, Role::Admin | Role::SuperAdmin)
}

pub(crate) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `redirect_to path, notice:` (or `alert:`): the flash waits for the page it lands on.
pub(crate) fn redirect_with(jar: SignedCookieJar, path: &str, flash: &Flash) -> Response {
    (flash::set(jar, flash), redirect(path)).into_response()
}

/// The page on this host that sent the request (its `Referer`), else `fallback`
/// (`redirect_back_or_to`).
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
        .breadcrumbs(&[("Home", Some("/")), ("Profile", Some(PROFILE))]);
    (jar, HtmlResponse(layout.application(&page).0)).into_response()
}

/// The lowercase moniker the dialogs' subtitles use (`family_moniker_downcase`).
pub(crate) fn moniker_downcase(current: &CurrentUser) -> String {
    current.family.moniker.to_lowercase()
}

pub(crate) fn now() -> chrono::NaiveDateTime {
    chrono::Utc::now().naive_utc()
}
