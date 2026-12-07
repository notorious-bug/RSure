//! The `rsure` binary: mounts every crate's routes, jobs and hooks, and runs the server.
//! Feature crates never edit this file; they are all listed in `for_each_crate!`.

pub mod cli;
pub mod server;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use kernel::AppState;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::trace::TraceLayer;

/// Calls `$m!(crate_name)` for every crate that exposes `routes`, `register_jobs` and `register_hooks`.
macro_rules! for_each_crate {
    ($m:ident) => {
        $m!(ui);
        $m!(analytics);
        $m!(engine_balances);
        $m!(feat_accounts);
        $m!(feat_entries);
        $m!(feat_taxonomy);
        $m!(feat_transfers);
        $m!(feat_settings);
        $m!(feat_dashboard);
        $m!(feat_reports);
        $m!(feat_budgets);
        $m!(feat_recurring);
        $m!(feat_investments);
        $m!(feat_loans);
        $m!(market_data);
    };
}

/// The feature crates' routes.
fn feature_routes() -> Router<AppState> {
    let mut router = Router::new();
    macro_rules! mount {
        ($c:ident) => {
            router = router.merge($c::routes());
        };
    }
    for_each_crate!(mount);
    router
}

/// Every crate's routes, plus the kernel's own (`/up`, `/streams/{signed_stream}`, PWA files).
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(kernel::routes())
        .merge(feature_routes())
}

pub fn registries() -> (kernel::jobs::Registry, kernel::hooks::Hooks) {
    let mut jobs = kernel::jobs::Registry::default();
    let mut hooks = kernel::hooks::Hooks::default();
    macro_rules! register {
        ($c:ident) => {
            $c::register_jobs(&mut jobs);
            $c::register_hooks(&mut hooks);
        };
    }
    for_each_crate!(register);
    (jobs, hooks)
}

/// The router with the layers every deployment wants: request tracing, and a panic in a handler
/// answered with a 500 page like Sure's, instead of a dropped connection.
pub fn with_layers(router: Router) -> Router {
    router
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(TraceLayer::new_for_http())
}

/// The whole application around a ready [`AppState`]. Feature pages run in the request's locale
/// and time zone; the health check, streams and PWA files don't touch the session.
pub fn app(state: AppState) -> Router {
    let features = feature_routes().layer(axum::middleware::from_fn_with_state(
        state.clone(),
        kernel::localize::localize,
    ));
    with_layers(
        Router::new()
            .merge(kernel::routes())
            .merge(features)
            .with_state(state),
    )
}

fn panic_response(panic: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a handler panicked".to_string());
    tracing::error!(panic = %message, "request failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Html(
            "<!DOCTYPE html><html><head><title>We're sorry, but something went wrong (500)</title></head>\
             <body><h1>We're sorry, but something went wrong.</h1>\
             <p>If you are the application owner check the logs for more information.</p></body></html>",
        ),
    )
        .into_response()
}
