//! Per-request values Rails components read from the view context: the CSRF token for
//! `button_to`, and the `Turbo-Frame` request header. Set once per request with [`layer`]
//! (or [`scope`] in a handler); components read it with [`csrf_token`] and [`turbo_frame_request_id`].

use std::{cell::RefCell, future::Future};

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use kernel::AppState;
use kernel::auth::CurrentUser;

#[derive(Clone, Debug, Default)]
pub struct RenderContext {
    pub csrf_token: Option<String>,
    pub turbo_frame_request_id: Option<String>,
}

tokio::task_local! {
    static CONTEXT: RenderContext;
}

thread_local! {
    static SYNC_CONTEXT: RefCell<Option<RenderContext>> = const { RefCell::new(None) };
}

/// Runs `future` with `context` as the current request context.
pub async fn scope<F: Future>(context: RenderContext, future: F) -> F::Output {
    CONTEXT.scope(context, future).await
}

/// Runs plain code with `context` as the current request context (tests, background rendering).
pub fn sync_scope<R>(context: RenderContext, f: impl FnOnce() -> R) -> R {
    let previous = SYNC_CONTEXT.with(|c| c.replace(Some(context)));
    let result = f();
    SYNC_CONTEXT.with(|c| *c.borrow_mut() = previous);
    result
}

pub fn current() -> RenderContext {
    CONTEXT
        .try_with(|c| c.clone())
        .ok()
        .or_else(|| SYNC_CONTEXT.with(|c| c.borrow().clone()))
        .unwrap_or_default()
}

/// Route layer for pages that render forms: scopes the request's context to its signed-in user's
/// CSRF token (when `kernel::auth::protect` has resolved one) and its `Turbo-Frame` header.
pub fn layer(router: Router<AppState>, state: &AppState) -> Router<AppState> {
    router.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        scope_request,
    ))
}

async fn scope_request(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let csrf_token = request
        .extensions()
        .get::<CurrentUser>()
        .map(|current| current.csrf_token(&state.config.secret_key_base));
    let turbo_frame_request_id = request
        .headers()
        .get("turbo-frame")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    scope(
        RenderContext {
            csrf_token,
            turbo_frame_request_id,
        },
        next.run(request),
    )
    .await
}

pub fn csrf_token() -> Option<String> {
    current().csrf_token
}

pub fn turbo_frame_request_id() -> Option<String> {
    current().turbo_frame_request_id
}
