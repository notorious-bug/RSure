//! `HoldingLotsController` (Sure's app/controllers/holding_lots_controller.rb): the cost of one lot
//! of a holding's position. Only a lot a trade acquired is editable, the opening lot stays out of the
//! position's figure. A cost cannot be set while the provider supplies the position's cost, though a
//! cost set earlier can still be cleared. A change is restated into the holdings straight away.

use std::collections::HashMap;

use axum::Form;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{patch, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::HoldingLot;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::holding_lots::{set_manual_total_cost, unlock_cost};
use crate::engine::materializer::{Strategy, materialize_holdings};
use crate::web::holdings::{
    Failure, account_holdings_path, account_linked, holding_in_family, internal,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/holdings/{holding_id}/lots/{id}", patch(update))
        .route("/holdings/{holding_id}/lots/{id}/unlock", post(unlock))
}

/// `account_path(account, tab:)`.
pub(crate) fn account_path_with_tab(account_id: Uuid, tab: &str) -> String {
    format!("/accounts/{account_id}?tab={tab}")
}

/// A redirect that sets a flash, as Rails' `redirect_to ..., notice:`.
pub(crate) fn redirect_with_flash(jar: SignedCookieJar, target: &str, flash: &Flash) -> Response {
    (
        flash::set(jar, flash),
        (
            axum::http::StatusCode::FOUND,
            [(header::LOCATION, target.to_string())],
        ),
    )
        .into_response()
}

/// `set_lot`: the derived lot of the holding's security in its account (`HoldingLot.derived`).
async fn derived_lot(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    id: Uuid,
) -> Result<HoldingLot, Failure> {
    sqlx::query_as(
        "SELECT * FROM holding_lots \
         WHERE id = $1 AND account_id = $2 AND security_id = $3 AND source_entry_id IS NOT NULL",
    )
    .bind(id)
    .bind(account_id)
    .bind(security_id)
    .fetch_optional(db)
    .await
    .map_err(internal)?
    .ok_or(Failure::NotFound)
}

/// Restates the security's holdings from the account's rows, as the lot change's restatement does.
async fn restate(
    db: &Db,
    family_today: chrono::NaiveDate,
    account_id: Uuid,
    security_id: Uuid,
) -> Result<(), Failure> {
    let strategy = if account_linked(db, account_id).await.map_err(internal)? {
        Strategy::Reverse
    } else {
        Strategy::Forward
    };
    materialize_holdings(db, account_id, strategy, family_today, Some(&[security_id]))
        .await
        .map_err(internal)?;
    kernel::sync::request(db, account_id, None)
        .await
        .map_err(internal)?;
    Ok(())
}

/// Parses `BigDecimal(text, exception: false)`: the whole text must be a finite number.
fn strict_decimal(text: &str) -> Option<Decimal> {
    let text = text.trim();
    if text.is_empty() || text.contains(['e', 'E']) {
        return None;
    }
    text.parse::<Decimal>().ok()
}

/// `PATCH /holdings/:holding_id/lots/:id`: sets a lot's total cost and restates the position.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path((holding_id, id)): Path<(Uuid, Uuid)>,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let holding = holding_in_family(db, current.family.id, holding_id).await?;
    let target = account_holdings_path(holding.row.account_id);

    if holding.provider_cost_position(db).await.map_err(internal)? {
        let flash = Flash::alert(kernel::i18n::t("holding_lots.provider_cost"));
        return Ok(redirect_with_flash(jar, &target, &flash));
    }
    let lot = derived_lot(db, holding.row.account_id, holding.row.security_id, id).await?;

    let total = fields
        .get("holding_lot[total_cost_basis]")
        .and_then(|text| strict_decimal(text));
    let mut updated = false;
    if let Some(total) = total {
        let mut conn = db.acquire().await.map_err(internal)?;
        updated = set_manual_total_cost(&mut conn, lot.id, total)
            .await
            .map_err(internal)?
            .is_ok();
        drop(conn);
    }
    if updated {
        let today = current.family.local_date(Utc::now());
        restate(db, today, holding.row.account_id, holding.row.security_id).await?;
    }

    let flash = if updated {
        Flash::notice(kernel::i18n::t("holding_lots.update.success"))
    } else {
        Flash::alert(kernel::i18n::t("holding_lots.update.error"))
    };
    Ok(redirect_with_flash(jar, &target, &flash))
}

/// `POST /holdings/:holding_id/lots/:id/unlock`: clears the lot's manual cost and restates.
async fn unlock(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path((holding_id, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let holding = holding_in_family(db, current.family.id, holding_id).await?;
    let lot = derived_lot(db, holding.row.account_id, holding.row.security_id, id).await?;

    let mut conn = db.acquire().await.map_err(internal)?;
    unlock_cost(&mut conn, lot.id).await.map_err(internal)?;
    drop(conn);
    let today = current.family.local_date(Utc::now());
    restate(db, today, holding.row.account_id, holding.row.security_id).await?;

    let flash = Flash::notice(kernel::i18n::t("holding_lots.unlock.success"));
    Ok(redirect_with_flash(
        jar,
        &account_holdings_path(holding.row.account_id),
        &flash,
    ))
}
