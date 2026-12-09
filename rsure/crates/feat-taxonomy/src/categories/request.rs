//! Request helpers shared by the categories controllers: the flash cookie, redirects, the viewer's
//! role and the form fields Rails' bracketed names map to.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::SignedCookieJar;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{CurrentUser, cookie_key};
use kernel::models::Role;
use uuid::Uuid;

/// A submitted form, as ordered `(name, value)` pairs. Rails' bracketed names (`category[name]`)
/// and repeated keys (`source_ids[]`) stay as submitted.
pub(super) type Fields = Vec<(String, String)>;

/// The signed cookie jar of the request, for the flash.
pub(super) fn cookies(headers: &HeaderMap, state: &AppState) -> SignedCookieJar {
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

/// The first value of a field, or `None` when it is absent.
pub(super) fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Every value of a repeated field, in submission order.
pub(super) fn values<'a>(fields: &'a Fields, name: &str) -> Vec<&'a str> {
    fields
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// A UUID field: `None` when absent or blank, an error value when it does not parse.
pub(super) fn uuid_field(fields: &Fields, name: &str) -> Result<Option<Uuid>, ()> {
    match field(fields, name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => Ok(None),
        Some(value) => Uuid::parse_str(value).map(Some).map_err(|_| ()),
    }
}

/// `Current.user.role` admin or super admin: the roles that may lock the taxonomy.
pub(super) fn is_admin(current: &CurrentUser) -> bool {
    matches!(current.user.role, Role::Admin | Role::SuperAdmin)
}

/// Guests have read-only access to the taxonomy.
pub(super) fn is_guest(current: &CurrentUser) -> bool {
    current.user.role == Role::Guest
}

/// The response to a write a role may not make: back to the accounts page with an alert.
pub(super) fn not_permitted(headers: &HeaderMap, state: &AppState) -> Response {
    let alert = Flash::alert(ui::i18n::t("categories.not_permitted"));
    redirect_with(headers, state, "/accounts", &alert)
}
