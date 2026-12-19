//! `HoldingsController` (Sure's app/controllers/holdings_controller.rb): the account tab's list, the
//! holding drawer, and the cost-basis, remap and reset actions.
//!
//! Sure's role and sharing checks are dropped (RSure is single-user). A remap and a reset change the holdings and
//! restate them in one transaction under the account lock (`restate::Restating`), and ask for the
//! sync that brings the balances up to date, which is where Sure's `Balance::Materializer` call is
//! owned here. The other writes only ask for the sync.

pub mod views;

use axum::Form;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::{Account, Family, Holding as HoldingRow, Security};
use rust_decimal::Decimal;
use std::collections::HashMap;
use uuid::Uuid;

use crate::engine::current_for_investment_accounts::current_holdings;
use crate::holding::{Holding, preload_avg_costs};
use crate::restate::Restating;
use crate::security::{self, NewSecurity};
use crate::web::lots::{account_path_with_tab, redirect_with_flash};
use market_data::prices::{import_provider_details, import_provider_prices};
use market_data::provider::Providers;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/holdings", get(index))
        .route("/holdings/new", get(new))
        .route("/holdings/{id}", get(show).patch(update).delete(destroy))
        .route("/holdings/{id}/unlock_cost_basis", post(unlock_cost_basis))
        .route("/holdings/{id}/remap_security", patch(remap_security))
        .route("/holdings/{id}/reset_security", post(reset_security))
        .route("/holdings/{id}/sync_prices", post(sync_prices))
}

/// How a request fails: a record the family does not have (a 404) or an internal error.
pub(crate) enum Failure {
    NotFound,
    Internal(AppError),
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND.into_response(),
            Self::Internal(error) => error.into_response(),
        }
    }
}

pub(crate) fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> Failure {
    Failure::Internal(AppError(anyhow::Error::new(error)))
}

#[derive(serde::Deserialize)]
struct IndexQuery {
    account_id: Uuid,
}

/// The account of the family named by `id`, as `accessible_accounts.find`.
pub(crate) async fn account_in_family(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Account, Failure> {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
        .map_err(internal)?
        .ok_or(Failure::NotFound)
}

/// The holding of the family named by `id` (`Current.family.holdings.joins(:account).find`).
pub(crate) async fn holding_in_family(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Holding, Failure> {
    let row: Option<HoldingRow> = sqlx::query_as(
        "SELECT h.* FROM holdings h JOIN accounts a ON a.id = h.account_id \
         WHERE h.id = $1 AND a.family_id = $2",
    )
    .bind(id)
    .bind(family_id)
    .fetch_optional(db)
    .await
    .map_err(internal)?;
    row.map(Holding::from_row).ok_or(Failure::NotFound)
}

/// An internal failure from a market data call, which reports `anyhow` errors.
fn internal_anyhow(error: anyhow::Error) -> Failure {
    Failure::Internal(AppError(error))
}

/// The family's security with `id`.
pub(crate) async fn security_by_id(db: &Db, id: Uuid) -> Result<Security, Failure> {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(internal)?
        .ok_or(Failure::NotFound)
}

/// `Account#linked?`: the account has a provider link, a Plaid or a SimpleFIN account. The
/// holdings of a linked account are restated in reverse from the provider's snapshot.
pub(crate) async fn account_linked(db: &Db, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT (EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
           OR EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
           OR EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id)) \
         FROM accounts a WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_one(db)
    .await
}

/// `Account#can_delete_holdings?`: an unlinked account may drop its holdings; a linked one only if
/// all its providers allow it, and none does yet (no provider is wired in RSure).
pub(crate) async fn can_delete_holdings(db: &Db, account_id: Uuid) -> sqlx::Result<bool> {
    Ok(!account_linked(db, account_id).await?)
}

/// `Account#account_path(tab:)`.
pub(crate) fn account_holdings_path(account_id: Uuid) -> String {
    account_path_with_tab(account_id, "holdings")
}

/// The family's "today" (`Date.current` in the family's time zone).
pub(crate) fn family_today(family: &Family) -> chrono::NaiveDate {
    family.local_date(Utc::now())
}

/// `GET /holdings?account_id=`: the account's holdings list, loaded by the account tab's frame.
async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(query): Query<IndexQuery>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let account = account_in_family(db, current.family.id, query.account_id).await?;
    let mut holdings: Vec<Holding> = current_holdings(db, &[account.id])
        .await
        .map_err(internal)?
        .into_iter()
        .map(Holding::from_row)
        .collect();
    // Every row shows its average cost; load them together, not per row.
    preload_avg_costs(db, &mut holdings)
        .await
        .map_err(internal)?;

    let mut rows = Vec::with_capacity(holdings.len());
    for mut holding in holdings {
        let security = security_by_id(db, holding.row.security_id).await?;
        let weight = holding.weight(db).await.map_err(internal)?;
        let avg_cost = holding.avg_cost(db).await.map_err(internal)?;
        let trend = holding.trend(db).await.map_err(internal)?;
        let remapped = holding.security_remapped(db).await.map_err(internal)?;
        let provider_ticker = match (remapped, holding.row.provider_security_id) {
            (true, Some(provider)) => Some(security_by_id(db, provider).await?.ticker),
            _ => None,
        };
        rows.push(views::HoldingRowView {
            holding,
            security,
            weight,
            avg_cost,
            trend,
            provider_ticker,
        });
    }
    let crypto = account.accountable_type.as_deref() == Some("Crypto");
    Ok(views::index_response(&account, &rows, crypto))
}

