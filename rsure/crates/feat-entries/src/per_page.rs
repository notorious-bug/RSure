//! The page size the user last chose on a list (Sure's `prev_transaction_page_params["per_page"]`,
//! kept on the session row). The global transactions page and the account activity feed share it:
//! a size chosen on either applies to both.

use kernel::AppState;
use uuid::Uuid;

/// The size stored on the session, if the user has chosen one.
pub async fn remembered(
    state: &AppState,
    session_id: Option<Uuid>,
) -> sqlx::Result<Option<String>> {
    let Some(session_id) = session_id else {
        return Ok(None);
    };
    let stored: Option<Option<String>> = sqlx::query_scalar(
        "SELECT prev_transaction_page_params->>'per_page' FROM sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_optional(&state.db)
    .await?;
    Ok(stored.flatten().filter(|value| !value.is_empty()))
}

/// Stores the size the user chose, merging it into the session's stored list parameters.
pub async fn remember(
    state: &AppState,
    session_id: Option<Uuid>,
    per_page: u32,
) -> sqlx::Result<()> {
    let Some(session_id) = session_id else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE sessions SET prev_transaction_page_params = \
           COALESCE(prev_transaction_page_params, '{}'::jsonb) || jsonb_build_object('per_page', $2::text) \
         WHERE id = $1",
    )
    .bind(session_id)
    .bind(per_page.to_string())
    .execute(&state.db)
    .await?;
    Ok(())
}
