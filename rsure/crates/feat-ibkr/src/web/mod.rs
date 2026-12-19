//! The HTTP layer of the IBKR screens: the `/ibkr_items` routes, the Settings → Providers page
//! with its IBKR panel, and the connection card. Ports `IbkrItemsController`, the provider panel
//! and `ibkr_items/_ibkr_item`.

mod card;
mod items;
mod panel;
mod providers;
mod queries;
mod setup;
mod turbo;

use axum::Router;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::Role;

pub use card::{ConnectionCard, provider_cards, render_card};

/// The page the Providers panel lives on, and the page a deleted connection returns to.
pub const PROVIDERS_PATH: &str = "/settings/providers";
/// Sure's `accounts_path`.
pub const ACCOUNTS_PATH: &str = "/accounts";

/// The DOM id of the panel that the form responses replace (`ibkr-providers-panel`).
pub const PANEL_ID: &str = "ibkr-providers-panel";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PROVIDERS_PATH, get(providers::show))
        .route("/ibkr_items", post(items::create))
        .route("/ibkr_items/select_accounts", get(setup::select_accounts))
        .route(
            "/ibkr_items/select_existing_account",
            get(setup::select_existing_account),
        )
        .route(
            "/ibkr_items/link_existing_account",
            post(setup::link_existing_account),
        )
        .route(
            "/ibkr_items/{id}",
            patch(items::update)
                .put(items::update)
                .delete(items::destroy),
        )
        .route("/ibkr_items/{id}/sync", post(items::sync))
        .route(
            "/ibkr_items/{id}/setup_accounts",
            get(setup::setup_accounts),
        )
        .route(
            "/ibkr_items/{id}/complete_account_setup",
            post(setup::complete_account_setup),
        )
}

/// `User#admin?`: an admin or a super admin.
fn is_admin(current: &CurrentUser) -> bool {
    matches!(current.user.role, Role::Admin | Role::SuperAdmin)
}

/// The signed-in admin of an `/ibkr_items` action (`ApplicationController#require_admin!`): anyone
/// else is sent to the accounts page with an alert, or refused outright outside HTML.
pub(crate) struct Admin(pub(crate) CurrentUser);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let current = CurrentUser::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        if is_admin(&current) {
            return Ok(Self(current));
        }
        let accept = parts
            .headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if accept.contains("text/vnd.turbo-stream.html") || accept.contains("application/json") {
            return Err(StatusCode::FORBIDDEN.into_response());
        }
        let jar = SignedCookieJar::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Err(turbo::redirect_with(
            jar,
            &Flash::alert(ui::i18n::t("shared.require_admin")),
            ACCOUNTS_PATH,
            StatusCode::SEE_OTHER,
        ))
    }
}

/// The signed-in admin of the Providers page (`Settings::ProvidersController#ensure_admin`):
/// anyone else goes home with an alert.
pub(crate) struct SettingsAdmin(pub(crate) CurrentUser);

impl FromRequestParts<AppState> for SettingsAdmin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let current = CurrentUser::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        if is_admin(&current) {
            return Ok(Self(current));
        }
        let jar = SignedCookieJar::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Err(turbo::redirect_with(
            jar,
            &Flash::alert(ui::i18n::t("settings.providers.not_authorized")),
            "/",
            StatusCode::SEE_OTHER,
        ))
    }
}

/// `t(key)` for templates, as a view calls it: `{{ tx.get("ibkr_items.create.success") }}`.
pub struct Tx;

impl Tx {
    pub fn get(&self, key: &str) -> String {
        ui::i18n::t(key)
    }

    /// `t(key, **args)`, with each `%{name}` in the translation given its value.
    pub fn with(&self, key: &str, args: &[(&str, &str)]) -> String {
        let pairs: Vec<(&str, &dyn std::fmt::Display)> = args
            .iter()
            .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
            .collect();
        ui::i18n::t_with(key, &pairs)
    }
}

/// The `Turbo-Frame` header or a Turbo Stream `Accept`, which Sure's `turbo_panel_request?` checks.
pub fn is_panel_request(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key("turbo-frame") || turbo::accepts_stream(headers)
}