/// `GET /holdings/new`: Sure's `new.html.erb` is a placeholder.
async fn new() -> Response {
    views::new_placeholder()
}

/// `GET /holdings/:id`: the holding drawer.
async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let mut holding = holding_in_family(db, current.family.id, id).await?;
    let account = account_in_family(db, current.family.id, holding.row.account_id).await?;
    let security = security_by_id(db, holding.row.security_id).await?;
    let today = family_today(&current.family);
    let view = views::drawer_data(db, &mut holding, &account, &security, today).await?;
    Ok(views::drawer_response(&view))
}

/// Parses Sure's `to_d` on a user-typed value: the leading decimal, zero when there is none.
pub(crate) fn ruby_to_d(text: &str) -> Decimal {
    let text = text.trim();
    let mut end = 0;
    let mut seen_dot = false;
    for (index, character) in text.char_indices() {
        let accepted = match character {
            '+' | '-' => index == 0,
            '.' if !seen_dot => {
                seen_dot = true;
                true
            }
            '0'..='9' => true,
            '_' => true,
            _ => false,
        };
        if !accepted {
            break;
        }
        end = index + character.len_utf8();
    }
    let candidate: String = text[..end].chars().filter(|c| *c != '_').collect();
    candidate.parse::<Decimal>().unwrap_or(Decimal::ZERO)
}

/// `PATCH /holdings/:id`: sets the cost basis from the per-share field, or from a total divided by
/// the quantity. An empty per-share field is refused, not saved as zero.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let mut holding = holding_in_family(db, current.family.id, id).await?;
    let per_share_key = "holding[per_share_cost_basis]";
    let per_share_cost = if fields.contains_key(per_share_key) {
        fields
            .get(per_share_key)
            .filter(|value| !value.trim().is_empty())
            .map(|value| ruby_to_d(value))
    } else if holding.row.qty > Decimal::ZERO {
        fields
            .get("holding[cost_basis]")
            .filter(|value| !value.trim().is_empty())
            .map(|total| ruby_to_d(total) / holding.row.qty)
    } else {
        None
    };

    let mut flash = Flash::alert(kernel::i18n::t("holdings.update.error"));
    if let Some(per_share_cost) = per_share_cost
        && per_share_cost >= Decimal::ZERO
        && holding.row.qty > Decimal::ZERO
    {
        holding
            .set_manual_cost_basis(db, per_share_cost)
            .await
            .map_err(internal)?;
        flash = Flash::notice(kernel::i18n::t("holdings.update.success"));
    }

    // Redirect to account page holdings tab to refresh list and close drawer.
    let target = account_holdings_path(holding.row.account_id);
    Ok(redirect_with_flash(jar, &target, &flash))
}

