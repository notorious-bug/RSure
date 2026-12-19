//! Port of `IbkrAccount::HoldingsProcessor`: the statement's open positions, grouped per asset,
//! written as holdings onto the account.
//!
//! Each group is one holding keyed on (security, report date, currency). A listed position is
//! resolved by its conid-free ticker through [`data_helpers::resolve_security`]. CRYPTO and CMDTY
//! positions have no listing, so they are tracked under the `CRYPTO:` and `CMDTY:` namespaces.

use std::collections::HashMap;

use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime};
use feat_investments::security::BINANCE_MIC;
use kernel::db::Db;
use kernel::models::{Account, Family, Security};
use provider_core::account_provider;
use provider_core::debug_log::{self, DebugLog, Level};
use provider_core::encrypted::EncryptedJson;
use provider_core::import_adapter::{FutureHoldings, ImportAdapter, ImportHolding};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::data_helpers::{
    self, Row, asset_category, bond_unit_disagreements, extract_currency, field, is_bond,
    parse_date, parse_decimal, present, price_scale, quantity_multiplier,
};
use crate::models::{IbkrAccount, PROVIDER_TYPE};

/// Categories held long. Anything else is left out and reported: Sure has no model for a short
/// position or a derivative's contract.
const SUPPORTED_ASSET_CATEGORIES: [&str; 5] = ["STK", "FUND", "BOND", "CRYPTO", "CMDTY"];

/// The categories with no listing to resolve against. They carry no conid-backed security id.
const UNLISTED_ASSET_CATEGORIES: [&str; 2] = ["CRYPTO", "CMDTY"];

/// The price provider a `CRYPTO:` security is bound to, so it gets the price history every other
/// integration sharing the namespace expects.
const CRYPTO_PRICE_PROVIDER: &str = "binance_public";

/// The reason a spot metal is offline: nobody quotes it, so the statement's mark price is all it has.
const COMMODITY_OFFLINE_REASON: &str = "ibkr_commodity";

/// The `source` every IBKR holding is written with.
const SOURCE: &str = "ibkr";

/// The positions of one asset on one report date in one currency.
struct Group {
    key: (String, String, NaiveDate),
    rows: Vec<Row>,
}

/// The four figures a group's lots add up to.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Aggregate {
    quantity: Decimal,
    cost_basis: Decimal,
    amount: Decimal,
    price: Decimal,
}

/// Processes the holdings of `ibkr_account` onto `account`.
///
/// Each holding is written in its own transaction, and a security is resolved outside it, as
/// Sure's `Security` writes are. Unsupported positions are counted and reported to the debug log
/// once the groups are written.
///
/// # Errors
///
/// Returns an error when a statement row is not an object, or a database or import write fails.
/// The processor reports it and skips the balance anchor, as Sure does.
pub async fn process(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account: &Account,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let mut conn = db.acquire().await?;
    let account_provider_id =
        account_provider::find_for_provider(&mut conn, PROVIDER_TYPE, ibkr_account.id)
            .await?
            .map(|link| link.id);
    let family_id = item_family_id(&mut conn, ibkr_account).await?;
    let today = match family_id {
        Some(family_id) => today_in_family(&mut conn, family_id, now).await?,
        None => now.date(),
    };

    let raw_rows = statement_rows(ibkr_account)?;
    let mut skipped = Skipped::default();
    let groups = group_positions(ibkr_account, &raw_rows, today, &mut skipped);

    let mut adapter = ImportAdapter::new(account.clone());
    for group in groups {
        process_group(
            db,
            &mut adapter,
            ibkr_account,
            account_provider_id,
            group,
            now,
        )
        .await?;
    }

    capture_skipped_positions(db, ibkr_account, account_provider_id, family_id, &skipped).await;
    capture_bond_unit_disagreements(db, ibkr_account, account_provider_id, family_id, &raw_rows)
        .await;
    Ok(())
}

/// The family of the IBKR account's item, which the debug log records (`ibkr_item&.family`).
pub(crate) async fn item_family_id(
    conn: &mut PgConnection,
    ibkr_account: &IbkrAccount,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT family_id FROM ibkr_items WHERE id = $1")
        .bind(ibkr_account.ibkr_item_id)
        .fetch_optional(conn)
        .await
}

