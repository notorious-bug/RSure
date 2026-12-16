//! The persisted lots of a holding and the disposals a sale records. Port of Sure's `HoldingLot`
//! and `HoldingLotDisposal` persistence: the rows the materializer writes from the lot books, the
//! partition check that gates a reader's use of them, and the cost a user sets on a lot.
//!
//! The write functions run inside the caller's transaction, as Sure's `store!` runs inside the
//! materializer's.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::{Currency, round};
use rust_decimal::Decimal;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

/// A cost per unit is stored with 15 digits before the point, so a total stays below 10^15.
const COST_LIMIT: i64 = 1_000_000_000_000_000;

/// The scale of `holding_lots.manual_total_cost`.
const MANUAL_TOTAL_COST_SCALE: u32 = 4;

/// A lot to store. Derived lots carry their acquiring entry; the opening lot carries none.
#[derive(Debug, Clone, PartialEq)]
pub struct LotRow {
    pub security_id: Uuid,
    pub source_entry_id: Option<Uuid>,
    pub origin_security_id: Option<Uuid>,
    pub acquired_on: Option<NaiveDate>,
    pub qty: Decimal,
    pub unit_cost: Option<Decimal>,
    pub currency: String,
    pub clamped: bool,
}

/// A disposal to store, or one read back: what one sale took from one lot.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DisposalRow {
    pub sale_entry_id: Uuid,
    pub lot_source_entry_id: Option<Uuid>,
    pub qty: Decimal,
    pub unit_cost: Option<Decimal>,
    pub currency: String,
}

/// A sale whose disposals a reader may want, with what it needs to decide whether to read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaleRef {
    pub sale_entry_id: Uuid,
    pub account_id: Uuid,
    pub security_id: Uuid,
    /// Whether the sale's account sells by fifo.
    pub fifo: bool,
}

/// Why a user-set total cannot be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManualCostError {
    Negative,
    TotalTooLarge,
    /// The total per unit of the acquiring trade's quantity is too large; `limit` is the total
    /// that would fit.
    UnitCostTooLarge {
        limit: Decimal,
    },
}

/// Checks a user-set total against the range the column and the calculators allow. The per-unit
/// check applies only to an acquiring trade with a positive quantity, as the calculators divide
/// by it.
pub fn check_manual_total_cost(
    total: Decimal,
    trade_qty: Option<Decimal>,
) -> Result<(), ManualCostError> {
    if total < Decimal::ZERO {
        return Err(ManualCostError::Negative);
    }
    let limit = Decimal::from(COST_LIMIT);
    if total >= limit {
        return Err(ManualCostError::TotalTooLarge);
    }
    match trade_qty {
        Some(qty) if qty > Decimal::ZERO && total / qty >= limit => {
            Err(ManualCostError::UnitCostTooLarge { limit: limit * qty })
        }
        _ => Ok(()),
    }
}

/// The places a saved total is shown to: the currency's, or as many as the column keeps when the
/// total needs them, so saving the form unchanged keeps it. `None` for an unknown currency.
pub fn manual_total_cost_precision(total: Option<Decimal>, currency: &str) -> Option<u32> {
    let places = Currency::find(currency)?.default_precision;
    match total {
        Some(total) if round(total, places) != total => Some(MANUAL_TOTAL_COST_SCALE),
        _ => Some(places),
    }
}

/// Sets the user's total on a lot, after the same checks the column makes. The outer error is the
/// database's; the inner one is the refused total.
pub async fn set_manual_total_cost(
    conn: &mut PgConnection,
    lot_id: Uuid,
    total: Decimal,
) -> sqlx::Result<Result<(), ManualCostError>> {
    let trade_qty: Option<Decimal> = sqlx::query_scalar(
        "SELECT t.qty FROM holding_lots l \
         JOIN entries e ON e.id = l.source_entry_id AND e.entryable_type = 'Trade' \
         JOIN trades t ON t.id = e.entryable_id \
         WHERE l.id = $1",
    )
    .bind(lot_id)
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if let Err(error) = check_manual_total_cost(total, trade_qty) {
        return Ok(Err(error));
    }
    sqlx::query("UPDATE holding_lots SET manual_total_cost = $2, updated_at = now() WHERE id = $1")
        .bind(lot_id)
        .bind(total)
        .execute(&mut *conn)
        .await?;
    Ok(Ok(()))
}

