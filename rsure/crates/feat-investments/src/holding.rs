//! `Holding` (Sure's app/models/holding.rb): a position's stored row, its cost basis and fallback
//! average cost, its weight and trend, the cost-basis source rules, and the security remap.
//!
//! The stored attributes live in `row`. Answers derived from them are not cached on the row: the
//! fallback average cost is remembered per instance until a save or a reload, as Sure remembers
//! it, and `preload_avg_costs` hands an instance the answer a batch computed for it. Every
//! database read takes the `Db` explicitly and every date comes in as an argument, never from the
//! system clock.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::{Holding as Row, HoldingLot, SecuritySplit};
use kernel::money::{ExchangeError, Money, round};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::engine::cost_basis_reconciler::{self, ExistingHolding};
use crate::engine::cost_book::ratio_of;
use crate::engine::holding_lots;
use crate::engine::lot_book::{CostBasisMethod, LotBook};
use crate::engine::split;
use crate::engine::trade_helpers::INTERNAL_MOVEMENT_LABELS;

/// `Holding::COST_BASIS_SOURCES`.
pub const COST_BASIS_SOURCES: [&str; 3] = ["manual", "calculated", "provider"];

/// `Holding::AVG_COST_REPLAY_ORDER`: the order the calculators replay trades in.
pub const AVG_COST_REPLAY_ORDER: &str =
    "entries.date ASC, entries.created_at ASC, (trades.qty < 0) ASC, entries.id ASC";

const ZERO: Decimal = Decimal::ZERO;

/// A holding row with the answers derived from it.
#[derive(Debug, Clone)]
pub struct Holding {
    pub row: Row,
    /// The row as it was last loaded or saved; `changed` compares against it.
    saved: Option<Row>,
    /// What `preload_avg_costs` computed for this holding, valid while it is unchanged.
    preloaded_avg_cost: Option<Option<Money>>,
    /// The fallback replayed through this holding's own date, nil included.
    replayed_avg_cost: Option<Option<Money>>,
}

/// `Holding::Trend`: the current value against a previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    current: Money,
    previous: Money,
}

impl Trend {
    pub fn new(current: Money, previous: Money) -> Trend {
        Trend { current, previous }
    }

    pub fn current(&self) -> Money {
        self.current
    }

    pub fn previous(&self) -> Money {
        self.previous
    }

    /// `current - previous`.
    pub fn value(&self) -> Money {
        let currency = &self.current.currency().iso_code;
        Money::new(self.current.amount() - self.previous.amount(), currency)
    }

