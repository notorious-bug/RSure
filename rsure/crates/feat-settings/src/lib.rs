//! Sign-in, onboarding and settings.

mod auth;
mod helpers;
mod recovery;
mod reset;
mod settings;

use axum::Router;
use kernel::AppState;

pub fn public_routes() -> Router<AppState> {
    auth::public_routes().merge(recovery::public_routes())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(auth::routes())
        .merge(recovery::routes())
        .merge(settings::routes())
        .merge(helpers::routes())
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    reset::register_jobs(registry);
    kernel::mail::register_jobs(registry);
}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