/// `POST /holdings/:id/sync_prices`: fetches the security's prices for the last 31 days and its
/// details, then brings the account's balances up to date. An offline security has no provider to
/// ask, so it is sent back with an alert. The HTML answer redirects to the holdings tab; a Turbo
/// submit gets the drawer's market data section and price, replaced in place.
async fn sync_prices(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let mut holding = holding_in_family(db, current.family.id, id).await?;
    let account = account_in_family(db, current.family.id, holding.row.account_id).await?;
    let security = security_by_id(db, holding.row.security_id).await?;
    let target = account_holdings_path(account.id);

    if security.offline {
        let flash = Flash::alert(kernel::i18n::t("holdings.sync_prices.unavailable"));
        return Ok((flash::set(jar, &flash), redirect_to(&target)).into_response());
    }

    let today = family_today(&current.family);
    let start = today - chrono::Days::new(31);
    let providers = Providers::from_settings(db)
        .await
        .map_err(internal_anyhow)?;
    let (prices_updated, provider_error) =
        import_provider_prices(db, &providers, security.id, start, today, true)
            .await
            .map_err(internal_anyhow)?;
    import_provider_details(db, &providers, security.id, false)
        .await
        .map_err(internal_anyhow)?;

    let provider_error = if prices_updated == 0 {
        Some(
            provider_error
                .filter(|error| !error.trim().is_empty())
                .unwrap_or_else(|| kernel::i18n::t("holdings.sync_prices.provider_error")),
        )
    } else {
        provider_error.filter(|error| !error.trim().is_empty())
    };

    if prices_updated > 0 {
        kernel::sync::request(db, account.id, Some(start))
            .await
            .map_err(internal)?;
    }

    if accepts_turbo_stream(&headers) {
        let view = views::drawer_data(db, &mut holding, &account, &security, today).await?;
        let body = views::sync_prices_stream(&view, provider_error.as_deref());
        return Ok(([(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")], body).into_response());
    }

    let flash = match (prices_updated, provider_error) {
        (0, Some(error)) => Flash::alert(error),
        _ => Flash::notice(kernel::i18n::t("holdings.sync_prices.success")),
    };
    Ok((flash::set(jar, &flash), redirect_to(&target)).into_response())
}

/// `POST /holdings/:id/unlock_cost_basis`: clears the lock, keeping the cost basis.
async fn unlock_cost_basis(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let mut holding = holding_in_family(db, current.family.id, id).await?;
    holding.unlock_cost_basis(db).await.map_err(internal)?;
    let flash = Flash::notice(kernel::i18n::t("holdings.unlock_cost_basis.success"));
    Ok(redirect_with_flash(
        jar,
        &account_holdings_path(holding.row.account_id),
        &flash,
    ))
}

/// `DELETE /holdings/:id`: drops the holding and its trade entries, where the account allows it.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let holding = holding_in_family(db, current.family.id, id).await?;
    let account_id = holding.row.account_id;
    let flash = if can_delete_holdings(db, account_id)
        .await
        .map_err(internal)?
    {
        holding
            .destroy_holding_and_entries(db)
            .await
            .map_err(internal)?;
        kernel::sync::request(db, account_id, None)
            .await
            .map_err(internal)?;
        Flash::notice(kernel::i18n::t("holdings.destroy.success"))
    } else {
        Flash::alert(kernel::i18n::t("holdings.destroy.cannot_delete"))
    };
    let target = format!("/accounts/{account_id}");
    Ok(redirect_with_flash_for(jar, &headers, &target, &flash))
}

/// `PATCH /holdings/:id/remap_security`: points the holding at the security the combobox names
/// (`TICKER|MIC|PROVIDER`), bringing that security online.
async fn remap_security(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let holding = holding_in_family(db, current.family.id, id).await?;
    let account_id = holding.row.account_id;
    let target = account_holdings_path(account_id);
    let parsed =
        security::parse_combobox_id(fields.get("security_id").map(String::as_str).unwrap_or(""));

    let Some(ticker) = parsed.ticker.clone().filter(|ticker| !ticker.is_empty()) else {
        let flash = Flash::alert(kernel::i18n::t(
            "holdings.remap_security.security_not_found",
        ));
        return Ok(redirect_with_flash_for(jar, &headers, &target, &flash));
    };

    // Security.find_or_initialize_by(ticker:, exchange_operating_mic:), then brought online.
    let mic = parsed.exchange_operating_mic.clone();
    let new_security_id =
        match security::find_by_ticker_and_exchange(db, &ticker, mic.as_deref(), None, true)
            .await
            .map_err(internal)?
        {
            Some(existing) => existing.id,
            None => {
                security::create(
                    db,
                    NewSecurity {
                        ticker: ticker.clone(),
                        exchange_operating_mic: mic.clone(),
                        ..NewSecurity::default()
                    },
                )
                .await
                .map_err(|error| Failure::Internal(kernel::AppError(anyhow::anyhow!("{error:?}"))))?
                .id
            }
        };
    sqlx::query(
        "UPDATE securities SET price_provider = COALESCE($2, price_provider), offline = false, \
           failed_fetch_count = 0, failed_fetch_at = NULL, updated_at = now() WHERE id = $1",
    )
    .bind(new_security_id)
    .bind(parsed.price_provider.filter(|value| !value.is_empty()))
    .execute(db)
    .await
    .map_err(internal)?;

    // The remap and the restatement with the new security's prices commit together under the
    // account row lock, taken first as a sync and a lot edit take it.
    let mut restating = Restating::begin(db, account_id, family_today(&current.family))
        .await
        .map_err(internal)?;
    holding
        .remap_security_in(restating.conn(), new_security_id)
        .await
        .map_err(internal)?;
    restating
        .restate(&[new_security_id])
        .await
        .map_err(internal)?;
    restating.commit().await.map_err(internal)?;

    let flash = Flash::notice(kernel::i18n::t("holdings.remap_security.success"));
    Ok(redirect_with_flash_for(jar, &headers, &target, &flash))
}

/// `POST /holdings/:id/reset_security`: restores the provider's security, restating both
/// securities' holdings when the holding had one.
async fn reset_security(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let db = &state.db;
    let holding = holding_in_family(db, current.family.id, id).await?;
    let account_id = holding.row.account_id;
    let reset = holding.row.provider_security_id.is_some();
    let security_ids: Vec<Uuid> = [
        Some(holding.row.security_id),
        holding.row.provider_security_id,
    ]
    .into_iter()
    .flatten()
    .collect();

    // The reset and the restatement of both securities, as a remap restates its target, commit
    // together under the account row lock, so the lots and holdings each takes back match before
    // the next sync.
    let mut restating = Restating::begin(db, account_id, family_today(&current.family))
        .await
        .map_err(internal)?;
    holding
        .reset_security_to_provider_in(restating.conn())
        .await
        .map_err(internal)?;
    if reset {
        restating.restate(&security_ids).await.map_err(internal)?;
    }
    restating.commit().await.map_err(internal)?;
    let flash = Flash::notice(kernel::i18n::t("holdings.reset_security.success"));
    let target = account_holdings_path(account_id);
    Ok(redirect_with_flash_for(jar, &headers, &target, &flash))
}

/// The redirect a Turbo form or a plain form gets: a Turbo Stream redirect when Turbo asked for one.
pub(crate) fn redirect_with_flash_for(
    jar: SignedCookieJar,
    headers: &HeaderMap,
    target: &str,
    flash: &Flash,
) -> Response {
    if accepts_turbo_stream(headers) {
        let stream = (
            [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
            format!("<turbo-stream action=\"redirect\" target=\"{target}\"></turbo-stream>"),
        )
            .into_response();
        return (flash::set(jar, flash), stream).into_response();
    }
    (flash::set(jar, flash), redirect_to(target)).into_response()
}

/// Whether the request is a Turbo form submit, which takes a Turbo Stream answer.
fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

fn redirect_to(target: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, target.to_string())]).into_response()
}