    /// `Trend#percent`: the change against the magnitude of the previous value, to one decimal.
    pub fn percent(&self) -> f64 {
        let current = self.current.amount();
        let previous = self.previous.amount();
        if previous.is_zero() && current.is_zero() {
            return 0.0;
        }
        if previous.is_zero() {
            return if current.is_sign_negative() {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        let change = (current - previous).to_f64().unwrap_or(0.0);
        let percent = change / previous.to_f64().unwrap_or(0.0).abs() * 100.0;
        (percent * 10.0).round() / 10.0
    }
}

/// One trade's columns as the replay reads them (`Holding.avg_cost_row_sql`), oldest first.
#[derive(Debug, Clone, PartialEq)]
struct ReplayRow {
    date: NaiveDate,
    qty: Decimal,
    unit_cost: Option<Decimal>,
    internal_movement: bool,
    replayed: bool,
}

/// A trade row of `preload_avg_costs`, with the account and lot facts the batch reads per holding.
#[derive(Debug, Clone, PartialEq)]
struct BatchRow {
    row: ReplayRow,
    fifo: bool,
    clamped: bool,
}

/// One trade row of `preload_avg_costs`: the holding id, then the replay columns, then the flags.
type PreloadRow = (
    Uuid,
    NaiveDate,
    Option<Decimal>,
    Option<Decimal>,
    bool,
    bool,
    bool,
);

/// The trade entry a sale is priced before (`avg_cost_before`'s `entry`).
#[derive(Debug, Clone)]
struct Cutoff {
    date: NaiveDate,
    created_at: NaiveDateTime,
    sells: bool,
    id: Uuid,
    qty: Decimal,
}

impl Holding {
    /// A holding loaded from the database: its row is what is stored.
    pub fn from_row(row: Row) -> Holding {
        Holding {
            saved: Some(row.clone()),
            row,
            preloaded_avg_cost: None,
            replayed_avg_cost: None,
        }
    }

    /// `Holding.new(...)`: a holding not saved yet, so it is changed by definition.
    pub fn new_unsaved(
        account_id: Uuid,
        security_id: Uuid,
        date: NaiveDate,
        qty: Decimal,
        price: Decimal,
        amount: Decimal,
        currency: &str,
    ) -> Holding {
        let epoch = DateTime::UNIX_EPOCH.naive_utc();
        Holding {
            row: Row {
                id: Uuid::nil(),
                account_id,
                account_provider_id: None,
                amount,
                cost_basis: None,
                cost_basis_carried: false,
                cost_basis_locked: false,
                cost_basis_locked_at: None,
                cost_basis_locked_qty: None,
                cost_basis_locked_unit_cost: None,
                cost_basis_source: None,
                created_at: epoch,
                currency: currency.to_string(),
                date,
                external_id: None,
                price,
                price_at_parity: false,
                provider_security_id: None,
                qty,
                security_id,
                security_locked: false,
                updated_at: epoch,
            },
            saved: None,
            preloaded_avg_cost: None,
            replayed_avg_cost: None,
        }
    }

    /// `Holding.find(id)`.
    pub async fn find(db: &Db, id: Uuid) -> sqlx::Result<Holding> {
        let row: Row = sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await?;
        Ok(Holding::from_row(row))
    }

    /// [`Holding::find`] on the caller's connection, inside its transaction.
    pub async fn find_in(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Holding> {
        let row: Row = sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
            .bind(id)
            .fetch_one(conn)
            .await?;
        Ok(Holding::from_row(row))
    }

    /// `changed?`: the row differs from the one last loaded or saved.
    pub fn changed(&self) -> bool {
        self.saved.as_ref() != Some(&self.row)
    }

    /// `save!` of the whole row. A holding that is not in the database has no row to update.
    pub async fn save(&mut self, db: &Db) -> sqlx::Result<()> {
        let mut conn = db.acquire().await?;
        self.save_in(&mut conn).await
    }

    /// [`Holding::save`] on the caller's connection, inside its transaction.
    pub async fn save_in(&mut self, conn: &mut PgConnection) -> sqlx::Result<()> {
        let row: Row = sqlx::query_as(
            "UPDATE holdings SET account_id = $2, account_provider_id = $3, amount = $4, \
               cost_basis = $5, cost_basis_locked = $6, cost_basis_source = $7, currency = $8, \
               date = $9, external_id = $10, price = $11, provider_security_id = $12, qty = $13, \
               security_id = $14, security_locked = $15, cost_basis_carried = $16, \
               cost_basis_locked_at = $17, cost_basis_locked_qty = $18, \
               cost_basis_locked_unit_cost = $19, price_at_parity = $20, updated_at = now() \
             WHERE id = $1 RETURNING *",
        )
        .bind(self.row.id)
        .bind(self.row.account_id)
        .bind(self.row.account_provider_id)
        .bind(self.row.amount)
        .bind(self.row.cost_basis)
        .bind(self.row.cost_basis_locked)
        .bind(&self.row.cost_basis_source)
        .bind(&self.row.currency)
        .bind(self.row.date)
        .bind(&self.row.external_id)
        .bind(self.row.price)
        .bind(self.row.provider_security_id)
        .bind(self.row.qty)
        .bind(self.row.security_id)
        .bind(self.row.security_locked)
        .bind(self.row.cost_basis_carried)
        .bind(self.row.cost_basis_locked_at)
        .bind(self.row.cost_basis_locked_qty)
        .bind(self.row.cost_basis_locked_unit_cost)
        .bind(self.row.price_at_parity)
        .fetch_one(conn)
        .await?;
        self.saved = Some(row.clone());
        self.row = row;
        self.forget_derived_answers();
        Ok(())
    }

    /// `reload`: the row as stored now. Errors with `RowNotFound` when the holding is gone.
    pub async fn reload(&mut self, db: &Db) -> sqlx::Result<()> {
        self.forget_derived_answers();
        let row: Row = sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
            .bind(self.row.id)
            .fetch_one(db)
            .await?;
        self.saved = Some(row.clone());
        self.row = row;
        Ok(())
    }

    /// `name`: the security's name, or its ticker when it has none.
    pub fn name(security: &kernel::models::Security) -> String {
        security
            .name
            .clone()
            .unwrap_or_else(|| security.ticker.clone())
    }

    /// `weight`: the holding's share of the account, in percent. The denominator is the largest of
    /// the account's balance, its current holdings and this holding, so negative cash cannot push a
    /// weight past 100%.
    pub async fn weight(&self, db: &Db) -> sqlx::Result<Option<Decimal>> {
        let amount = self.row.amount;
        if amount.is_zero() {
            return Ok(Some(ZERO));
        }

        let (account_currency, balance) = account_facts(db, self.row.account_id).await?;
        let value = amount_in_currency(
            db,
            amount,
            &self.row.currency,
            self.row.date,
            &account_currency,
            amount,
        )
        .await?;
        let holdings_total =
            current_holdings_total(db, self.row.account_id, &account_currency).await?;
        let denominator = balance.max(holdings_total).max(value);
        Ok(Some(
            if denominator.is_sign_positive() && !denominator.is_zero() {
                value / denominator * Decimal::ONE_HUNDRED
            } else {
                Decimal::ONE
            },
        ))
    }

    /// `known_cost_basis`: the stored cost basis when it is a real value. A locked one is trusted
    /// even at 0 (airdrops), a calculated one too; any other must be positive, since providers send
    /// 0 when they do not know.
    pub fn known_cost_basis(&self) -> Option<Decimal> {
        let basis = self.row.cost_basis?;
        (self.row.cost_basis_locked
            || basis > ZERO
            || self.row.cost_basis_source.as_deref() == Some("calculated"))
        .then_some(basis)
    }

    /// `stored_avg_cost`: `known_cost_basis` as Money in the holding's currency.
    pub fn stored_avg_cost(&self) -> Option<Money> {
        self.known_cost_basis()
            .map(|basis| Money::new(basis, &self.row.currency))
    }

    /// `avg_cost`: the stored basis when it is known, else the figure a preload gave this holding
    /// (while it is unchanged), else the fallback replayed from the trades through its date.
    pub async fn avg_cost(&mut self, db: &Db) -> sqlx::Result<Option<Money>> {
        if let Some(stored) = self.stored_avg_cost() {
            return Ok(Some(stored));
        }
        if let Some(preloaded) = self.preloaded_avg_cost
            && !self.changed()
        {
            return Ok(preloaded);
        }
        if let Some(replayed) = self.replayed_avg_cost {
            return Ok(replayed);
        }

        let replayed = self.calculate_avg_cost(db, self.row.date, None).await?;
        self.replayed_avg_cost = Some(replayed);
        Ok(replayed)
    }

    /// `avg_cost_before(entry)`: the position's average cost just before the trade `entry_id`,
    /// replayed with that trade and everything after it left out.
    pub async fn avg_cost_before(&self, db: &Db, entry_id: Uuid) -> sqlx::Result<Option<Money>> {
        let cutoff = load_cutoff(db, entry_id).await?;
        self.calculate_avg_cost(db, cutoff.date, Some(&cutoff))
            .await
    }

    /// `trend`: the holding's value against its cost (quantity times average cost). Nil without a
    /// cost.
    pub async fn trend(&mut self, db: &Db) -> sqlx::Result<Option<Trend>> {
        let Some(avg) = self.avg_cost(db).await? else {
            return Ok(None);
        };
        let start_amount = Money::new(self.row.qty * avg.amount(), &avg.currency().iso_code);
        Ok(Some(Trend::new(
            Money::new(self.row.amount, &self.row.currency),
            start_amount,
        )))
    }

    /// `day_change`: against the previous snapshot of the same security and currency in the account.
    pub async fn day_change(&self, db: &Db) -> sqlx::Result<Option<Trend>> {
        let previous: Option<Row> = sqlx::query_as(
            "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 AND currency = $3 \
               AND date < $4 ORDER BY date DESC LIMIT 1",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .bind(&self.row.currency)
        .bind(self.row.date)
        .fetch_optional(db)
        .await?;
        Ok(previous.map(|previous| {
            Trend::new(
                Money::new(self.row.amount, &self.row.currency),
                Money::new(previous.amount, &previous.currency),
            )
        }))
    }

    /// `trades`: the account's trade entries in this security, latest first.
    pub async fn trades(&self, db: &Db) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT entries.id FROM entries \
             JOIN trades ON entries.entryable_type = 'Trade' AND entries.entryable_id = trades.id \
             WHERE entries.account_id = $1 AND trades.security_id = $2 \
             ORDER BY entries.date DESC, entries.created_at DESC",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .fetch_all(db)
        .await
    }

    /// `destroy_holding_and_entries!`: deletes the account's trade entries in this security and the
    /// holding, in one transaction. Sure then queues an account sync, which the caller owns.
    pub async fn destroy_holding_and_entries(self, db: &Db) -> sqlx::Result<()> {
        let mut tx = db.begin().await?;
        sqlx::query(
            "DELETE FROM entries WHERE account_id = $1 AND entryable_type = 'Trade' \
               AND entryable_id IN (SELECT id FROM trades WHERE security_id = $2)",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM holdings WHERE id = $1")
            .bind(self.row.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }

    /// `cost_basis_source_priority`: the rank of the stored source (higher wins).
    pub fn cost_basis_source_priority(&self) -> u8 {
        cost_basis_reconciler::cost_basis_source_priority(self.row.cost_basis_source.as_deref())
    }

    /// `cost_basis_replaceable_by?`: whether `new_source` may overwrite the stored cost basis.
    pub fn cost_basis_replaceable_by(&self, new_source: &str) -> bool {
        cost_basis_reconciler::cost_basis_replaceable_by(
            &ExistingHolding {
                cost_basis: self.row.cost_basis,
                cost_basis_source: self.row.cost_basis_source.clone(),
                cost_basis_locked: self.row.cost_basis_locked,
            },
            new_source,
        )
    }

    /// `open_lots`: the position's open lots, the opening lot first and then by acquisition. Only
    /// the latest row shows them, and only while they add up to it.
    pub async fn open_lots(&self, db: &Db) -> sqlx::Result<Vec<HoldingLot>> {
        let latest: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(date) FROM holdings WHERE account_id = $1 AND security_id = $2",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .fetch_one(db)
        .await?;
        if latest != Some(self.row.date) {
            return Ok(Vec::new());
        }
        let readable =
            holding_lots::in_partition(db, &[self.row.account_id], &[self.row.security_id]).await?;
        if !readable.contains(&(self.row.account_id, self.row.security_id)) {
            return Ok(Vec::new());
        }

        sqlx::query_as(
            "SELECT * FROM holding_lots WHERE account_id = $1 AND security_id = $2 AND qty > 0 \
             ORDER BY acquired_on ASC NULLS FIRST, created_at",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .fetch_all(db)
        .await
    }

    /// `provider_cost_position?`: whether the latest row of the position holds a provider's cost.
    pub async fn provider_cost_position(&self, db: &Db) -> sqlx::Result<bool> {
        self.provider_cost_position_in(&mut *db.acquire().await?)
            .await
    }

    /// [`Holding::provider_cost_position`] on the caller's connection, inside its transaction, so a
    /// check made under the account lock reads the rows as that transaction sees them.
    pub async fn provider_cost_position_in(&self, conn: &mut PgConnection) -> sqlx::Result<bool> {
        let latest: Option<Row> = sqlx::query_as(
            "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 \
             ORDER BY date DESC, id ASC LIMIT 1",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .fetch_optional(conn)
        .await?;
        Ok(latest.is_some_and(|latest| {
            let latest = Holding::from_row(latest);
            latest.row.cost_basis_source.as_deref() == Some("provider")
                && latest.known_cost_basis().is_some()
        }))
    }

    /// `set_manual_cost_basis!`: sets the basis the user typed and locks it. The figure covers
    /// the units held now; a trade entered later is not covered by it, whatever its date.
    pub async fn set_manual_cost_basis(&mut self, db: &Db, value: Decimal) -> sqlx::Result<()> {
        self.row.cost_basis = Some(value);
        self.row.cost_basis_source = Some("manual".to_string());
        self.row.cost_basis_locked = true;
        self.row.cost_basis_carried = false;
        self.row.cost_basis_locked_qty = Some(self.row.qty);
        self.row.cost_basis_locked_unit_cost = Some(value);
        self.row.cost_basis_locked_at = Some(chrono::Utc::now().naive_utc());
        self.save(db).await
    }

    /// `unlock_cost_basis!`: lets provider and calculated figures replace the basis again.
    ///
    /// A lock rolls forward to later rows (the materializer), so unlocking also releases this
    /// position's earlier locks and the rows they were carried onto. A carried row loses its
    /// figure too, for the next sync to work out again. A later lock the user set stays, with
    /// the rows carried from it, and so do other currencies' locks. A released lock keeps no
    /// trace of the quantity and figure it was set for.
    pub async fn unlock_cost_basis(&mut self, db: &Db) -> sqlx::Result<()> {
        let mut tx = db.begin().await?;
        self.row.cost_basis_locked = false;
        self.row.cost_basis_locked_at = None;
        self.row.cost_basis_locked_qty = None;
        self.row.cost_basis_locked_unit_cost = None;
        if self.row.cost_basis_carried {
            self.row.cost_basis_carried = false;
            self.row.cost_basis = None;
            self.row.cost_basis_source = None;
        }
        self.save_in(&mut tx).await?;

        let next_lock: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MIN(date) FROM holdings WHERE account_id = $1 AND security_id = $2 \
               AND currency = $3 AND cost_basis_locked AND NOT cost_basis_carried AND date > $4",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .bind(&self.row.currency)
        .bind(self.row.date)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE holdings SET cost_basis_locked = false, cost_basis_carried = false, \
               cost_basis = NULL, cost_basis_source = NULL, cost_basis_locked_qty = NULL, \
               cost_basis_locked_unit_cost = NULL, cost_basis_locked_at = NULL, updated_at = now() \
             WHERE account_id = $1 AND security_id = $2 AND currency = $3 \
               AND cost_basis_locked AND cost_basis_carried \
               AND ($4::date IS NULL OR date < $4)",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .bind(&self.row.currency)
        .bind(next_lock)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE holdings SET cost_basis_locked = false, cost_basis_locked_qty = NULL, \
               cost_basis_locked_unit_cost = NULL, cost_basis_locked_at = NULL, updated_at = now() \
             WHERE account_id = $1 AND security_id = $2 AND currency = $3 \
               AND cost_basis_locked AND NOT cost_basis_carried AND date < $4",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .bind(&self.row.currency)
        .bind(self.row.date)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }

    /// `cost_basis_known?`: a positive basis with a source.
    pub fn cost_basis_known(&self) -> bool {
        self.row.cost_basis.is_some_and(|basis| basis > ZERO)
            && self.row.cost_basis_source.is_some()
    }

    /// `cost_basis_source_label`: the en locale's name for the source.
    pub fn cost_basis_source_label(&self) -> Option<&'static str> {
        match self.row.cost_basis_source.as_deref()? {
            "manual" => Some("User set"),
            "calculated" => Some("From trades"),
            "provider" => Some("From provider"),
            _ => None,
        }
    }

    /// `security_replaceable_by_provider?`.
    pub fn security_replaceable_by_provider(&self) -> bool {
        !self.row.security_locked
    }

    /// `security_remapped?`: the provider's security differs from the one held, and still exists.
    pub async fn security_remapped(&self, db: &Db) -> sqlx::Result<bool> {
        let Some(provider_security) = self.row.provider_security_id else {
            return Ok(false);
        };
        if provider_security == self.row.security_id {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM securities WHERE id = $1)")
            .bind(provider_security)
            .fetch_one(db)
            .await
    }

    /// `remap_security!`: moves the account's holdings and trades in this security to `new_security`.
    /// A holding that collides with one already in the new security (same date and currency) merges
    /// into it. Afterwards this instance is reloaded, or left as it is when the merge removed it.
    pub async fn remap_security(&mut self, db: &Db, new_security: Uuid) -> sqlx::Result<()> {
        if new_security == self.row.security_id {
            return Ok(());
        }
        let mut tx = db.begin().await?;
        self.remap_security_in(&mut tx, new_security).await?;
        tx.commit().await?;
        self.reload_after_remap(db).await
    }

    /// [`Holding::remap_security`]'s change on the caller's connection, inside its transaction, which
    /// owns the commit (and the account lock and the restatement that go with it). This instance is
    /// left as it was loaded; reload it once the transaction has committed.
    pub async fn remap_security_in(
        &self,
        conn: &mut PgConnection,
        new_security: Uuid,
    ) -> sqlx::Result<()> {
        if new_security == self.row.security_id {
            return Ok(());
        }
        let old_security = self.row.security_id;
        let account = self.row.account_id;

        // (date, currency) pairs where the new security already has holdings. Currency must match to merge.
        let collisions: HashSet<(NaiveDate, String)> = sqlx::query_as::<_, (NaiveDate, String)>(
            "SELECT date, currency FROM holdings WHERE account_id = $1 AND security_id = $2 \
               AND date IN (SELECT date FROM holdings WHERE account_id = $1 AND security_id = $3)",
        )
        .bind(account)
        .bind(new_security)
        .bind(old_security)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();

        let old_rows: Vec<Row> = sqlx::query_as(
            "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 ORDER BY id FOR UPDATE",
        )
        .bind(account)
        .bind(old_security)
        .fetch_all(&mut *conn)
        .await?;

        for holding in old_rows {
            if collisions.contains(&(holding.date, holding.currency.clone())) {
                let existing: Row = sqlx::query_as(
                    "SELECT * FROM holdings WHERE account_id = $1 AND security_id = $2 \
                       AND date = $3 AND currency = $4 FOR UPDATE",
                )
                .bind(account)
                .bind(new_security)
                .bind(holding.date)
                .bind(&holding.currency)
                .fetch_one(&mut *conn)
                .await?;

                let merged_qty = existing.qty + holding.qty;
                let merged_amount = existing.amount + holding.amount;
                let merged_basis = merged_cost_basis(&existing, &holding, merged_qty);
                // amount / qty, as the calculators write amount = qty x price with a positive
                // price; that holds for a negative merged row too. Two rows priced differently
                // can net to a qty and an amount of opposite signs, where that ratio would be
                // negative; the target's price stays then. A merge that nets to zero units gets a
                // zero price even if the amounts leave a remainder.
                let merged_price = if merged_qty.is_zero() {
                    ZERO
                } else if (merged_amount.is_sign_negative()
                    && !merged_amount.is_zero()
                    && merged_qty > ZERO)
                    || (merged_amount > ZERO && merged_qty < ZERO)
                {
                    existing.price
                } else {
                    merged_amount / merged_qty
                };
                // The merged row keeps its own provider tracking when it has some, and takes the
                // destroyed row's otherwise, so later syncs still find it.
                let external_id =
                    if is_blank(&existing.external_id) && !is_blank(&holding.external_id) {
                        holding.external_id.clone()
                    } else {
                        existing.external_id.clone()
                    };
                let provider_security_id = if existing.provider_security_id.is_none() {
                    Some(holding.provider_security_id.unwrap_or(old_security))
                } else {
                    existing.provider_security_id
                };
                let account_provider_id = if existing.account_provider_id.is_none()
                    && holding.account_provider_id.is_some()
                {
                    holding.account_provider_id
                } else {
                    existing.account_provider_id
                };

                // The source row goes first: its external_id sits under a unique index on
                // (account_id, external_id) and is being moved onto the target.
                sqlx::query("DELETE FROM holdings WHERE id = $1")
                    .bind(holding.id)
                    .execute(&mut *conn)
                    .await?;
                let mut update: QueryBuilder<Postgres> =
                    QueryBuilder::new("UPDATE holdings SET qty = ");
                update
                    .push_bind(merged_qty)
                    .push(", amount = ")
                    .push_bind(merged_amount)
                    .push(", price = ")
                    .push_bind(merged_price)
                    .push(", external_id = ")
                    .push_bind(external_id)
                    .push(", provider_security_id = ")
                    .push_bind(provider_security_id)
                    .push(", account_provider_id = ")
                    .push_bind(account_provider_id)
                    .push(", security_locked = true, updated_at = now()");
                if let Some(basis) = &merged_basis {
                    update
                        .push(", cost_basis = ")
                        .push_bind(basis.cost_basis)
                        .push(", cost_basis_source = ")
                        .push_bind(basis.source.clone())
                        .push(", cost_basis_locked = ")
                        .push_bind(basis.locked)
                        .push(", cost_basis_carried = false, cost_basis_locked_qty = ")
                        .push_bind(basis.lock_qty)
                        .push(", cost_basis_locked_unit_cost = ")
                        .push_bind(basis.lock_unit_cost)
                        .push(", cost_basis_locked_at = ")
                        .push_bind(basis.lock_at);
                }
                update.push(" WHERE id = ").push_bind(existing.id);
                update.build().execute(&mut *conn).await?;
            } else {
                // Only the columns this remap owns are written, so a negative derived row still
                // moves.
                sqlx::query(
                    "UPDATE holdings SET provider_security_id = COALESCE(provider_security_id, $2), \
                       security_id = $3, security_locked = true, updated_at = now() WHERE id = $1",
                )
                .bind(holding.id)
                .bind(old_security)
                .bind(new_security)
                .execute(&mut *conn)
                .await?;
            }
        }

        move_trades(&mut *conn, account, old_security, new_security).await?;
        let (derived, opening) = lot_ids(&mut *conn, account, old_security, None).await?;
        holding_lots::move_lots(&mut *conn, &derived, &opening, new_security).await?;

        Ok(())
    }

    /// `reset_security_to_provider!`: moves the holdings, trades and opening lots remapped from the
    /// provider's security back to it. Does nothing when the holding was not remapped.
    pub async fn reset_security_to_provider(&mut self, db: &Db) -> sqlx::Result<()> {
        let mut tx = db.begin().await?;
        if !self.reset_security_to_provider_in(&mut tx).await? {
            return Ok(());
        }
        tx.commit().await?;
        self.reload(db).await
    }

    /// [`Holding::reset_security_to_provider`]'s change on the caller's connection, inside its
    /// transaction, which owns the commit (and the account lock and the restatement that go with
    /// it). Whether anything was reset; this instance is left as it was loaded.
    pub async fn reset_security_to_provider_in(
        &self,
        conn: &mut PgConnection,
    ) -> sqlx::Result<bool> {
        let Some(original) = self.row.provider_security_id else {
            return Ok(false);
        };
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM securities WHERE id = $1)")
                .bind(original)
                .fetch_one(&mut *conn)
                .await?;
        if !exists {
            return Ok(false);
        }

        let account = self.row.account_id;
        let current = self.row.security_id;

        let remapped: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 \
               AND provider_security_id = $3 ORDER BY id FOR UPDATE",
        )
        .bind(account)
        .bind(current)
        .bind(original)
        .fetch_all(&mut *conn)
        .await?;
        for id in remapped {
            sqlx::query(
                "UPDATE holdings SET security_id = $2, security_locked = false, \
                   provider_security_id = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(id)
            .bind(original)
            .execute(&mut *conn)
            .await?;
        }

        // Moves the trades back. Trades that were already in the original security move too; Sure
        // accepts that limit for this rare edge.
        move_trades(&mut *conn, account, current, original).await?;
        let (derived, opening) = lot_ids(&mut *conn, account, current, Some(original)).await?;
        holding_lots::move_lots(&mut *conn, &derived, &opening, original).await?;
        Ok(true)
    }

    /// The reload after a remap: a holding the merge removed has no row to reload, which Sure
    /// rescues as nil.
    async fn reload_after_remap(&mut self, db: &Db) -> sqlx::Result<()> {
        match self.reload(db).await {
            Err(sqlx::Error::RowNotFound) => Ok(()),
            other => other,
        }
    }

    /// `forget_derived_answers`: drops what was remembered from the attributes it was computed from.
    fn forget_derived_answers(&mut self) {
        self.preloaded_avg_cost = None;
        self.replayed_avg_cost = None;
    }

    /// `calculate_avg_cost(through:, before:)`: the fallback replayed from this security's trades in
    /// the account, honouring the clamp and fifo rules.
    async fn calculate_avg_cost(
        &self,
        db: &Db,
        through: NaiveDate,
        before: Option<&Cutoff>,
    ) -> sqlx::Result<Option<Money>> {
        let clamped: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM holding_lots \
               WHERE account_id = $1 AND security_id = $2 AND clamped)",
        )
        .bind(self.row.account_id)
        .bind(self.row.security_id)
        .fetch_one(db)
        .await?;
        if clamped {
            return Ok(None);
        }

        let (account_currency, _, cost_basis_method) =
            account_facts_full(db, self.row.account_id).await?;
        if CostBasisMethod::from_stored(&cost_basis_method) == CostBasisMethod::Fifo {
            if before.is_some() {
                return Ok(None);
            }
            return Ok(fifo_avg_costs(db, std::slice::from_ref(self))
                .await?
                .remove(&self.row.id)
                .flatten());
        }

        let splits: Vec<SecuritySplit> = match before {
            Some(_) => {
                sqlx::query_as(
                    "SELECT * FROM security_splits WHERE security_id = $1 ORDER BY ex_date",
                )
                .bind(self.row.security_id)
                .fetch_all(db)
                .await?
            }
            None => {
                sqlx::query_as(
                    "SELECT * FROM security_splits WHERE security_id = $1 AND ex_date <= $2 \
                     ORDER BY ex_date",
                )
                .bind(self.row.security_id)
                .bind(through.max(self.row.date))
                .fetch_all(db)
                .await?
            }
        };
        // A sale that goes beyond the position is priced at the acquisitions that cover it.
        let sale_qty = before.and_then(|entry| (entry.qty < ZERO).then_some(-entry.qty));
        let rows = self
            .avg_cost_trade_rows(db, &account_currency, through, before)
            .await?;
        Ok(replay_avg_cost(
            &rows,
            &splits,
            self.row.qty,
            self.row.date,
            through,
            &self.row.currency,
            sale_qty,
        ))
    }

    /// This security's trades in the account, in replay order, read through `avg_cost_row_sql`: up
    /// to `through` (or strictly before the `before` entry), plus the later ones when a sale is
    /// priced, so one query serves the walk back to the opening position and the replay.
    async fn avg_cost_trade_rows(
        &self,
        db: &Db,
        account_currency: &str,
        through: NaiveDate,
        before: Option<&Cutoff>,
    ) -> sqlx::Result<Vec<ReplayRow>> {
        let (unit_cost, internal_movement) = avg_cost_row_sql("$2", "$3");
        let lot_joins = avg_cost_lot_joins_sql("$2", "$3");
        let (cutoff, filter) = match before {
            // A row comparison, so it sorts exactly as AVG_COST_REPLAY_ORDER does.
            Some(_) => (
                "(entries.date, entries.created_at, (trades.qty < 0), entries.id) < ($5, $6, $7, $8)",
                String::new(),
            ),
            None => (
                "entries.date <= $5",
                " AND ((entries.date <= $5) OR entries.date <= $6)".to_string(),
            ),
        };
        let sql = format!(
            "SELECT entries.date, trades.qty, {unit_cost}, {internal_movement}, COALESCE({cutoff}, FALSE) \
             FROM trades \
             JOIN entries ON entries.entryable_type = 'Trade' AND entries.entryable_id = trades.id \
               AND entries.account_id = $1 \
             LEFT JOIN exchange_rates ON (exchange_rates.date = entries.date \
               AND exchange_rates.from_currency = trades.currency AND exchange_rates.to_currency = $2) \
             {lot_joins} \
             WHERE trades.security_id = $4{filter} \
             ORDER BY {AVG_COST_REPLAY_ORDER}"
        );

        let query = sqlx::query_as::<_, (NaiveDate, Option<Decimal>, Option<Decimal>, bool, bool)>(
            sqlx::AssertSqlSafe(sql),
        )
        .bind(self.row.account_id)
        .bind(&self.row.currency)
        .bind(account_currency)
        .bind(self.row.security_id);
        let rows = match before {
            Some(entry) => {
                query
                    .bind(entry.date)
                    .bind(entry.created_at)
                    .bind(entry.sells)
                    .bind(entry.id)
                    .fetch_all(db)
                    .await?
            }
            None => {
                query
                    .bind(through)
                    .bind(self.row.date)
                    .fetch_all(db)
                    .await?
            }
        };
        Ok(rows
            .into_iter()
            .map(
                |(date, qty, unit_cost, internal_movement, replayed)| ReplayRow {
                    date,
                    qty: qty.unwrap_or(ZERO),
                    unit_cost,
                    internal_movement,
                    replayed,
                },
            )
            .collect())
    }
}

/// `Holding.preload_avg_costs`: the answers `avg_cost` gives, for many holdings at once: one query
/// for their trades and one for their splits. Holdings with a stored basis, or with unsaved changes,
/// are left alone.
pub async fn preload_avg_costs(db: &Db, holdings: &mut [Holding]) -> sqlx::Result<()> {
    let pending: Vec<usize> = (0..holdings.len())
        .filter(|&index| {
            let holding = &holdings[index];
            holding.known_cost_basis().is_none() && !holding.changed()
        })
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let pending_ids: Vec<Uuid> = pending
        .iter()
        .map(|&index| holdings[index].row.id)
        .collect();

    let (unit_cost, internal_movement) = avg_cost_row_sql("cur.currency", "accounts.currency");
    let lot_joins = avg_cost_lot_joins_sql("cur.currency", "accounts.currency");
    let sql = format!(
        "SELECT cur.id, entries.date, trades.qty, {unit_cost}, {internal_movement}, \
           accounts.cost_basis_method = 'fifo', \
           EXISTS (SELECT 1 FROM holding_lots clamped_lots \
             WHERE clamped_lots.account_id = cur.account_id \
               AND clamped_lots.security_id = cur.security_id AND clamped_lots.clamped) \
         FROM holdings cur \
         JOIN accounts ON accounts.id = cur.account_id \
         JOIN entries ON entries.account_id = cur.account_id AND entries.entryable_type = 'Trade' \
           AND entries.date <= cur.date \
         JOIN trades ON trades.id = entries.entryable_id AND trades.security_id = cur.security_id \
         LEFT JOIN exchange_rates ON (exchange_rates.date = entries.date \
           AND exchange_rates.from_currency = trades.currency AND exchange_rates.to_currency = cur.currency) \
         {lot_joins} \
         WHERE cur.id = ANY($1) \
         ORDER BY cur.id, {AVG_COST_REPLAY_ORDER}"
    );
    let rows: Vec<PreloadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&pending_ids)
        .fetch_all(db)
        .await?;

    let mut grouped: HashMap<Uuid, Vec<BatchRow>> = HashMap::new();
    for (id, date, qty, unit_cost, internal_movement, fifo, clamped) in rows {
        grouped.entry(id).or_default().push(BatchRow {
            row: ReplayRow {
                date,
                qty: qty.unwrap_or(ZERO),
                unit_cost,
                internal_movement,
                replayed: true,
            },
            fifo,
            clamped,
        });
    }

    // A holding with no trades has nothing to replay, so its splits are not read.
    let traded: Vec<&Holding> = pending
        .iter()
        .map(|&index| &holdings[index])
        .filter(|holding| grouped.contains_key(&holding.row.id))
        .collect();
    let mut splits_by_security: HashMap<Uuid, Vec<SecuritySplit>> = HashMap::new();
    if let Some(latest) = traded.iter().map(|holding| holding.row.date).max() {
        let security_ids: Vec<Uuid> = traded
            .iter()
            .map(|holding| holding.row.security_id)
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        let splits: Vec<SecuritySplit> = sqlx::query_as(
            "SELECT * FROM security_splits WHERE security_id = ANY($1) AND ex_date <= $2 \
             ORDER BY ex_date",
        )
        .bind(&security_ids)
        .bind(latest)
        .fetch_all(db)
        .await?;
        for split in splits {
            splits_by_security
                .entry(split.security_id)
                .or_default()
                .push(split);
        }
    }

    // The account decides fifo for a holding that no trade row reaches.
    let unrowed_account_ids: Vec<Uuid> = pending
        .iter()
        .map(|&index| &holdings[index])
        .filter(|holding| !grouped.contains_key(&holding.row.id))
        .map(|holding| holding.row.account_id)
        .collect::<HashSet<Uuid>>()
        .into_iter()
        .collect();
    let fifo_account_ids: HashSet<Uuid> = if unrowed_account_ids.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar(
            "SELECT id FROM accounts WHERE id = ANY($1) AND cost_basis_method = 'fifo'",
        )
        .bind(&unrowed_account_ids)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect()
    };

    let fifo_inputs: Vec<Holding> = pending
        .iter()
        .map(|&index| holdings[index].clone())
        .filter(|holding| match grouped.get(&holding.row.id) {
            Some(rows) => rows[0].fifo,
            None => fifo_account_ids.contains(&holding.row.account_id),
        })
        .collect();
    let lot_costs = fifo_avg_costs(db, &fifo_inputs).await?;

    for index in pending {
        let holding = &mut holdings[index];
        let trade_rows = grouped.get(&holding.row.id);
        let value = match trade_rows {
            Some(rows) if rows[0].clamped => None,
            _ => match lot_costs.get(&holding.row.id) {
                Some(value) => *value,
                None => {
                    let splits: Vec<SecuritySplit> = splits_by_security
                        .get(&holding.row.security_id)
                        .map(|splits| {
                            splits
                                .iter()
                                .filter(|split| split.ex_date <= holding.row.date)
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    let rows: Vec<ReplayRow> = trade_rows
                        .map(|rows| rows.iter().map(|row| row.row.clone()).collect())
                        .unwrap_or_default();
                    replay_avg_cost(
                        &rows,
                        &splits,
                        holding.row.qty,
                        holding.row.date,
                        holding.row.date,
                        &holding.row.currency,
                        None,
                    )
                }
            },
        };
        holding.preloaded_avg_cost = Some(value);
    }
    Ok(())
}

/// The trade-history fallback of `avg_cost` for the investment statement: the average cost per
/// holding id, for the rows that have no known stored basis, in each row's currency. Rows with no
/// figure are left out.
pub fn replayed_avg_costs<'a>(
    db: &'a Db,
    rows: &'a [Row],
) -> analytics::investment_statement::AvgCostFuture<'a> {
    Box::pin(async move {
        let mut holdings: Vec<Holding> = rows.iter().cloned().map(Holding::from_row).collect();
        preload_avg_costs(db, &mut holdings).await?;
        let mut costs = HashMap::new();
        for mut holding in holdings {
            if let Some(cost) = holding.avg_cost(db).await? {
                costs.insert(holding.row.id, cost.amount());
            }
        }
        Ok(costs)
    })
}

/// `Holding.fifo_avg_costs`: the mean of each holding's open lots, by holding id, for the holdings
/// whose lots are readable (`open_lots_for`). The opening lot stays out. A holding with no lots, or
/// with an open lot of no cost or no rate, has no figure.
///
/// A provider can report a holding in another currency than its lots, and a cost basis is what was
/// paid then, so each lot converts at the rate stored for the day it was acquired, and is unknown
/// without one: a neighbouring day's rate is not used, nor is the provider, since costs are read
/// while a page renders. The rates of a batch come in one query.
pub async fn fifo_avg_costs(
    db: &Db,
    holdings: &[Holding],
) -> sqlx::Result<HashMap<Uuid, Option<Money>>> {
    let open = open_lots_for(db, holdings).await?;
    let open_by_holding: Vec<(&Holding, Vec<&HoldingLot>)> = holdings
        .iter()
        .map(|holding| {
            let lots = match open.get(&holding.row.id) {
                Some(Some(lots)) => lots
                    .iter()
                    .filter(|lot| lot.source_entry_id.is_some())
                    .collect(),
                _ => Vec::new(),
            };
            (holding, lots)
        })
        .collect();
    let rates = lot_rates(db, &open_by_holding).await?;

    Ok(open_by_holding
        .into_iter()
        .map(|(holding, lots)| {
            let value = if !lots.is_empty() && lots.iter().all(|lot| lot.unit_cost.is_some()) {
                let costs: Option<Vec<Decimal>> = lots
                    .iter()
                    .map(|lot| lot_cost_in(lot, &holding.row.currency, &rates))
                    .collect();
                costs.map(|costs| {
                    let total_qty: Decimal = lots.iter().map(|lot| lot.qty).sum();
                    Money::new(
                        costs.into_iter().sum::<Decimal>() / total_qty,
                        &holding.row.currency,
                    )
                })
            } else {
                None
            };
            (holding.row.id, value)
        })
        .collect())
}

/// The rates `lot_cost_in` can need, by (from, to, date).
type LotRates = HashMap<(String, String, NaiveDate), Decimal>;

/// `lot_cost_in`: what an open lot cost, in `currency`; `None` without the rate of its acquisition
/// day.
fn lot_cost_in(lot: &HoldingLot, currency: &str, rates: &LotRates) -> Option<Decimal> {
    let cost = lot.qty * lot.unit_cost?;
    if lot.currency == currency {
        return Some(cost);
    }
    let day = lot.acquired_on?;
    rates
        .get(&(lot.currency.clone(), currency.to_owned(), day))
        .map(|rate| cost * rate)
}

/// `lot_rates`: the stored rates the open lots of these holdings need, in one query.
async fn lot_rates(
    db: &Db,
    open_by_holding: &[(&Holding, Vec<&HoldingLot>)],
) -> sqlx::Result<LotRates> {
    let mut wanted: HashSet<(String, String, NaiveDate)> = HashSet::new();
    for (holding, lots) in open_by_holding {
        for lot in lots {
            if lot.currency != holding.row.currency
                && let Some(day) = lot.acquired_on
            {
                wanted.insert((lot.currency.clone(), holding.row.currency.clone(), day));
            }
        }
    }
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let froms: Vec<String> = wanted
        .iter()
        .map(|(from, _, _)| from.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let tos: Vec<String> = wanted
        .iter()
        .map(|(_, to, _)| to.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let days: Vec<NaiveDate> = wanted
        .iter()
        .map(|(_, _, day)| *day)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let rows: Vec<(String, String, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT from_currency, to_currency, date, rate FROM exchange_rates \
         WHERE from_currency = ANY($1) AND to_currency = ANY($2) AND date = ANY($3)",
    )
    .bind(&froms)
    .bind(&tos)
    .bind(&days)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(from, to, day, rate)| ((from, to, day), rate))
        .collect())
}

/// `Holding.open_lots_for`: each holding's open lots by holding id, the opening lot first and then
/// by acquisition. `None` for a holding whose row is not the position's latest, or whose lots do
/// not add up to it: the lots are then not the position as it stands.
pub async fn open_lots_for(
    db: &Db,
    holdings: &[Holding],
) -> sqlx::Result<HashMap<Uuid, Option<Vec<HoldingLot>>>> {
    if holdings.is_empty() {
        return Ok(HashMap::new());
    }
    let account_ids: Vec<Uuid> = holdings
        .iter()
        .map(|h| h.row.account_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let security_ids: Vec<Uuid> = holdings
        .iter()
        .map(|h| h.row.security_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let readable = holding_lots::in_partition(db, &account_ids, &security_ids).await?;
    let latest: Vec<(Uuid, Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT account_id, security_id, MAX(date) FROM holdings \
         WHERE account_id = ANY($1) AND security_id = ANY($2) GROUP BY account_id, security_id",
    )
    .bind(&account_ids)
    .bind(&security_ids)
    .fetch_all(db)
    .await?;
    let latest: HashMap<(Uuid, Uuid), NaiveDate> = latest
        .into_iter()
        .map(|(account, security, date)| ((account, security), date))
        .collect();

    let lots: Vec<HoldingLot> = sqlx::query_as(
        "SELECT * FROM holding_lots WHERE account_id = ANY($1) AND security_id = ANY($2) AND qty > 0 \
         ORDER BY acquired_on ASC NULLS FIRST, created_at",
    )
    .bind(&account_ids)
    .bind(&security_ids)
    .fetch_all(db)
    .await?;
    let mut lots_by_key: HashMap<(Uuid, Uuid), Vec<HoldingLot>> = HashMap::new();
    for lot in lots {
        lots_by_key
            .entry((lot.account_id, lot.security_id))
            .or_default()
            .push(lot);
    }

    Ok(holdings
        .iter()
        .map(|holding| {
            let key = (holding.row.account_id, holding.row.security_id);
            let value = if readable.contains(&key) && latest.get(&key) == Some(&holding.row.date) {
                Some(lots_by_key.get(&key).cloned().unwrap_or_default())
            } else {
                None
            };
            (holding.row.id, value)
        })
        .collect())
}

/// `Holding.replay_avg_cost`: walks the replayed rows and the splits as the calculators do, from the
/// position the rows do not explain, and returns the average cost in `currency`, or nil when it is
/// unknown. With `sale_qty`, the figure is the cost per unit of that sale.
fn replay_avg_cost(
    rows: &[ReplayRow],
    all_splits: &[SecuritySplit],
    qty: Decimal,
    date: NaiveDate,
    through: NaiveDate,
    currency: &str,
    sale_qty: Option<Decimal>,
) -> Option<Money> {
    // Only the book's figures are read, so it keeps no lots: a sale relieves no lot and leaves
    // the pool's average as it stood, so a position with thousands of trades replays in time
    // linear in its trades.
    let mut book = LotBook::without_lots();
    let mut transferred = false;
    let mut position = opening_position(rows, all_splits, qty, date);
    // The opening position is a lot of unknown cost, as the calculators book it.
    book.add_unknown(Some(position), None, None);

    let (earlier, later): (Vec<&SecuritySplit>, Vec<&SecuritySplit>) = all_splits
        .iter()
        .partition(|split| split.ex_date <= through);
    let mut splits: VecDeque<&SecuritySplit> = earlier.into_iter().collect();
    let later_splits: Vec<&SecuritySplit> = later;

    for row in rows {
        if !row.replayed {
            break;
        }
        apply_splits(&mut book, &mut position, &mut splits, row.date);
        let previous_position = position;

        // Units moved in were acquired at a price nothing here knows, so they make the whole
        // position's cost unknown. Units moved out are relieved at the running average.
        if row.internal_movement && row.qty.is_sign_positive() && !row.qty.is_zero() {
            transferred = true;
            book.add_unknown(Some(row.qty), None, None);
        } else {
            book.apply(row.unit_cost, Some(row.qty), None, None, None);
        }

        position += row.qty;
        // Only a genuine downward crossing through zero clears the mark.
        if previous_position.is_sign_positive() && !previous_position.is_zero() && position <= ZERO
        {
            transferred = false;
        }
    }
    apply_splits(&mut book, &mut position, &mut splits, through);

    let mut average = if transferred {
        None
    } else {
        book.average_cost()
    };
    let held = sale_qty.map(|sale| sale.min(book.open_qty()));
    if let (Some(sale), Some(held)) = (sale_qty, held)
        && held < sale
    {
        if held.is_sign_positive() && !held.is_zero() && average.is_none() {
            return None;
        }
        // The rows after the first one not replayed: the acquisitions that can cover the sale.
        let cover_rows: Vec<&ReplayRow> =
            rows.iter().skip_while(|row| row.replayed).skip(1).collect();
        let cover =
            shortfall_cover_cost(&cover_rows, &later_splits, book.shortfall(), sale - held)?;
        average = Some((average.unwrap_or(ZERO) * held + cover) / sale);
    }
    let average = average?;

    // Rounded to the scale `cost_basis` is stored at, unless that scale would zero a real cost.
    let rounded = round(average, 4);
    let amount = if rounded.is_zero() && !average.is_zero() {
        average
    } else {
        rounded
    };
    Some(Money::new(amount, currency))
}

/// Applies every split with an ex-date on or before `up_to` to the book and the position.
fn apply_splits(
    book: &mut LotBook,
    position: &mut Decimal,
    splits: &mut VecDeque<&SecuritySplit>,
    up_to: NaiveDate,
) {
    while splits.front().is_some_and(|split| split.ex_date <= up_to) {
        let Some(split) = splits.pop_front() else {
            break;
        };
        let ratio = ratio_of(split);
        book.split(ratio);
        *position = split::scale(*position, ratio);
    }
}

/// `shortfall_cover_cost`: what `short` units sold beyond the position cost, priced as the lot book
/// prices a fifo sale's shortfall: the acquisitions after the sale fill the oldest shortfall first.
/// None when a split comes first, a covering acquisition has no known cost, or the rows never
/// cover the shortfall.
fn shortfall_cover_cost(
    rows: &[&ReplayRow],
    splits: &[&SecuritySplit],
    ahead: Decimal,
    short: Decimal,
) -> Option<Decimal> {
    let mut cost = ZERO;
    let mut ahead = ahead;
    let mut short = short;
    for row in rows {
        if splits.iter().any(|split| split.ex_date <= row.date) {
            return None;
        }
        if !row.qty.is_sign_positive() || row.qty.is_zero() {
            continue;
        }

        let ahead_filled = row.qty.min(ahead);
        ahead -= ahead_filled;
        let filled = (row.qty - ahead_filled).min(short);
        if !filled.is_sign_positive() || filled.is_zero() {
            continue;
        }
        if row.internal_movement {
            return None;
        }
        let unit_cost = row.unit_cost?;

        cost += filled * unit_cost;
        short -= filled;
        if short.is_zero() {
            return Some(cost);
        }
    }
    None
}

/// `opening_position`: the position held before the first row: the holding's quantity with every
/// trade and split up to its date undone, latest first. A split applies at the open of its ex-date,
/// so it is undone after that day's trades.
fn opening_position(
    rows: &[ReplayRow],
    splits: &[SecuritySplit],
    qty: Decimal,
    date: NaiveDate,
) -> Decimal {
    let mut position = qty;
    let mut pending: Vec<&SecuritySplit> = splits
        .iter()
        .filter(|split| split.ex_date <= date)
        .collect();

    for row in rows.iter().rev() {
        if row.date > date {
            continue;
        }
        while pending.last().is_some_and(|split| split.ex_date > row.date) {
            if let Some(split) = pending.pop() {
                position = split::unscale(position, ratio_of(split));
            }
        }
        position -= row.qty;
    }
    for split in pending.iter().rev() {
        position = split::unscale(position, ratio_of(split));
    }
    position
}

/// `Holding.avg_cost_row_sql`: the per-trade unit cost (the fee included on a purchase, converted
/// into the holding's currency) and the internal-movement flag, as SQL over `trades`, `entries`, the
/// trade's `exchange_rates` row and the lot joins. The two arguments are SQL expressions.
fn avg_cost_row_sql(holding_currency: &str, account_currency: &str) -> (String, String) {
    let own_rate = "CASE jsonb_typeof(trades.extra->'exchange_rate') \
        WHEN 'number' THEN CASE WHEN abs((trades.extra->>'exchange_rate')::numeric) < 1e20 \
          THEN (trades.extra->>'exchange_rate')::numeric END \
        WHEN 'string' THEN CASE WHEN trades.extra->>'exchange_rate' ~ '^[[:space:]]*[+-]?([0-9]{1,20}([.][0-9]{0,20})?|[.][0-9]{1,20})[[:space:]]*$' \
          THEN (trades.extra->>'exchange_rate')::numeric END END";
    let rate = format!(
        "CASE WHEN {holding_currency} = {account_currency} THEN COALESCE({own_rate}, exchange_rates.rate) \
         ELSE exchange_rates.rate END"
    );
    let factor = format!(
        "CASE WHEN trades.currency <> {holding_currency} THEN CASE WHEN {rate} > 0 THEN {rate} END ELSE 1 END"
    );
    let lot_factor = format!(
        "CASE WHEN {holding_currency} = {account_currency} THEN 1 WHEN lot_rates.rate > 0 THEN lot_rates.rate END"
    );
    let unit_cost = format!(
        "CASE WHEN lots.id IS NOT NULL THEN lots.manual_total_cost / trades.qty * {lot_factor} \
         WHEN trades.qty > 0 THEN (trades.price + COALESCE(trades.fee, 0) / trades.qty) * {factor} END"
    );
    let labels = INTERNAL_MOVEMENT_LABELS
        .iter()
        .map(|label| format!("'{label}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let internal_movement = format!(
        "COALESCE(trades.investment_activity_label IN ({labels}), FALSE) AND lots.id IS NULL"
    );
    (unit_cost, internal_movement)
}

/// `Holding.avg_cost_lot_joins_sql`: the costed lot an acquisition opened (`lots`), and the rate on
/// the acquisition's day from the account's currency into the holding's (`lot_rates`).
fn avg_cost_lot_joins_sql(holding_currency: &str, account_currency: &str) -> String {
    format!(
        "LEFT JOIN holding_lots lots ON lots.account_id = entries.account_id \
           AND lots.source_entry_id = entries.id AND lots.manual_total_cost IS NOT NULL AND trades.qty > 0 \
         LEFT JOIN exchange_rates lot_rates ON (lot_rates.date = entries.date \
           AND lot_rates.from_currency = {account_currency} AND lot_rates.to_currency = {holding_currency})"
    )
}

/// The trade entry `avg_cost_before` prices against.
async fn load_cutoff(db: &Db, entry_id: Uuid) -> sqlx::Result<Cutoff> {
    let (date, created_at, qty, id): (NaiveDate, NaiveDateTime, Option<Decimal>, Uuid) =
        sqlx::query_as(
            "SELECT entries.date, entries.created_at, trades.qty, entries.id FROM entries \
             JOIN trades ON entries.entryable_type = 'Trade' AND entries.entryable_id = trades.id \
             WHERE entries.id = $1",
        )
        .bind(entry_id)
        .fetch_one(db)
        .await?;
    let qty = qty.unwrap_or(ZERO);
    Ok(Cutoff {
        date,
        created_at,
        sells: qty < ZERO,
        id,
        qty,
    })
}

/// Moves the account's trades in `from` to `to`.
async fn move_trades(
    conn: &mut PgConnection,
    account: Uuid,
    from: Uuid,
    to: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE trades SET security_id = $3 WHERE security_id = $2 AND id IN ( \
           SELECT entryable_id FROM entries WHERE account_id = $1 AND entryable_type = 'Trade')",
    )
    .bind(account)
    .bind(from)
    .bind(to)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The lot ids of the account's position in `security`: the derived lots (bought by a trade) and the
/// opening lots. With `origin`, only the opening lots that came from that origin security.
async fn lot_ids(
    conn: &mut PgConnection,
    account: Uuid,
    security: Uuid,
    origin: Option<Uuid>,
) -> sqlx::Result<(Vec<Uuid>, Vec<Uuid>)> {
    let derived: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM holding_lots WHERE account_id = $1 AND security_id = $2 \
           AND source_entry_id IS NOT NULL",
    )
    .bind(account)
    .bind(security)
    .fetch_all(&mut *conn)
    .await?;
    let opening: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM holding_lots WHERE account_id = $1 AND security_id = $2 \
           AND source_entry_id IS NULL AND ($3::uuid IS NULL OR origin_security_id = $3)",
    )
    .bind(account)
    .bind(security)
    .bind(origin)
    .fetch_all(&mut *conn)
    .await?;
    Ok((derived, opening))
}

/// The account's currency and balance.
async fn account_facts(db: &Db, account: Uuid) -> sqlx::Result<(String, Decimal)> {
    let (currency, balance, _) = account_facts_full(db, account).await?;
    Ok((currency, balance))
}

/// The account's currency, balance and cost-basis method.
async fn account_facts_full(db: &Db, account: Uuid) -> sqlx::Result<(String, Decimal, String)> {
    let (currency, balance, method): (Option<String>, Option<Decimal>, String) =
        sqlx::query_as("SELECT currency, balance, cost_basis_method FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(db)
            .await?;
    Ok((
        currency.unwrap_or_default(),
        balance.unwrap_or(ZERO),
        method,
    ))
}

/// `Account#current_holdings.sum { amount_in_account_currency(unconvertible: 0) }`. Provider-linked
/// holdings count from the latest provider date only; otherwise the latest row per security in the
/// account's currency. This is the account's own selection, not the investment statement's.
async fn current_holdings_total(
    db: &Db,
    account: Uuid,
    account_currency: &str,
) -> sqlx::Result<Decimal> {
    let rows: Vec<(Decimal, String, NaiveDate)> = sqlx::query_as(
        "SELECT h.amount, h.currency, h.date FROM holdings h \
         WHERE h.account_id = $1 AND h.qty <> 0 AND ( \
           (EXISTS (SELECT 1 FROM holdings p WHERE p.account_id = $1 AND p.account_provider_id IS NOT NULL) \
             AND h.account_provider_id IS NOT NULL \
             AND h.date = (SELECT MAX(e.date) FROM holdings e \
               WHERE e.account_id = $1 AND e.account_provider_id IS NOT NULL)) \
           OR (NOT EXISTS (SELECT 1 FROM holdings p WHERE p.account_id = $1 AND p.account_provider_id IS NOT NULL) \
             AND h.currency = $2 \
             AND h.id IN (SELECT DISTINCT ON (security_id) id FROM holdings \
               WHERE account_id = $1 AND currency = $2 ORDER BY security_id, date DESC)))",
    )
    .bind(account)
    .bind(account_currency)
    .fetch_all(db)
    .await?;

    let mut total = ZERO;
    for (amount, currency, date) in rows {
        total += amount_in_currency(db, amount, &currency, date, account_currency, ZERO).await?;
    }
    Ok(total)
}

/// `amount_in_account_currency`: `amount` in `to` at the rate of `date`, or `unconvertible` when no
/// rate converts it.
async fn amount_in_currency(
    db: &Db,
    amount: Decimal,
    currency: &str,
    date: NaiveDate,
    to: &str,
    unconvertible: Decimal,
) -> sqlx::Result<Decimal> {
    if currency == to {
        return Ok(amount);
    }
    match Money::new(amount, currency)
        .exchange_to(db, to, date, None)
        .await
    {
        Ok(money) => Ok(money.amount()),
        Err(ExchangeError::Database(error)) => Err(error),
        Err(_) => Ok(unconvertible),
    }
}

/// A blank text column: NULL or empty.
fn is_blank(text: &Option<String>) -> bool {
    text.as_deref().is_none_or(str::is_empty)
}

/// The cost basis columns a remap merge writes onto the surviving row.
struct MergedBasis {
    cost_basis: Option<Decimal>,
    source: Option<String>,
    locked: bool,
    lock_qty: Option<Decimal>,
    lock_unit_cost: Option<Decimal>,
    lock_at: Option<NaiveDateTime>,
}

/// `Holding#known_cost_basis` of a stored row.
fn known_basis(row: &Row) -> Option<Decimal> {
    let basis = row.cost_basis?;
    (row.cost_basis_locked
        || basis > ZERO
        || row.cost_basis_source.as_deref() == Some("calculated"))
    .then_some(basis)
}

/// `merged_cost_basis_attrs`: the cost basis columns for a remap merge of `moved` into `existing`,
/// or none when the merge leaves no units held (the target's basis stays).
///
/// The merged figure is made of the rows that hold units: a negative row is units gone, not units
/// bought, so it adds no cost and a lock on it is dropped with it. When every row holding units
/// knows its basis the result is their weighted blend. A figure the user locked on any of them
/// locks the result, so the next sync keeps it; otherwise the result keeps the source of the
/// first row holding units. A row a lock was only carried onto is not the user's statement, so it
/// locks nothing. If any of them has no known basis, the merged basis is unknown and unlocked:
/// no cost is stated for units nobody costed.
fn merged_cost_basis(existing: &Row, moved: &Row, merged_qty: Decimal) -> Option<MergedBasis> {
    if merged_qty <= ZERO {
        return None;
    }
    let held: Vec<&Row> = [existing, moved]
        .into_iter()
        .filter(|row| row.qty > ZERO)
        .collect();
    let unlocked = |cost_basis, source| MergedBasis {
        cost_basis,
        source,
        locked: false,
        lock_qty: None,
        lock_unit_cost: None,
        lock_at: None,
    };
    let known: Option<Vec<(Decimal, &Row)>> = held
        .iter()
        .map(|row| known_basis(row).map(|basis| (basis, *row)))
        .collect();
    let Some(known) = known else {
        return Some(unlocked(None, None));
    };

    let held_qty: Decimal = held.iter().map(|row| row.qty).sum();
    let blend = known
        .iter()
        .map(|(basis, row)| *basis * row.qty)
        .sum::<Decimal>()
        / held_qty;
    let locks: Vec<&Row> = held
        .iter()
        .copied()
        .filter(|row| row.cost_basis_locked && !row.cost_basis_carried)
        .collect();
    if locks.is_empty() {
        return Some(unlocked(Some(blend), held[0].cost_basis_source.clone()));
    }

    // One lock keeps its own units, figure and time. Two cannot both fit in one row's lock, and
    // mixing their times would misjudge which trades either covered, so they become a new lock,
    // set at the merge, on every unit held at the blend.
    let (lock_qty, lock_unit_cost, lock_at) = match locks.as_slice() {
        [only] => (
            only.cost_basis_locked_qty,
            only.cost_basis_locked_unit_cost,
            only.cost_basis_locked_at,
        ),
        _ => (
            Some(locks.iter().map(|row| row.qty).sum()),
            Some(blend),
            Some(chrono::Utc::now().naive_utc()),
        ),
    };
    Some(MergedBasis {
        cost_basis: Some(blend),
        source: Some("manual".to_string()),
        locked: true,
        lock_qty,
        lock_unit_cost,
        lock_at,
    })
}
