//! `SyncsController`: `POST /syncs/{id}/cancel`.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use uuid::Uuid;

use crate::syncer;

pub fn routes() -> Router<AppState> {
    Router::new().route("/syncs/{id}/cancel", post(cancel))
}

/// `Sync.for_family(family, resource_owner: user)`: the family's own syncs, and those of the
/// accounts the user owns or was shared. Provider connections' syncs are admin-managed and not
/// reachable here.
async fn reachable(state: &AppState, current: &CurrentUser, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS ( \
           SELECT 1 FROM syncs s WHERE s.id = $1 AND ( \
             (s.syncable_type = 'Family' AND s.syncable_id = $2) OR \
             (s.syncable_type = 'Account' AND s.syncable_id IN ( \
                SELECT a.id FROM accounts a WHERE a.family_id = $2 AND ( \
                  a.owner_id = $3 OR EXISTS (SELECT 1 FROM account_shares sh \
                    WHERE sh.account_id = a.id AND sh.user_id = $3))))))",
    )
    .bind(id)
    .bind(current.family.id)
    .bind(current.user.id)
    .fetch_one(&state.db)
    .await
}

/// The text of a translation, or `fallback` while the locale files don't carry the key yet.
fn translated(key: &str, fallback: &str) -> String {
    let text = kernel::i18n::t(key);
    if text.is_empty() || text.contains(key) {
        fallback.to_string()
    } else {
        text
    }
}

/// `redirect_back_or_to accounts_path`: back to the page on this host that sent the request.
fn back_or_accounts(headers: &HeaderMap) -> String {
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
    "/accounts".to_string()
}

async fn cancel(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    match reachable(&state, &current, id).await {
        Ok(true) => {}
        Ok(false) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return kernel::error::AppError(error.into()).into_response(),
    }
    let flash = match syncer::request_cancel(&state, id).await {
        Ok(true) => Flash::notice(translated(
            "syncs.cancel.cancelled",
            "Sync cancelled. Anything already synced is kept; queued work was stopped.",
        )),
        Ok(false) => Flash::alert(translated(
            "syncs.cancel.not_cancellable",
            "This sync has already finished.",
        )),
        Err(error) => return kernel::error::AppError(error).into_response(),
    };
    let jar = flash::set(jar, &flash);
    (
        jar,
        (
            StatusCode::FOUND,
            [(header::LOCATION, back_or_accounts(&headers))],
        ),
    )
        .into_response()
}
