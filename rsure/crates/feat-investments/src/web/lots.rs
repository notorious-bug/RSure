//! `HoldingLotsController` (Sure's app/controllers/holding_lots_controller.rb): the cost of one lot
//! of a holding's position. Only a lot a trade acquired is editable, the opening lot stays out of the
//! position's figure. A cost cannot be set while the provider supplies the position's cost, though a
//! cost set earlier can still be cleared. A change is restated into the holdings straight away, in the same transaction.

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
use sqlx::PgConnection;
use uuid::Uuid;

use crate::engine::holding_lots::{set_manual_total_cost, unlock_cost};
use crate::holding::Holding;
use crate::restate::Restating;
use crate::web::holdings::{Failure, account_holdings_path, holding_in_family, internal};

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
async fn derived_lot_in(
    conn: &mut PgConnection,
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
    .fetch_optional(conn)
    .await
    .map_err(internal)?
    .ok_or(Failure::NotFound)
}

/// The account row locked, and the holding and the lot read again under that lock, since a remap
/// may have moved them while the request waited (`restating`'s `@holding.reload; set_lot`).
struct LockedLot {
    restating: Restating,
    holding: Holding,
    lot: HoldingLot,
}

impl LockedLot {
    /// Begins the transaction and takes the account lock first, as a sync takes it.
    async fn take(
        db: &Db,
        today: chrono::NaiveDate,
        account_id: Uuid,
        holding_id: Uuid,
        lot_id: Uuid,
    ) -> Result<LockedLot, Failure> {
        let mut restating = Restating::begin(db, account_id, today)
            .await
            .map_err(internal)?;
        let holding = Holding::find_in(restating.conn(), holding_id)
            .await
            .map_err(|error| match error {
                // Gone once the lock is held: a 404, as `reload` raises RecordNotFound.
                sqlx::Error::RowNotFound => Failure::NotFound,
                other => internal(other),
            })?;
        let lot = derived_lot_in(
            restating.conn(),
            holding.row.account_id,
            holding.row.security_id,
            lot_id,
        )
        .await?;
        Ok(LockedLot {
            restating,
            holding,
            lot,
        })
    }

    /// Restates the position when the lot was changed, and commits both together, so a failed
    /// restatement rolls the lot back. Returns `changed`.
    async fn finish(mut self, changed: bool) -> Result<bool, Failure> {
        if changed {
            self.restating
                .restate(&[self.holding.row.security_id])
                .await
                .map_err(internal)?;
        }
        self.restating.commit().await.map_err(internal)?;
        Ok(changed)
    }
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
    let mut conn = db.acquire().await.map_err(internal)?;
    derived_lot_in(
        &mut conn,
        holding.row.account_id,
        holding.row.security_id,
        id,
    )
    .await?;
    drop(conn);

    let total = fields
        .get("holding_lot[total_cost_basis]")
        .and_then(|text| strict_decimal(text));
    let mut updated = false;
    if let Some(total) = total {
        let today = current.family.local_date(Utc::now());
        // The provider-cost refusal is checked again under the lock, against the holding as it
        // is now.
        let mut locked = LockedLot::take(db, today, holding.row.account_id, holding_id, id).await?;
        let provider_cost = locked
            .holding
            .provider_cost_position_in(locked.restating.conn())
            .await
            .map_err(internal)?;
        let saved = !provider_cost
            && set_manual_total_cost(locked.restating.conn(), locked.lot.id, total)
                .await
                .map_err(internal)?
                .is_ok();
        updated = locked.finish(saved).await?;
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
    let mut conn = db.acquire().await.map_err(internal)?;
    derived_lot_in(
        &mut conn,
        holding.row.account_id,
        holding.row.security_id,
        id,
    )
    .await?;
    drop(conn);

    let today = current.family.local_date(Utc::now());
    let mut locked = LockedLot::take(db, today, holding.row.account_id, holding_id, id).await?;
    unlock_cost(locked.restating.conn(), locked.lot.id)
        .await
        .map_err(internal)?;
    locked.finish(true).await?;

    let flash = Flash::notice(kernel::i18n::t("holding_lots.unlock.success"));
    Ok(redirect_with_flash(
        jar,
        &account_holdings_path(holding.row.account_id),
        &flash,
    ))
}