/// Today in the family's time zone (`Date.current`).
pub(crate) async fn today_in_family(
    conn: &mut PgConnection,
    family_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<NaiveDate> {
    let family: Family = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_one(conn)
        .await?;
    Ok(family.local_date(now.and_utc()))
}

/// The statement's open positions as rows. Sure's `Array(raw_holdings_payload)` treats a missing
/// payload as no positions.
fn statement_rows(ibkr_account: &IbkrAccount) -> anyhow::Result<Vec<Row>> {
    let payload = ibkr_account
        .raw_holdings_payload
        .as_ref()
        .map(EncryptedJson::from_column)
        .unwrap_or(Value::Null);
    let Value::Array(items) = payload else {
        return Ok(Vec::new());
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(row) => Ok(row),
            _ => Err(anyhow!(
                "IBKR holdings payload holds a position that is not an object"
            )),
        })
        .collect()
}

/// Positions skipped while grouping, by kind, in the order they were first seen.
#[derive(Default)]
struct Skipped {
    counts: Vec<(String, u64)>,
}

impl Skipped {
    fn count(&mut self, kind: String) {
        match self.counts.iter_mut().find(|(seen, _)| *seen == kind) {
            Some((_, count)) => *count += 1,
            None => self.counts.push((kind, 1)),
        }
    }

    fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

/// Groups the supported positions by (position key, currency, report date), in first-seen order.
fn group_positions(
    ibkr_account: &IbkrAccount,
    rows: &[Row],
    today: NaiveDate,
    skipped: &mut Skipped,
) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<(String, String, NaiveDate), usize> = HashMap::new();

    for row in rows {
        if let Some(kind) = unsupported_kind(row) {
            skipped.count(kind);
            continue;
        }
        if !supported_position(row) {
            continue;
        }

        let Some(currency) = extract_currency(row, ibkr_account.currency.as_deref()) else {
            continue;
        };
        let report_date = parse_date(field(row, "report_date"))
            .or(ibkr_account.report_date)
            .unwrap_or(today);
        let key = (position_key(row), currency, report_date);
        match index.get(&key) {
            Some(&position) => groups[position].rows.push(row.clone()),
            None => {
                index.insert(key.clone(), groups.len());
                groups.push(Group {
                    key,
                    rows: vec![row.clone()],
                });
            }
        }
    }
    groups
}

/// The kind a position is counted under when it is not imported, or `None` when it is. Sure's
/// `unsupported_kind?`.
fn unsupported_kind(row: &Row) -> Option<String> {
    let category = asset_category(row);
    if !SUPPORTED_ASSET_CATEGORIES.contains(&category.as_str()) {
        return Some(if category.is_empty() {
            "unknown".to_string()
        } else {
            category
        });
    }
    let side = field(row, "side").unwrap_or("");
    if side == "Long" {
        return None;
    }
    let side = side.trim();
    let side = if side.is_empty() { "unknown" } else { side };
    Some(format!("{category} {side}"))
}

/// Whether a position has every field the import needs. Sure's `supported_position?`.
fn supported_position(row: &Row) -> bool {
    let has = |key: &str| present(field(row, key)).is_some();
    has("conid")
        // conid identifies an unlisted position; IBKR sends it no securityID.
        && (is_unlisted(row) || (has("security_id") && has("security_id_type")))
        && has("symbol")
        && has("currency")
        && has("fx_rate_to_base")
        && has("position")
        && has("mark_price")
        && has("cost_basis_price")
        && has("report_date")
}

/// The group key of a position. An unlisted one groups by the ticker it resolves to: IBKR can
/// report one asset under more than one conid, and a holding is keyed on (security, date,
/// currency), so a second group for the same security would overwrite the first instead of
/// summing with it.
fn position_key(row: &Row) -> String {
    if is_unlisted(row) {
        unlisted_ticker(row).unwrap_or_default()
    } else {
        field(row, "conid").unwrap_or("").to_string()
    }
}

fn is_unlisted(row: &Row) -> bool {
    UNLISTED_ASSET_CATEGORIES.contains(&asset_category(row).as_str())
}

/// The namespaced ticker of an unlisted position, or `None` when it has no symbol.
fn unlisted_ticker(row: &Row) -> Option<String> {
    let symbol = field(row, "symbol").unwrap_or("").trim().to_uppercase();
    if symbol.is_empty() {
        return None;
    }
    let prefix = match asset_category(row).as_str() {
        "CRYPTO" => "CRYPTO:",
        _ => "CMDTY:",
    };
    Some(if symbol.starts_with(prefix) {
        symbol
    } else {
        format!("{prefix}{symbol}")
    })
}

