//! Session cookie, current user and family, CSRF tokens, flash messages and bcrypt passwords.

pub mod csrf;
mod current_user;
pub mod flash;
pub mod password;
pub mod throttle;
pub mod tokens;
pub mod users;

pub use current_user::{
    CurrentUser, Rejection, SESSION_COOKIE, cookie_key, require_login, session_cookie,
    sign_in_cookie, sign_out,
};

use axum::Router;

use crate::AppState;

/// The layers every signed-in feature route gets, as Rails' `authenticate_user!` and
/// `protect_from_forgery` apply to a controller: the session is resolved first (or the browser is
/// sent to sign in), then an unsafe request must carry its authenticity token.
pub fn protect(router: Router<AppState>, state: &AppState) -> Router<AppState> {
    router
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            csrf::verify_csrf,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_login,
        ))
}