/// Clears the user's total, so the lot's cost comes from its trade again.
pub async fn unlock_cost(conn: &mut PgConnection, lot_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE holding_lots SET manual_total_cost = NULL, updated_at = now() WHERE id = $1",
    )
    .bind(lot_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Replaces an account's lots with `rows`, within `security_ids` when given, keeping each lot's
/// row (and id) by its key: the source entry for a derived lot, the position for the opening lot.
/// Only the columns the calculators own are restated, so a user's total survives. `openings:
/// false` leaves the opening lots be. A row's `updated_at` moves only when one of its columns
/// changes.
pub async fn store_lots(
    conn: &mut PgConnection,
    account_id: Uuid,
    rows: &[LotRow],
    security_ids: Option<&[Uuid]>,
    openings: bool,
) -> sqlx::Result<()> {
    let rows: Vec<LotRow> = rows
        .iter()
        .filter(|row| security_ids.is_none_or(|ids| ids.contains(&row.security_id)))
        .cloned()
        .collect();
    let (derived, opening): (Vec<LotRow>, Vec<LotRow>) = rows
        .into_iter()
        .partition(|row| row.source_entry_id.is_some());
    let derived_entries: Vec<Uuid> = derived
        .iter()
        .filter_map(|row| row.source_entry_id)
        .collect();
    let opening_securities: Vec<Uuid> = opening.iter().map(|row| row.security_id).collect();
    let scope: Option<Vec<Uuid>> = security_ids.map(<[Uuid]>::to_vec);

    sqlx::query(
        "DELETE FROM holding_lots \
         WHERE account_id = $1 AND source_entry_id IS NOT NULL \
           AND ($2::uuid[] IS NULL OR security_id = ANY($2)) \
           AND NOT (source_entry_id = ANY($3))",
    )
    .bind(account_id)
    .bind(scope.clone())
    .bind(&derived_entries)
    .execute(&mut *conn)
    .await?;
    if openings {
        sqlx::query(
            "DELETE FROM holding_lots \
             WHERE account_id = $1 AND source_entry_id IS NULL \
               AND ($2::uuid[] IS NULL OR security_id = ANY($2)) \
               AND NOT (security_id = ANY($3))",
        )
        .bind(account_id)
        .bind(scope)
        .bind(&opening_securities)
        .execute(&mut *conn)
        .await?;
    }

    if !derived.is_empty() {
        let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO holding_lots (account_id, security_id, source_entry_id, origin_security_id, \
               acquired_on, qty, unit_cost, currency, clamped, created_at, updated_at) ",
        );
        builder.push_values(derived.iter(), |mut b, row| {
            b.push_bind(account_id)
                .push_bind(row.security_id)
                .push_bind(row.source_entry_id)
                .push_bind(row.origin_security_id)
                .push_bind(row.acquired_on)
                .push_bind(row.qty)
                .push_bind(row.unit_cost)
                .push_bind(row.currency.clone())
                .push_bind(row.clamped)
                .push("now()")
                .push("now()");
        });
        builder.push(
            " ON CONFLICT (account_id, source_entry_id) DO UPDATE SET \
               security_id = EXCLUDED.security_id, acquired_on = EXCLUDED.acquired_on, \
               qty = EXCLUDED.qty, unit_cost = EXCLUDED.unit_cost, currency = EXCLUDED.currency, \
               updated_at = now() \
             WHERE (holding_lots.security_id, holding_lots.acquired_on, holding_lots.qty, \
               holding_lots.unit_cost, holding_lots.currency) IS DISTINCT FROM \
               (EXCLUDED.security_id, EXCLUDED.acquired_on, EXCLUDED.qty, EXCLUDED.unit_cost, \
               EXCLUDED.currency)",
        );
        builder.build().execute(&mut *conn).await?;
    }

    if !opening.is_empty() {
        let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO holding_lots (account_id, security_id, source_entry_id, origin_security_id, \
               acquired_on, qty, unit_cost, currency, clamped, created_at, updated_at) ",
        );
        builder.push_values(opening.iter(), |mut b, row| {
            b.push_bind(account_id)
                .push_bind(row.security_id)
                .push_bind(row.source_entry_id)
                .push_bind(row.origin_security_id)
                .push_bind(row.acquired_on)
                .push_bind(row.qty)
                .push_bind(row.unit_cost)
                .push_bind(row.currency.clone())
                .push_bind(row.clamped)
                .push("now()")
                .push("now()");
        });
        builder.push(
            " ON CONFLICT (account_id, security_id) WHERE source_entry_id IS NULL DO UPDATE SET \
               origin_security_id = EXCLUDED.origin_security_id, qty = EXCLUDED.qty, \
               unit_cost = EXCLUDED.unit_cost, currency = EXCLUDED.currency, \
               clamped = EXCLUDED.clamped, updated_at = now() \
             WHERE (holding_lots.origin_security_id, holding_lots.qty, holding_lots.unit_cost, \
               holding_lots.currency, holding_lots.clamped) IS DISTINCT FROM \
               (EXCLUDED.origin_security_id, EXCLUDED.qty, EXCLUDED.unit_cost, EXCLUDED.currency, \
               EXCLUDED.clamped)",
        );
        builder.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// `account.lock!`: the account row `FOR UPDATE`, held until the transaction ends. Everything that
/// restates an account's holdings and lots takes it first, in one lock order, so a sync and an edit
/// of the same account never interleave.
pub async fn lock_account(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Replaces the disposals of an account's sales, within `security_ids` when given. The sales are
/// what is scoped, so a sale that moved to another security is restated with it. The account row
/// is locked first, so a restate and a background sync of one account cannot both insert.
pub async fn store_disposals(
    conn: &mut PgConnection,
    account_id: Uuid,
    rows: &[DisposalRow],
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<()> {
    lock_account(&mut *conn, account_id).await?;
    match security_ids {
        None => {
            sqlx::query("DELETE FROM holding_lot_disposals WHERE account_id = $1")
                .bind(account_id)
                .execute(&mut *conn)
                .await?;
        }
        Some(ids) => {
            sqlx::query(
                "DELETE FROM holding_lot_disposals \
                 WHERE account_id = $1 AND sale_entry_id IN ( \
                   SELECT e.id FROM entries e JOIN trades t ON t.id = e.entryable_id \
                   WHERE e.account_id = $1 AND e.entryable_type = 'Trade' AND t.security_id = ANY($2))",
            )
            .bind(account_id)
            .bind(ids)
            .execute(&mut *conn)
            .await?;
        }
    }

    if !rows.is_empty() {
        let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO holding_lot_disposals (account_id, sale_entry_id, lot_source_entry_id, qty, \
               unit_cost, currency, created_at, updated_at) ",
        );
        builder.push_values(rows.iter(), |mut b, row| {
            b.push_bind(account_id)
                .push_bind(row.sale_entry_id)
                .push_bind(row.lot_source_entry_id)
                .push_bind(row.qty)
                .push_bind(row.unit_cost)
                .push_bind(row.currency.clone())
                .push("now()")
                .push("now()");
        });
        builder.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// The `(account_id, security_id)` pairs among those given whose stored lots add up to the
/// holding's quantity on its latest date. A forward sync keeps opening lots it cannot rebuild, so
/// after an unlink the lots can hold more than the position, and a reader trusts them only where
/// the two agree.
pub async fn in_partition(
    db: &Db,
    account_ids: &[Uuid],
    security_ids: &[Uuid],
) -> sqlx::Result<HashSet<(Uuid, Uuid)>> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "WITH lots AS ( \
           SELECT account_id, security_id, SUM(qty) AS qty FROM holding_lots \
           WHERE account_id = ANY($1) AND security_id = ANY($2) \
           GROUP BY account_id, security_id), \
         latest AS ( \
           SELECT account_id, security_id, MAX(date) AS date FROM holdings \
           WHERE account_id = ANY($1) AND security_id = ANY($2) \
           GROUP BY account_id, security_id), \
         held AS ( \
           SELECT h.account_id, h.security_id, SUM(h.qty) AS qty FROM holdings h \
           JOIN latest l ON l.account_id = h.account_id AND l.security_id = h.security_id \
             AND l.date = h.date \
           GROUP BY h.account_id, h.security_id) \
         SELECT lots.account_id, lots.security_id FROM lots \
         JOIN held ON held.account_id = lots.account_id AND held.security_id = lots.security_id \
           AND held.qty = lots.qty",
    )
    .bind(account_ids)
    .bind(security_ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The stored disposals of each sale, by sale entry id, for the fifo sales whose position's lots
/// are readable (`in_partition`). Any other sale is absent and reads its basis from the holding
/// snapshot.
pub async fn readable_by_sale(
    db: &Db,
    sales: &[SaleRef],
) -> sqlx::Result<HashMap<Uuid, Vec<DisposalRow>>> {
    let fifo: Vec<&SaleRef> = sales.iter().filter(|sale| sale.fifo).collect();
    if fifo.is_empty() {
        return Ok(HashMap::new());
    }
    let mut account_ids: Vec<Uuid> = fifo.iter().map(|sale| sale.account_id).collect();
    account_ids.sort_unstable();
    account_ids.dedup();
    let mut security_ids: Vec<Uuid> = fifo.iter().map(|sale| sale.security_id).collect();
    security_ids.sort_unstable();
    security_ids.dedup();

    let readable = in_partition(db, &account_ids, &security_ids).await?;
    let sale_ids: Vec<Uuid> = fifo
        .iter()
        .filter(|sale| readable.contains(&(sale.account_id, sale.security_id)))
        .map(|sale| sale.sale_entry_id)
        .collect();
    if sale_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows: Vec<DisposalRow> = sqlx::query_as(
        "SELECT sale_entry_id, lot_source_entry_id, qty, unit_cost, currency \
         FROM holding_lot_disposals WHERE sale_entry_id = ANY($1) ORDER BY id",
    )
    .bind(&sale_ids)
    .fetch_all(db)
    .await?;
    let mut by_sale: HashMap<Uuid, Vec<DisposalRow>> = HashMap::new();
    for row in rows {
        by_sale.entry(row.sale_entry_id).or_default().push(row);
    }
    Ok(by_sale)
}

/// The opening-lot fields `move_lots` reads.
#[derive(sqlx::FromRow)]
struct LotState {
    id: Uuid,
    account_id: Uuid,
    qty: Decimal,
    unit_cost: Option<Decimal>,
    currency: String,
}

/// Moves lots to another security with their trades. Derived lots keep their own rows. An opening
/// lot moved onto a position with its own is merged into it: the quantities add, and the cost
/// stays only where both sides know it and agree, in the same currency. An opening lot with no
/// units is dropped when merged, and when the target holds a clamp row (no units), the moved
/// lot's cost and units replace it and the clamp is cleared.
pub async fn move_lots(
    conn: &mut PgConnection,
    derived_ids: &[Uuid],
    opening_ids: &[Uuid],
    to: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE holding_lots SET security_id = $2, updated_at = now() WHERE id = ANY($1)")
        .bind(derived_ids)
        .bind(to)
        .execute(&mut *conn)
        .await?;

    for &lot_id in opening_ids {
        let Some(lot) = sqlx::query_as::<_, LotState>(
            "SELECT id, account_id, qty, unit_cost, currency FROM holding_lots WHERE id = $1",
        )
        .bind(lot_id)
        .fetch_optional(&mut *conn)
        .await?
        else {
            continue;
        };
        let target = sqlx::query_as::<_, LotState>(
            "SELECT id, account_id, qty, unit_cost, currency FROM holding_lots \
             WHERE account_id = $1 AND security_id = $2 AND source_entry_id IS NULL",
        )
        .bind(lot.account_id)
        .bind(to)
        .fetch_optional(&mut *conn)
        .await?;

        match target {
            Some(_) if lot.qty.is_zero() => delete_lot(&mut *conn, lot.id).await?,
            Some(target) if target.qty.is_zero() => {
                sqlx::query(
                    "UPDATE holding_lots SET qty = $2, unit_cost = $3, currency = $4, clamped = false, \
                       updated_at = now() WHERE id = $1",
                )
                .bind(target.id)
                .bind(lot.qty)
                .bind(lot.unit_cost)
                .bind(&lot.currency)
                .execute(&mut *conn)
                .await?;
                delete_lot(&mut *conn, lot.id).await?;
            }
            Some(target) => {
                let unit_cost = match (lot.unit_cost, target.unit_cost) {
                    (Some(moved), Some(kept))
                        if moved == kept && lot.currency == target.currency =>
                    {
                        Some(kept)
                    }
                    _ => None,
                };
                sqlx::query(
                    "UPDATE holding_lots SET qty = $2, unit_cost = $3, updated_at = now() WHERE id = $1",
                )
                .bind(target.id)
                .bind(target.qty + lot.qty)
                .bind(unit_cost)
                .execute(&mut *conn)
                .await?;
                delete_lot(&mut *conn, lot.id).await?;
            }
            None => {
                sqlx::query(
                    "UPDATE holding_lots SET security_id = $2, updated_at = now() WHERE id = $1",
                )
                .bind(lot.id)
                .bind(to)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}

async fn delete_lot(conn: &mut PgConnection, lot_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM holding_lots WHERE id = $1")
        .bind(lot_id)
        .execute(conn)
        .await?;
    Ok(())
}