async fn process_group(
    db: &Db,
    adapter: &mut ImportAdapter,
    ibkr_account: &IbkrAccount,
    account_provider_id: Option<Uuid>,
    group: Group,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let Some(sample) = group.rows.first() else {
        return Ok(());
    };
    let (position_key, currency, report_date) = group.key;

    // Resolved after the lots, so a group with nothing importable in it does not leave a
    // security behind with no holding on it.
    let Some(aggregate) = valid_lots(&group.rows) else {
        return Ok(());
    };
    let mut conn = db.acquire().await?;
    let Some(security) = resolve_position_security(&mut conn, sample, now).await? else {
        return Ok(());
    };
    drop(conn);

    let external_id = format!(
        "ibkr_{}_{}_{}_{}",
        ibkr_account.ibkr_account_id.as_deref().unwrap_or(""),
        position_key,
        report_date,
        currency
    );

    let mut tx = db.begin().await?;
    adapter
        .import_holding(
            &mut tx,
            ImportHolding {
                security_id: security.id,
                quantity: aggregate.quantity,
                amount: aggregate.amount,
                currency,
                date: report_date,
                price: Some(aggregate.price),
                cost_basis: Some(aggregate.cost_basis),
                external_id: Some(external_id),
                source: SOURCE.to_string(),
                account_provider_id,
                future_holdings: FutureHoldings::Keep,
            },
            now,
        )
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Aggregates only the lots carrying a parseable position, cost basis and mark price. Every figure
/// comes from that one lot set, so a lot skipped here is out of the quantity as well.
///
/// Each lot is valued at its own mark. A bond lot whose value is not quantity x quoted price keeps
/// its reported cost, through [`lot_cost`] and [`data_helpers::price_scale`].
fn valid_lots(rows: &[Row]) -> Option<Aggregate> {
    let mut total_quantity = Decimal::ZERO;
    let mut total_cost = Decimal::ZERO;
    let mut total_value = Decimal::ZERO;

    for row in rows {
        let quantity = parse_decimal(field(row, "position"));
        let cost_basis_price = parse_decimal(field(row, "cost_basis_price"));
        let mark_price = parse_decimal(field(row, "mark_price"));
        let (Some(quantity), Some(cost_basis_price), Some(mark_price)) =
            (quantity, cost_basis_price, mark_price)
        else {
            tracing::warn!(
                conid = ?field(row, "conid"),
                "IbkrAccount::HoldingsProcessor - Skipping lot with missing position, cost_basis_price or mark_price"
            );
            continue;
        };

        let units = quantity.abs() * quantity_multiplier(row);
        let scale = price_scale(row);
        total_quantity += units;
        total_cost += lot_cost(row, units, cost_basis_price, scale);
        total_value += units * mark_price * scale;
    }

    if total_quantity.is_zero() {
        return None;
    }
    Some(Aggregate {
        quantity: total_quantity,
        cost_basis: total_cost / total_quantity,
        amount: total_value,
        price: total_value / total_quantity,
    })
}

/// What a lot cost. A bond's `cost_basis_money` is IBKR's own figure and is taken as it stands;
/// otherwise the cost price is carried to the lot's units and scale.
fn lot_cost(row: &Row, units: Decimal, cost_basis_price: Decimal, scale: Decimal) -> Decimal {
    if is_bond(row)
        && let Some(money) = parse_decimal(field(row, "cost_basis_money"))
        && money > Decimal::ZERO
    {
        return money.abs();
    }
    units * cost_basis_price * scale
}

/// The security a position is held as. An unlisted one is found by its namespaced ticker or
/// created with that ticker's pricing.
async fn resolve_position_security(
    conn: &mut PgConnection,
    row: &Row,
    now: NaiveDateTime,
) -> sqlx::Result<Option<Security>> {
    if !is_unlisted(row) {
        return data_helpers::resolve_security(conn, row, now).await;
    }
    let Some(ticker) = unlisted_ticker(row) else {
        return Ok(None);
    };
    if let Some(security) = find_by_ticker(conn, &ticker).await? {
        return Ok(Some(security));
    }
    create_unlisted_security(conn, &ticker, row, now).await
}

async fn find_by_ticker(conn: &mut PgConnection, ticker: &str) -> sqlx::Result<Option<Security>> {
    sqlx::query_as("SELECT * FROM securities WHERE ticker = $1 LIMIT 1")
        .bind(ticker)
        .fetch_optional(conn)
        .await
}

/// `create_unlisted_security`. Securities are global, so a row another flow created first is
/// reused as it stands; a lost create race is resolved by the lookup that follows the savepoint.
async fn create_unlisted_security(
    conn: &mut PgConnection,
    ticker: &str,
    row: &Row,
    now: NaiveDateTime,
) -> sqlx::Result<Option<Security>> {
    let name = present(field(row, "description")).unwrap_or(ticker);
    let is_crypto = asset_category(row) == "CRYPTO";
    let (mic, price_provider, offline, offline_reason) = if is_crypto {
        (Some(BINANCE_MIC), Some(CRYPTO_PRICE_PROVIDER), false, None)
    } else {
        (None, None, true, Some(COMMODITY_OFFLINE_REASON))
    };

    let mut savepoint = conn.begin().await?;
    let inserted = sqlx::query_as(
        "INSERT INTO securities (ticker, name, kind, offline, offline_reason, \
           exchange_operating_mic, price_provider, created_at, updated_at) \
         VALUES ($1, $2, 'standard', $3, $4, $5, $6, $7, $7) RETURNING *",
    )
    .bind(ticker)
    .bind(name)
    .bind(offline)
    .bind(offline_reason)
    .bind(mic)
    .bind(price_provider)
    .bind(now)
    .fetch_one(&mut *savepoint)
    .await;
    match inserted {
        Ok(security) => {
            savepoint.commit().await?;
            Ok(Some(security))
        }
        Err(error) if is_unique_violation(&error) => {
            savepoint.rollback().await?;
            find_by_ticker(conn, ticker).await
        }
        Err(error) => {
            savepoint.rollback().await?;
            Err(error)
        }
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// The provider-scoped debug entry both processors write. Sure's `DebugLogEntry.capture` with the
/// IBKR account's provider, family and provider key.
pub(crate) fn provider_entry(
    category: &str,
    level: Level,
    message: &str,
    source: &str,
    account_provider_id: Option<Uuid>,
    family_id: Option<Uuid>,
) -> DebugLog {
    let mut entry = DebugLog::new(category, level, message, source).with_provider_key("ibkr");
    entry.account_provider_id = account_provider_id;
    entry.family_id = family_id;
    entry
}

async fn capture_skipped_positions(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account_provider_id: Option<Uuid>,
    family_id: Option<Uuid>,
    skipped: &Skipped,
) {
    if skipped.is_empty() {
        return;
    }
    let types: serde_json::Map<String, Value> = skipped
        .counts
        .iter()
        .map(|(kind, count)| (kind.clone(), json!(count)))
        .collect();
    let entry = provider_entry(
        "provider_sync",
        Level::Warn,
        "Skipped IBKR positions of unsupported types",
        "IbkrAccount::HoldingsProcessor",
        account_provider_id,
        family_id,
    )
    .with_metadata(json!({
        "ibkr_account_id": ibkr_account.id,
        "skipped_position_types": types,
    }));
    debug_log::capture(db, entry).await;
}

/// A bond whose price was moved off the quoted one is reported, as the processor does for the
/// positions counted as long.
async fn capture_bond_unit_disagreements(
    db: &Db,
    ibkr_account: &IbkrAccount,
    account_provider_id: Option<Uuid>,
    family_id: Option<Uuid>,
    raw_rows: &[Row],
) {
    let long_rows: Vec<Row> = raw_rows
        .iter()
        .filter(|row| field(row, "side").unwrap_or("") == "Long")
        .cloned()
        .collect();
    let disagreements = bond_unit_disagreements(&long_rows);
    if disagreements.is_empty() {
        return;
    }
    let bonds: Vec<Value> = disagreements
        .iter()
        .map(|d| {
            json!({
                "ticker": d.ticker,
                "unit_factor": d.unit_factor,
                "differing_rows": d.differing_rows,
                "row_price_factors": d.row_price_factors,
            })
        })
        .collect();
    let entry = provider_entry(
        "provider_sync",
        Level::Warn,
        "IBKR bond positions priced to their reported value",
        "IbkrAccount::HoldingsProcessor",
        account_provider_id,
        family_id,
    )
    .with_metadata(json!({
        "ibkr_account_id": ibkr_account.id,
        "bonds": bonds,
    }));
    debug_log::capture(db, entry).await;
}
