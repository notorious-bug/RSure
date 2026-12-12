//! The `rsure` binary: mounts every crate's routes, jobs and hooks, and runs the server.
//! Feature crates never edit this file; they are all listed in `for_each_crate!`.

pub mod cli;
pub mod server;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Form, FromRequest, FromRequestParts, Request};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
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

/// The feature crates' routes that need a signed-in user. `ui`'s routes (assets, the design
/// page) are public and mounted by [`app`] outside [`kernel::auth::protect`].
fn feature_routes() -> Router<AppState> {
    let mut router = Router::new();
    macro_rules! mount {
        (ui) => {};
        ($c:ident) => {
            router = router.merge($c::routes());
        };
    }
    for_each_crate!(mount);
    router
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
    let public_settings = feat_settings::public_routes().route_layer(
        middleware::from_fn_with_state(state.clone(), kernel::auth::csrf::verify_csrf),
    );
    let features = kernel::auth::protect(ui::context::layer(feature_routes(), &state), &state)
        .merge(ui::context::layer(
            ui::routes().merge(public_settings),
            &state,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            kernel::localize::localize,
        ));
    with_layers(with_method_override(
        Router::new()
            .merge(kernel::routes())
            .merge(feat_recurring::public_routes())
            .merge(features)
            .fallback(home_before_dashboard)
            .with_state(state),
    ))
}

/// A mounted dashboard takes precedence. Until then, start at Accounts so the
/// usual site URL can still lead through first-run setup and sign-in.
async fn home_before_dashboard(
    axum::extract::State(state): axum::extract::State<AppState>,
    request: Request,
) -> Response {
    if request.uri().path() != "/" || !matches!(*request.method(), Method::GET | Method::HEAD) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (mut parts, _) = request.into_parts();
    match CurrentUser::from_request_parts(&mut parts, &state).await {
        Ok(_) => Redirect::to("/accounts").into_response(),
        Err(rejection) => rejection.into_response(),
    }
}

/// Largest form body the method override reads before routing.
const MAX_FORM_BYTES: usize = 2 * 1024 * 1024;

/// Rails' `_method` override: `button_to` and `form_with` send a POST with a hidden `_method`
/// field, and the route is the one that field names. The rewrite happens before routing, so it
/// picks the route; the body is passed on unchanged.
pub fn with_method_override(router: Router) -> Router {
    Router::new()
        .fallback_service(router)
        .layer(middleware::from_fn(method_override))
}

async fn method_override(request: Request, next: Next) -> Response {
    let is_form = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    if *request.method() != Method::POST || !is_form {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_FORM_BYTES).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    if let Some(method) = override_method(&bytes).await {
        parts.method = method;
    }
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

/// The method named by the last `_method` field, when it is one the forms use.
async fn override_method(bytes: &[u8]) -> Option<Method> {
    let probe = Request::builder()
        .method(Method::POST)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(bytes.to_vec()))
        .ok()?;
    let Form(fields) = Form::<Vec<(String, String)>>::from_request(probe, &())
        .await
        .ok()?;
    let (_, value) = fields.iter().rev().find(|(key, _)| key == "_method")?;
    match value.to_ascii_uppercase().as_str() {
        "PATCH" => Some(Method::PATCH),
        "PUT" => Some(Method::PUT),
        "DELETE" => Some(Method::DELETE),
        _ => None,
    }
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
