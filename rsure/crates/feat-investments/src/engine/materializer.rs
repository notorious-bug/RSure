//! `Holding::Materializer`: turns the calculators' output into the persisted holdings, lots and
//! disposals of an account, and hands the balance sync the non-cash value of each date.
//!
//! The calculators only read. A run takes the account's row lock first, then reads and writes on
//! one connection in one transaction, so a run that fails leaves the account's rows as they were.
//! The `_in` entry points run on a caller's transaction, which lets an edit and its restatement
//! commit together; the pool entry points open their own.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::fx;
use kernel::hooks::HoldingsValues;
use kernel::models::{Family, SecuritySplit};
use kernel::money::{ExchangeError, Money};
use rust_decimal::Decimal;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::cost_basis_reconciler::{ExistingHolding, reconcile};
use super::cost_book::{CalcInputs, CalculationResult, CostBook, load_inputs_in, ratio_of};
use super::forward_calculator::ForwardCalculator;
use super::holding_data::HoldingData;
use super::holding_lots::{self, DisposalRow, LotRow};
use super::lot_book::{CostBasisMethod, Lot, LotBook};
use super::portfolio_snapshot::PortfolioSnapshot;
use super::reverse_calculator::ReverseCalculator;
use super::split::{Ratio, unscale};

/// Rows per upsert statement, so the rows of a large history never sit in memory all at once.
const PERSIST_BATCH_SIZE: usize = 2_000;

/// Which calculator an account is materialized with: reverse from the provider's snapshot when
/// the account is linked, forward from its first trade otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Forward,
    Reverse,
}

/// The holding sync for one account, as the balance sync's `HoldingsRequest` hook runs it: the
/// family's "today" (its time zone, at `at`), the strategy the link decides, then the persisted
/// holdings' non-cash value per date in the account's currency.
pub async fn materialize_account(
    db: &Db,
    family_id: Uuid,
    account_id: Uuid,
    at: DateTime<Utc>,
) -> sqlx::Result<HoldingsValues> {
    let family: Family = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await?;
    let today = family.local_date(at);

    let strategy = strategy_in(&mut *db.acquire().await?, account_id).await?;

    let mut trade_fallback = TradeFallback::default();
    if strategy == Strategy::Reverse {
        trade_fallback = materialize_reverse_with_trade_fallback(db, account_id, today).await?;
    } else {
        materialize_holdings(db, account_id, strategy, today, None).await?;
    }
    let mut values = holdings_values(db, account_id).await?;
    values.trade_fallback = trade_fallback;
    Ok(values)
}

/// What the reverse run learned about the trade fallback, for the balance sync that follows it.
pub use kernel::hooks::TradeFallback;

/// The reverse holdings calculator works back from a provider's holdings snapshot. A linked
/// account whose provider sends balances but no positions has none, so its recorded trades would
/// never become holdings. Those come from the trades instead, as for a manual account, while the
/// balance stays anchored on the provider's figure. A security whose trade history is incomplete
/// stays on the reverse path, as it would without the fallback.
///
/// Everything runs in one transaction under the account lock.
async fn materialize_reverse_with_trade_fallback(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
) -> sqlx::Result<TradeFallback> {
    let mut tx = db.begin().await?;
    holding_lots::lock_account(&mut tx, account_id).await?;

    let eligible = latest_provider_snapshot_date(&mut tx, account_id)
        .await?
        .is_none();
    let had_derived_position = eligible && derived_position(&mut tx, account_id).await?;
    let had_calculated_position = eligible && calculated_position(&mut tx, account_id).await?;
    let has_trades = trades_exist(&mut tx, account_id).await?;

    // The forward calculation over the whole account, run once: it decides which securities are
    // complete and supplies their holdings.
    let mut built = None;
    let mut incomplete: HashSet<Uuid> = HashSet::new();
    let mut from_trades = false;
    if eligible {
        if has_trades {
            let inputs = load_inputs_in(&mut tx, account_id, today, false, None).await?;
            let result = ForwardCalculator::new(&inputs, None, today, LotBook::new).calculate();
            // A provider's trade history can begin after a position was opened (Plaid sends at
            // most two years), so a sell can arrive without its buy. Built from zero that goes
            // negative, on the latest day or on any day before a later buy. Judged per security.
            incomplete = result
                .holdings
                .iter()
                .filter(|holding| holding.qty < Decimal::ZERO)
                .map(|holding| holding.security_id)
                .collect();
            built = Some((inputs, result));
            let traded: Vec<Uuid> = traded_security_ids(&mut tx, account_id).await?;
            from_trades = traded.iter().any(|id| !incomplete.contains(id));
        } else {
            from_trades = true;
        }
    }

    // Where the fallback stands aside for a position it had built, the reverse path would read
    // that position back as the provider's snapshot and keep it. Clearing the rows first leaves
    // the account as it reads without the fallback.
    if from_trades {
        if !incomplete.is_empty() {
            let ids: Vec<Uuid> = incomplete.iter().copied().collect();
            clear_derived_holdings(&mut tx, account_id, Some(&ids)).await?;
        }
    } else if had_derived_position {
        clear_derived_holdings(&mut tx, account_id, None).await?;
    }

    if from_trades {
        if let Some((inputs, result)) = built {
            let kept = CalculationResult {
                holdings: result
                    .holdings
                    .iter()
                    .filter(|holding| !incomplete.contains(&holding.security_id))
                    .cloned()
                    .collect(),
                ..result
            };
            persist_result(&mut tx, &inputs, kept, Strategy::Forward, None, today, true).await?;
        } else {
            // No trades left: the fallback's own rows are purged.
            let inputs = load_inputs_in(&mut tx, account_id, today, false, None).await?;
            let empty = CalculationResult {
                holdings: Vec::new(),
                lots_by_security: HashMap::new(),
                lot_disposals_by_security: HashMap::new(),
                clamped_security_ids: HashSet::new(),
            };
            persist_result(
                &mut tx,
                &inputs,
                empty,
                Strategy::Forward,
                None,
                today,
                true,
            )
            .await?;
        }
        if !incomplete.is_empty() {
            let ids: Vec<Uuid> = incomplete.iter().copied().collect();
            materialize_holdings_in(&mut tx, account_id, Strategy::Reverse, today, Some(&ids))
                .await?;
        }
    } else {
        materialize_holdings_in(&mut tx, account_id, Strategy::Reverse, today, None).await?;
    }
    tx.commit().await?;

    Ok(TradeFallback {
        from_trades,
        had_derived_position,
        had_calculated_position,
        has_trades,
    })
}

async fn latest_provider_snapshot_date(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> sqlx::Result<Option<NaiveDate>> {
    sqlx::query_scalar(
        "SELECT MAX(date) FROM holdings WHERE account_id = $1 AND account_provider_id IS NOT NULL",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
}

/// A linked account without a provider snapshot holds a position the fallback built: a latest
/// non-provider row with a quantity (`current_holdings.exists?`).
async fn derived_position(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM holdings h JOIN accounts a ON a.id = h.account_id \
         WHERE h.account_id = $1 AND h.currency = a.currency AND h.qty <> 0 \
           AND h.id IN (SELECT DISTINCT ON (security_id) id FROM holdings \
                        WHERE account_id = $1 AND currency = a.currency \
                        ORDER BY security_id, date DESC))",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
}

/// Any non-provider row with a quantity, on any day. Wider than [`derived_position`]: a position
/// the fallback built and then closed ends on a zero row it leaves out, yet the cash it wrote came
/// from a day the position was open.
async fn calculated_position(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM holdings WHERE account_id = $1 \
           AND account_provider_id IS NULL AND qty <> 0)",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
}

async fn trades_exist(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries WHERE account_id = $1 AND entryable_type = 'Trade')",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
}

async fn traded_security_ids(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT DISTINCT t.security_id FROM trades t \
         JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' \
         WHERE e.account_id = $1",
    )
    .bind(account_id)
    .fetch_all(conn)
    .await
}

/// `clear_derived_holdings`: removes the rows the fallback built, for the securities given or the
/// whole account. A row with a locked cost basis carries a figure the user entered, which nothing
/// can rebuild: it stays, at a zero quantity so it reads as no position, and the rows later
/// written onto its date keep that figure.
async fn clear_derived_holdings(
    conn: &mut PgConnection,
    account_id: Uuid,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE holdings SET qty = 0, amount = 0, updated_at = now() \
         WHERE account_id = $1 AND account_provider_id IS NULL AND cost_basis_locked \
           AND ($2::uuid[] IS NULL OR security_id = ANY($2))",
    )
    .bind(account_id)
    .bind(security_ids)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL \
           AND NOT cost_basis_locked AND ($2::uuid[] IS NULL OR security_id = ANY($2))",
    )
    .bind(account_id)
    .bind(security_ids)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The strategy an account is materialized with: reverse when it has a provider link (an
/// `AccountProvider`, a Plaid or a SimpleFIN account), forward otherwise (`Account#linked?`).
pub async fn strategy_in(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<Strategy> {
    let linked: bool = sqlx::query_scalar(
        "SELECT (EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
           OR EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
           OR EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id)) \
         FROM accounts a WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await?;
    Ok(if linked {
        Strategy::Reverse
    } else {
        Strategy::Forward
    })
}

/// The non-cash value of each date the account has a holding on, converted to the account's
/// currency the way the balance sync converts the stored rows: at the stored rate, or 1:1 when
/// there is none.
pub async fn holdings_values(db: &Db, account_id: Uuid) -> sqlx::Result<HoldingsValues> {
    let account_currency: Option<String> =
        sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(db)
            .await?;
    let account_currency =
        account_currency.ok_or_else(|| sqlx::Error::Decode("account without a currency".into()))?;

    let rows: Vec<(NaiveDate, Decimal, String, bool)> = sqlx::query_as(
        "SELECT date, amount, currency, price_at_parity FROM holdings WHERE account_id = $1",
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;
    let mut values = HoldingsValues::default();
    for (date, amount, currency, price_at_parity) in rows {
        let converted = if currency == account_currency {
            amount
        } else {
            match fx::rate(db, &currency, &account_currency, date).await? {
                Some(rate) if rate > Decimal::ZERO => amount * rate,
                _ => {
                    // Counted at 1:1, which misstates the date by the FX gap. A zero-amount row,
                    // such as a sold-out position the calculator still prices, misstates nothing.
                    if !amount.is_zero() {
                        values.parity_dates.insert(date);
                    }
                    amount
                }
            }
        };
        // A row the holdings calculator priced at 1:1 is stored in the account's currency and
        // marked.
        if price_at_parity && !amount.is_zero() {
            values.parity_dates.insert(date);
        }
        *values.totals.entry(date).or_default() += converted;
    }
    Ok(values)
}

/// `Holding::Materializer.new(account, strategy:, security_ids:).materialize_holdings` with the
/// lot book the calculators use.
pub async fn materialize_holdings(
    db: &Db,
    account_id: Uuid,
    strategy: Strategy,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<HoldingData>> {
    materialize_holdings_with_books(db, account_id, strategy, today, security_ids, LotBook::new)
        .await
}

/// [`materialize_holdings`] with the calculators' cost books built by `new_book`, which is where a
/// test stands in for `Holding::LotBook.new`.
pub async fn materialize_holdings_with_books<B, F>(
    db: &Db,
    account_id: Uuid,
    strategy: Strategy,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
    new_book: F,
) -> sqlx::Result<Vec<HoldingData>>
where
    B: CostBook,
    F: FnMut(CostBasisMethod) -> B,
{
    let mut tx = db.begin().await?;
    let holdings = materialize_holdings_with_books_in(
        &mut tx,
        account_id,
        strategy,
        today,
        security_ids,
        new_book,
    )
    .await?;
    tx.commit().await?;
    Ok(holdings)
}

/// [`materialize_holdings`] inside the caller's transaction, on its connection: the account row is
/// locked first, then everything is read through the connection, so the run sees what the
/// transaction has already written (a remap, a lot's new cost) and the writes commit or roll back
/// with it. Nothing here takes a second pool connection, which a transaction holding the account
/// lock could not wait on.
pub async fn materialize_holdings_in(
    conn: &mut PgConnection,
    account_id: Uuid,
    strategy: Strategy,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<HoldingData>> {
    materialize_holdings_with_books_in(
        conn,
        account_id,
        strategy,
        today,
        security_ids,
        LotBook::new,
    )
    .await
}

/// [`materialize_holdings_in`] with the calculators' cost books built by `new_book`.
pub async fn materialize_holdings_with_books_in<B, F>(
    conn: &mut PgConnection,
    account_id: Uuid,
    strategy: Strategy,
    today: NaiveDate,
    security_ids: Option<&[Uuid]>,
    new_book: F,
) -> sqlx::Result<Vec<HoldingData>>
where
    B: CostBook,
    F: FnMut(CostBasisMethod) -> B,
{
    // The lock comes before any read, so the calculation is of the rows the writes will replace.
    holding_lots::lock_account(conn, account_id).await?;
    let inputs = load_inputs_in(
        conn,
        account_id,
        today,
        strategy == Strategy::Reverse,
        security_ids,
    )
    .await?;
    let result = match strategy {
        Strategy::Forward => {
            ForwardCalculator::new(&inputs, security_ids, today, new_book).calculate()
        }
        Strategy::Reverse => {
            let snapshot = PortfolioSnapshot::load_in(conn, account_id).await?;
            ReverseCalculator::new(&inputs, &snapshot, security_ids, today, new_book).calculate()
        }
    };
    persist_result(conn, &inputs, result, strategy, security_ids, today, false).await
}

/// Persists what a calculator produced, as `Holding::Materializer` does after calculating.
/// `precalculated` is a caller's calculation persisted in place of running the calculator again:
/// only the lots of the securities its holdings cover are stored, and any opening lot an earlier
/// reverse walk left for them goes, since trades alone fully explain them.
async fn persist_result(
    conn: &mut PgConnection,
    inputs: &CalcInputs,
    result: CalculationResult,
    strategy: Strategy,
    security_ids: Option<&[Uuid]>,
    today: NaiveDate,
    precalculated: bool,
) -> sqlx::Result<Vec<HoldingData>> {
    let account_id = inputs.account.id;
    let result = if precalculated {
        let kept: HashSet<Uuid> = result.holdings.iter().map(|h| h.security_id).collect();
        CalculationResult {
            lots_by_security: result
                .lots_by_security
                .into_iter()
                .filter(|(security_id, _)| kept.contains(security_id))
                .collect(),
            ..result
        }
    } else {
        result
    };
    let costed = costed_security_ids(&result);
    let lookups = Lookups::load(conn, account_id, &costed).await?;
    let persist = Persist {
        inputs,
        result: &result,
        lookups: &lookups,
        security_ids,
        today,
        openings: strategy == Strategy::Reverse || precalculated,
    };

    persist.persist_holdings(conn, &result.holdings).await?;
    persist.persist_lots(conn).await?;

    if strategy == Strategy::Forward && security_ids.is_none() {
        purge_stale_holdings(conn, inputs).await?;
    }

    // Clean up only calculated holdings that are directly shadowed by a provider snapshot
    // on the same date and security (in any currency). Historical calculated rows for provider-linked
    // securities are still needed to derive sane balance charts between sync snapshots.
    cleanup_shadowed_calculated_holdings(conn, account_id).await?;

    // Also remove non-provider rows on the provider's latest snapshot date for securities
    // that appear in the provider snapshot. The provider snapshot is authoritative for
    // those securities on that day, even when it is denominated in a different currency
    // than the account or the reverse-calculated holdings.
    cleanup_stale_calculated_rows_on_latest_provider_snapshot(conn, account_id).await?;

    Ok(result.holdings)
}

/// The securities whose cost basis is worked out from provider snapshots and splits: the ones
/// with holdings, and the ones with lots (which can exist with no holding).
fn costed_security_ids(result: &CalculationResult) -> Vec<Uuid> {
    let mut ids: HashSet<Uuid> = result.holdings.iter().map(|h| h.security_id).collect();
    ids.extend(result.lots_by_security.keys().copied());
    ids.into_iter().collect()
}

/// What the persistence reads from the database before it writes.
struct Lookups {
    /// The provider security of each position, from its latest provider row. `None` where that
    /// row names none.
    origins: HashMap<Uuid, Option<Uuid>>,
    /// The provider cost bases of each costed security, oldest first: date, cost basis, currency.
    provider_costs: HashMap<Uuid, Vec<(NaiveDate, Decimal, String)>>,
    /// The splits of each costed security, in ex-date order.
    splits: HashMap<Uuid, Vec<SecuritySplit>>,
}

impl Lookups {
    async fn load(
        conn: &mut PgConnection,
        account_id: Uuid,
        costed: &[Uuid],
    ) -> sqlx::Result<Self> {
        let origin_rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT security_id, provider_security_id FROM holdings \
             WHERE account_id = $1 AND account_provider_id IS NOT NULL ORDER BY date, id",
        )
        .bind(account_id)
        .fetch_all(&mut *conn)
        .await?;
        // A later row overwrites an earlier one, as Sure's `to_h` of the ordered pairs does.
        let origins = origin_rows.into_iter().collect();

        let cost_rows: Vec<(Uuid, String, NaiveDate, Decimal)> = sqlx::query_as(
            "SELECT security_id, currency, date, cost_basis FROM holdings \
             WHERE account_id = $1 AND account_provider_id IS NOT NULL AND cost_basis IS NOT NULL \
               AND security_id = ANY($2) ORDER BY date, id",
        )
        .bind(account_id)
        .bind(costed)
        .fetch_all(&mut *conn)
        .await?;
        let mut provider_costs: HashMap<Uuid, Vec<(NaiveDate, Decimal, String)>> = HashMap::new();
        for (security_id, currency, date, cost_basis) in cost_rows {
            provider_costs
                .entry(security_id)
                .or_default()
                .push((date, cost_basis, currency));
        }

        let split_rows: Vec<SecuritySplit> = sqlx::query_as(
            "SELECT * FROM security_splits WHERE security_id = ANY($1) ORDER BY ex_date",
        )
        .bind(costed)
        .fetch_all(&mut *conn)
        .await?;
        let mut splits: HashMap<Uuid, Vec<SecuritySplit>> = HashMap::new();
        for split in split_rows {
            splits.entry(split.security_id).or_default().push(split);
        }

        Ok(Lookups {
            origins,
            provider_costs,
            splits,
        })
    }

    /// The splits of `security_id` that took effect after `from` and on or before `to`, as one
    /// factor. Sure's `cumulative_split_factor`.
    fn cumulative_split_factor(&self, security_id: Uuid, from: NaiveDate, to: NaiveDate) -> Ratio {
        if from >= to {
            return Ratio::ONE;
        }
        self.splits
            .get(&security_id)
            .into_iter()
            .flatten()
            .filter(|split| split.ex_date > from && split.ex_date <= to)
            .fold(Ratio::ONE, |factor, split| factor * ratio_of(split))
    }

    /// `split_adjusted_cost_basis`: a per-share cost restated for the shares held on `holding_date`.
    fn split_adjusted(
        &self,
        cost_basis: Decimal,
        security_id: Uuid,
        snap_date: NaiveDate,
        holding_date: NaiveDate,
    ) -> Decimal {
        let factor = self.cumulative_split_factor(security_id, snap_date, holding_date);
        if factor.is_one() {
            return cost_basis;
        }
        unscale(cost_basis, factor)
    }
}

/// One holding row to upsert: the calculated figures, and the cost basis columns when the row
/// writes them (`cost`: the basis and its source, either of which may be cleared).
struct HoldingUpsert {
    security_id: Uuid,
    date: NaiveDate,
    currency: String,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
    price_at_parity: bool,
    cost: Option<(Option<Decimal>, Option<String>)>,
    /// `(cost_basis_locked, cost_basis_carried)`, written with the cost columns by a lock-state row.
    lock: Option<(bool, bool)>,
}

/// An existing holding row, as the reconciler and the cost basis rules read it.
struct Existing {
    account_provider_id: Option<Uuid>,
    cost_basis: Option<Decimal>,
    cost_basis_source: Option<String>,
    cost_basis_locked: bool,
    cost_basis_carried: bool,
    cost_basis_locked_qty: Option<Decimal>,
    cost_basis_locked_unit_cost: Option<Decimal>,
    cost_basis_locked_at: Option<NaiveDateTime>,
}

/// A row the user locked, which later rows of the position can carry the figure of.
struct Anchor {
    date: NaiveDate,
    qty: Decimal,
    cost_basis: Option<Decimal>,
    locked_qty: Option<Decimal>,
    locked_unit_cost: Option<Decimal>,
    locked_at: Option<NaiveDateTime>,
    security_id: Uuid,
}

/// What the lock rules read besides the row being written: the user's locks by position, the
/// trades' dates and entry times by security, and the units this run calculated per row.
struct LockContext {
    /// The user's own locks, oldest first, by (security, currency). A lock carries only within
    /// its own currency.
    anchors: HashMap<(Uuid, String), Vec<Anchor>>,
    /// Each security's trade dates, sorted. A qty 0 trade moves no units, so it ends no carry.
    trade_dates: HashMap<Uuid, Vec<NaiveDate>>,
    /// Each security's (date, created_at) of its units-moving trades.
    trades_entered: HashMap<Uuid, Vec<(NaiveDate, NaiveDateTime)>>,
    /// The units this run calculated for each row.
    calculated_qty: HashMap<(Uuid, NaiveDate, String), Decimal>,
}

impl LockContext {
    async fn load(
        conn: &mut PgConnection,
        account_id: Uuid,
        holdings: &[HoldingData],
    ) -> sqlx::Result<Self> {
        type AnchorRow = (
            Uuid,
            String,
            NaiveDate,
            Decimal,
            Option<Decimal>,
            Option<Decimal>,
            Option<Decimal>,
            Option<NaiveDateTime>,
        );
        let rows: Vec<AnchorRow> = sqlx::query_as(
            "SELECT security_id, currency, date, qty, cost_basis, cost_basis_locked_qty, \
               cost_basis_locked_unit_cost, cost_basis_locked_at FROM holdings \
             WHERE account_id = $1 AND cost_basis_locked AND NOT cost_basis_carried \
               AND COALESCE(cost_basis_locked_unit_cost, cost_basis) IS NOT NULL \
             ORDER BY date",
        )
        .bind(account_id)
        .fetch_all(&mut *conn)
        .await?;
        let mut anchors: HashMap<(Uuid, String), Vec<Anchor>> = HashMap::new();
        for (
            security_id,
            currency,
            date,
            qty,
            cost_basis,
            locked_qty,
            locked_unit_cost,
            locked_at,
        ) in rows
        {
            anchors
                .entry((security_id, currency))
                .or_default()
                .push(Anchor {
                    date,
                    qty,
                    cost_basis,
                    locked_qty,
                    locked_unit_cost,
                    locked_at,
                    security_id,
                });
        }

        let trade_rows: Vec<(Uuid, NaiveDate, NaiveDateTime)> = sqlx::query_as(
            "SELECT t.security_id, e.date, e.created_at FROM entries e \
             JOIN trades t ON t.id = e.entryable_id \
             WHERE e.account_id = $1 AND e.entryable_type = 'Trade' AND t.qty <> 0 \
             ORDER BY e.date",
        )
        .bind(account_id)
        .fetch_all(&mut *conn)
        .await?;
        let mut trade_dates: HashMap<Uuid, Vec<NaiveDate>> = HashMap::new();
        let mut trades_entered: HashMap<Uuid, Vec<(NaiveDate, NaiveDateTime)>> = HashMap::new();
        for (security_id, date, created_at) in trade_rows {
            trade_dates.entry(security_id).or_default().push(date);
            trades_entered
                .entry(security_id)
                .or_default()
                .push((date, created_at));
        }

        let calculated_qty = holdings
            .iter()
            .map(|h| ((h.security_id, h.date, h.currency.clone()), h.qty))
            .collect();
        Ok(LockContext {
            anchors,
            trade_dates,
            trades_entered,
            calculated_qty,
        })
    }

    /// `entered_since_lock?`: whether a trade entered after the user set this lock is dated on or
    /// before its date. Equal quantities then hide that some held units are not the ones the
    /// figure was set for, so the calculators' figure is the row's.
    fn entered_since_lock(
        &self,
        security_id: Uuid,
        lock_date: NaiveDate,
        locked_at: Option<NaiveDateTime>,
    ) -> bool {
        let Some(locked_at) = locked_at else {
            return false;
        };
        self.trades_entered
            .get(&security_id)
            .into_iter()
            .flatten()
            .any(|(date, created_at)| *date <= lock_date && *created_at > locked_at)
    }

    /// `anchor_qty`: the units held on the lock's date as this run works them out, since a trade
    /// entered on or before that date changes them from the stored row.
    fn anchor_qty(&self, anchor: &Anchor, currency: &str) -> Decimal {
        self.calculated_qty
            .get(&(anchor.security_id, anchor.date, currency.to_owned()))
            .copied()
            .unwrap_or(anchor.qty)
    }

    /// `carried_manual_cost_basis`: the figure of the latest earlier row the user locked for this
    /// position, while the row holds the same units with no trade since.
    fn carried_manual_cost_basis(&self, holding: &HoldingData) -> Option<Decimal> {
        let anchors = self
            .anchors
            .get(&(holding.security_id, holding.currency.clone()))?;
        let anchor = anchors.iter().rev().find(|row| row.date < holding.date)?;
        let anchor_qty = self.anchor_qty(anchor, &holding.currency);
        if anchor_qty != holding.qty {
            return None;
        }
        // Units beyond those the figure was set for keep their own cost.
        if anchor.locked_qty.is_some_and(|locked| anchor_qty > locked) {
            return None;
        }
        if self.entered_since_lock(anchor.security_id, anchor.date, anchor.locked_at) {
            return None;
        }
        let dates = self.trade_dates.get(&holding.security_id);
        let next_trade = dates.and_then(|dates| dates.iter().find(|date| **date > anchor.date));
        if next_trade.is_some_and(|date| *date <= holding.date) {
            return None;
        }
        anchor.locked_unit_cost.or(anchor.cost_basis)
    }
}

impl Existing {
    fn view(&self) -> ExistingHolding {
        ExistingHolding {
            cost_basis: self.cost_basis,
            cost_basis_source: self.cost_basis_source.clone(),
            cost_basis_locked: self.cost_basis_locked,
        }
    }
}

/// Everything one materialization's writes need.
struct Persist<'a> {
    inputs: &'a CalcInputs,
    result: &'a CalculationResult,
    lookups: &'a Lookups,
    security_ids: Option<&'a [Uuid]>,
    today: NaiveDate,
    /// Whether opening lots are stored: only the reverse walk knows the units held before the
    /// trades, and holdings built from trades alone leave none.
    openings: bool,
}

impl Persist<'_> {
    /// `persist_holdings`: upserts the calculated rows, keeping what a locked, provider or
    /// calculated figure says about the cost basis.
    async fn persist_holdings(
        &self,
        conn: &mut PgConnection,
        holdings: &[HoldingData],
    ) -> sqlx::Result<()> {
        if holdings.is_empty() {
            return Ok(());
        }
        let account_id = self.inputs.account.id;
        let existing = load_existing_holdings(conn, account_id).await?;

        let locks = LockContext::load(conn, account_id, holdings).await?;
        let mut with_cost = Vec::new();
        let mut without_cost = Vec::new();
        let mut lock_state = Vec::new();
        for holding in holdings {
            let key = (holding.security_id, holding.date, holding.currency.clone());
            let existing = existing.get(&key);

            // Provider-sourced holdings are authoritative and are never overwritten by calculated ones.
            if existing.is_some_and(|row| row.account_provider_id.is_some()) {
                continue;
            }

            let reconciled = reconcile(
                existing.map(Existing::view).as_ref(),
                holding.cost_basis,
                "calculated",
            );

            let upsert = |cost| HoldingUpsert {
                security_id: holding.security_id,
                date: holding.date,
                currency: holding.currency.clone(),
                qty: holding.qty,
                price: holding.price,
                amount: holding.amount,
                price_at_parity: holding.price_at_parity,
                cost,
                lock: None,
            };
            let lock_row = |cost_basis: Option<Decimal>, source: Option<&str>, locked, carried| {
                HoldingUpsert {
                    cost: Some((cost_basis, source.map(str::to_owned))),
                    lock: Some((locked, carried)),
                    ..upsert(None)
                }
            };
            let calculated = || {
                if holding.cost_basis_unknown {
                    None
                } else {
                    holding.cost_basis
                }
            };

            if let Some(row) = existing.filter(|row| {
                row.cost_basis_locked
                    && !row.cost_basis_carried
                    && row.cost_basis_locked_unit_cost.is_some()
            }) {
                // A row the user locked shows their figure while it covers every unit held. Once
                // a trade entered later adds units, it shows the blend the calculators roll
                // forward, and stays locked to the user's figure.
                lock_state.push(lock_row(
                    locked_row_cost_basis(&locks, row, holding),
                    Some("manual"),
                    true,
                    false,
                ));
            } else if existing.is_some_and(|row| row.cost_basis_locked && !row.cost_basis_carried) {
                // A lock with no stated figure apart from cost_basis keeps every cost basis
                // field as it is.
                without_cost.push(upsert(None));
            } else if let Some(carried) = locks.carried_manual_cost_basis(holding) {
                // The user's figure still describes this row: nothing has traded since, so it is
                // the same units at the same cost. Marked carried, it is re-derived on every run.
                lock_state.push(lock_row(Some(carried), Some("manual"), true, true));
            } else if existing.is_some_and(|row| row.cost_basis_carried) {
                // A carry no longer holds (a trade landed since the user's figure), so the row is
                // the calculation's again.
                let calculated = calculated();
                lock_state.push(lock_row(
                    calculated,
                    calculated.map(|_| "calculated"),
                    false,
                    false,
                ));
            } else if holding.cost_basis_unknown && clearable_calculated_basis(existing) {
                // The position took in a transfer, so it has no cost basis this app can know. A
                // figure worked out earlier is cleared, so the read path answers "unknown" rather
                // than a stale number. A manual or provider figure is somebody's assertion and stays.
                with_cost.push(upsert(Some((None, None))));
            } else if reconciled.should_update && reconciled.cost_basis.is_some() {
                with_cost.push(upsert(Some((
                    reconciled.cost_basis,
                    reconciled.cost_basis_source,
                ))));
            } else {
                // No new calculated value: fall back to the most recent provider cost basis for the
                // security on or before the holding date. Calculated and manual values outrank a
                // provider carry-forward.
                let existing_source = existing.and_then(|row| row.cost_basis_source.as_deref());
                let preserve_existing = existing.is_some_and(|row| {
                    row.cost_basis.is_some()
                        && matches!(
                            row.cost_basis_source.as_deref(),
                            Some("calculated" | "manual")
                        )
                });

                if preserve_existing {
                    without_cost.push(upsert(None));
                } else {
                    let carried = self
                        .carry_forward_provider_cost_basis(&mut *conn, holding)
                        .await?;
                    let existing_basis = existing.and_then(|row| row.cost_basis);
                    match carried {
                        Some(carried)
                            if existing_basis != Some(carried)
                                || existing_source != Some("provider") =>
                        {
                            with_cost
                                .push(upsert(Some((Some(carried), Some("provider".to_string())))));
                        }
                        _ => without_cost.push(upsert(None)),
                    }
                }
            }
        }

        write_holding_upserts(conn, account_id, &with_cost).await?;
        write_holding_upserts(conn, account_id, &without_cost).await?;
        write_holding_upserts(conn, account_id, &lock_state).await
    }

    /// `persist_lots`: the account's lots from the lot books, and the clamp rows; a position no
    /// trade explains takes the provider's cost.
    async fn persist_lots(&self, conn: &mut PgConnection) -> sqlx::Result<()> {
        let account = &self.inputs.account;
        let mut rows = Vec::new();
        for (security_id, lots) in &self.result.lots_by_security {
            let explained = lots.iter().any(|lot| lot.source_id.is_some());
            for lot in stored_lots(lots) {
                let (unit_cost, currency) = if lot.source_id.is_some() || explained {
                    (lot.unit_cost, account.currency.clone())
                } else {
                    self.provider_unit_cost(*security_id)
                };
                rows.push(LotRow {
                    security_id: *security_id,
                    source_entry_id: lot.source_id,
                    origin_security_id: self.origin(*security_id, lot.source_id),
                    acquired_on: lot.acquired_on,
                    qty: lot.qty,
                    unit_cost,
                    currency,
                    clamped: false,
                });
            }
        }
        for &security_id in &self.result.clamped_security_ids {
            rows.push(LotRow {
                security_id,
                source_entry_id: None,
                origin_security_id: self.origin(security_id, None),
                acquired_on: None,
                qty: Decimal::ZERO,
                unit_cost: None,
                currency: account.currency.clone(),
                clamped: true,
            });
        }

        // Only the reverse walk knows the units held before the trades.
        holding_lots::store_lots(conn, account.id, &rows, self.security_ids, self.openings).await?;

        self.persist_lot_disposals(conn).await
    }

    /// `persist_lot_disposals`: recorded under fifo only, in the account's currency. A scoped run
    /// keeps to its own securities.
    async fn persist_lot_disposals(&self, conn: &mut PgConnection) -> sqlx::Result<()> {
        let account = &self.inputs.account;
        let rows: Vec<DisposalRow> = self
            .result
            .lot_disposals_by_security
            .iter()
            .filter(|(security_id, _)| {
                self.security_ids
                    .is_none_or(|ids| ids.contains(*security_id))
            })
            .flat_map(|(_, disposals)| disposals)
            .map(|disposal| DisposalRow {
                sale_entry_id: disposal.sale_id,
                lot_source_entry_id: disposal.lot_source_id,
                qty: disposal.qty,
                unit_cost: disposal.unit_cost,
                currency: account.currency.clone(),
            })
            .collect();

        holding_lots::store_disposals(conn, account.id, &rows, self.security_ids).await
    }

    /// `opening_origin`: the security an opening lot takes its origin from. Derived lots carry none.
    fn origin(&self, security_id: Uuid, source_entry_id: Option<Uuid>) -> Option<Uuid> {
        if source_entry_id.is_some() {
            return None;
        }
        self.lookups
            .origins
            .get(&security_id)
            .copied()
            .flatten()
            .or(Some(security_id))
    }

    /// `provider_unit_cost`: the latest provider cost of the security, restated for the shares
    /// held today, and the currency it is in.
    fn provider_unit_cost(&self, security_id: Uuid) -> (Option<Decimal>, String) {
        let latest = self
            .lookups
            .provider_costs
            .get(&security_id)
            .and_then(|costs| costs.last());
        let Some((date, cost_basis, currency)) = latest else {
            return (None, self.inputs.account.currency.clone());
        };
        let adjusted = self
            .lookups
            .split_adjusted(*cost_basis, security_id, *date, self.today);
        (Some(adjusted), currency.clone())
    }

    /// `carry_forward_provider_cost_basis`: the latest provider cost basis on or before the
    /// holding's date, split-adjusted and converted at the snapshot date's rate. `None` when there is
    /// none, or when no rate converts it.
    async fn carry_forward_provider_cost_basis(
        &self,
        conn: &mut PgConnection,
        holding: &HoldingData,
    ) -> sqlx::Result<Option<Decimal>> {
        let Some(snapshots) = self.lookups.provider_costs.get(&holding.security_id) else {
            return Ok(None);
        };
        let Some((snap_date, cost_basis, snap_currency)) = snapshots
            .iter()
            .take_while(|(snap_date, _, _)| *snap_date <= holding.date)
            .last()
        else {
            return Ok(None);
        };

        let cost_basis =
            self.lookups
                .split_adjusted(*cost_basis, holding.security_id, *snap_date, holding.date);
        if *snap_currency == holding.currency {
            return Ok(Some(cost_basis));
        }

        match Money::new(cost_basis, snap_currency)
            .exchange_to_in(conn, &holding.currency, *snap_date, None)
            .await
        {
            Ok(money) => Ok(Some(money.amount())),
            Err(ExchangeError::Conversion(_)) => Ok(None),
            Err(ExchangeError::Database(error)) => Err(error),
            Err(ExchangeError::UnknownCurrency(error)) => panic!("{error}"),
        }
    }
}

/// The holding rows the reconciler and the cost basis rules can read: a locked row, a row with a
/// cost basis or source, and a provider row. Sure's `load_existing_holdings_map`.
async fn load_existing_holdings(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> sqlx::Result<HashMap<(Uuid, NaiveDate, String), Existing>> {
    type ExistingRow = (
        Uuid,
        NaiveDate,
        String,
        Option<Uuid>,
        Option<Decimal>,
        Option<String>,
        bool,
        bool,
        Option<Decimal>,
        Option<Decimal>,
        Option<NaiveDateTime>,
    );
    let rows: Vec<ExistingRow> = sqlx::query_as(
        "SELECT security_id, date, currency, account_provider_id, cost_basis, \
           cost_basis_source, cost_basis_locked, cost_basis_carried, cost_basis_locked_qty, \
           cost_basis_locked_unit_cost, cost_basis_locked_at FROM holdings \
         WHERE account_id = $1 AND (cost_basis_locked OR cost_basis_carried \
           OR cost_basis_source IS NOT NULL \
           OR account_provider_id IS NOT NULL OR cost_basis IS NOT NULL)",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                security_id,
                date,
                currency,
                account_provider_id,
                cost_basis,
                source,
                locked,
                carried,
                locked_qty,
                locked_unit_cost,
                locked_at,
            )| {
                (
                    (security_id, date, currency),
                    Existing {
                        account_provider_id,
                        cost_basis,
                        cost_basis_source: source,
                        cost_basis_locked: locked,
                        cost_basis_carried: carried,
                        cost_basis_locked_qty: locked_qty,
                        cost_basis_locked_unit_cost: locked_unit_cost,
                        cost_basis_locked_at: locked_at,
                    },
                )
            },
        )
        .collect())
}

/// `stored_lots`: one stored lot per acquisition (and one opening lot per position). A user's
/// figure can split an acquisition into the units it covers and the units it does not, each at its
/// own cost; they are stored together at their quantity-weighted cost, unknown if either piece's is.
fn stored_lots(lots: &[Lot]) -> Vec<Lot> {
    let mut order: Vec<Option<Uuid>> = Vec::new();
    let mut groups: HashMap<Option<Uuid>, Vec<&Lot>> = HashMap::new();
    for lot in lots {
        groups
            .entry(lot.source_id)
            .or_insert_with(|| {
                order.push(lot.source_id);
                Vec::new()
            })
            .push(lot);
    }
    order
        .into_iter()
        .map(|source_id| {
            let pieces = &groups[&source_id];
            let held: Vec<&Lot> = pieces
                .iter()
                .copied()
                .filter(|piece| piece.qty > Decimal::ZERO)
                .collect();
            if held.len() <= 1 {
                return *held.first().copied().unwrap_or(pieces[0]);
            }
            let qty: Decimal = held.iter().map(|piece| piece.qty).sum();
            let unit_cost = held
                .iter()
                .map(|piece| piece.unit_cost.map(|cost| piece.qty * cost))
                .sum::<Option<Decimal>>()
                .map(|total| total / qty);
            Lot {
                qty,
                unit_cost,
                ..*held[0]
            }
        })
        .collect()
}

/// `locked_row_cost_basis`: the user's figure while it covers every unit held and no trade
/// entered since adds units; otherwise the blend the calculators rolled forward.
fn locked_row_cost_basis(
    locks: &LockContext,
    existing: &Existing,
    holding: &HoldingData,
) -> Option<Decimal> {
    let covered = existing
        .cost_basis_locked_qty
        .is_none_or(|locked| holding.qty <= locked);
    if covered
        && !locks.entered_since_lock(
            holding.security_id,
            holding.date,
            existing.cost_basis_locked_at,
        )
    {
        return existing.cost_basis_locked_unit_cost;
    }
    if holding.cost_basis_unknown {
        None
    } else {
        holding.cost_basis
    }
}

/// `clearable_calculated_basis?`: clearable unless there is nothing to clear or somebody still
/// asserts the figure: a provider's, or a manual one the user keeps locked. A manual figure on a
/// row the user has unlocked is clearable.
fn clearable_calculated_basis(existing: Option<&Existing>) -> bool {
    let Some(row) = existing else {
        return false;
    };
    if row.cost_basis.is_none() {
        return false;
    }
    match row.cost_basis_source.as_deref() {
        None | Some("calculated") => true,
        Some("manual") => !row.cost_basis_locked,
        _ => false,
    }
}

/// Upserts holding rows in batches, on the (account, security, date, currency) key. A row without
/// cost columns leaves its stored cost basis as it is.
async fn write_holding_upserts(
    conn: &mut PgConnection,
    account_id: Uuid,
    rows: &[HoldingUpsert],
) -> sqlx::Result<()> {
    for batch in rows.chunks(PERSIST_BATCH_SIZE) {
        let with_cost = batch.first().is_some_and(|row| row.cost.is_some());
        let with_lock = batch.first().is_some_and(|row| row.lock.is_some());
        let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(if with_lock {
            "INSERT INTO holdings (account_id, security_id, date, currency, qty, price, amount, \
               price_at_parity, cost_basis, cost_basis_source, cost_basis_locked, \
               cost_basis_carried, created_at, updated_at) "
        } else if with_cost {
            "INSERT INTO holdings (account_id, security_id, date, currency, qty, price, amount, \
               price_at_parity, cost_basis, cost_basis_source, created_at, updated_at) "
        } else {
            "INSERT INTO holdings (account_id, security_id, date, currency, qty, price, amount, \
               price_at_parity, created_at, updated_at) "
        });
        builder.push_values(batch.iter(), |mut b, row| {
            b.push_bind(account_id)
                .push_bind(row.security_id)
                .push_bind(row.date)
                .push_bind(row.currency.clone())
                .push_bind(row.qty)
                .push_bind(row.price)
                .push_bind(row.amount)
                .push_bind(row.price_at_parity);
            if let Some((cost_basis, source)) = &row.cost {
                b.push_bind(*cost_basis).push_bind(source.clone());
            }
            if let Some((locked, carried)) = row.lock {
                b.push_bind(locked).push_bind(carried);
            }
            b.push("now()").push("now()");
        });
        builder.push(
            " ON CONFLICT (account_id, security_id, date, currency) DO UPDATE SET \
               qty = EXCLUDED.qty, price = EXCLUDED.price, amount = EXCLUDED.amount, \
               price_at_parity = EXCLUDED.price_at_parity, ",
        );
        if with_cost {
            builder.push(
                "cost_basis = EXCLUDED.cost_basis, cost_basis_source = EXCLUDED.cost_basis_source, ",
            );
        }
        if with_lock {
            builder.push(
                "cost_basis_locked = EXCLUDED.cost_basis_locked, \
                 cost_basis_carried = EXCLUDED.cost_basis_carried, ",
            );
        }
        builder.push("updated_at = now()");
        builder.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// `purge_stale_holdings`: drops the calculated rows of securities no trade touches, and of dates
/// before the account starts. Provider rows are never purged.
async fn purge_stale_holdings(conn: &mut PgConnection, inputs: &CalcInputs) -> sqlx::Result<()> {
    let account_id = inputs.account.id;
    let portfolio_security_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT t.security_id FROM trades t \
         JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' \
         WHERE e.account_id = $1",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;

    // Without any securities from trades only the calculated rows go; otherwise a calculated row
    // stays while it is on or after the start date and for a security a trade touches.
    if portfolio_security_ids.is_empty() {
        sqlx::query("DELETE FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL")
            .bind(account_id)
            .execute(&mut *conn)
            .await?;
    } else {
        sqlx::query(
            "DELETE FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL \
               AND (date < $2 OR security_id <> ALL($3))",
        )
        .bind(account_id)
        .bind(inputs.account.start_date)
        .bind(&portfolio_security_ids)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Removes calculated rows that a provider snapshot shadows: the same security on the same date,
/// in any currency. Deleted one security at a time, as Sure does, because one correlated delete over
/// the account plans badly on a first sync.
async fn cleanup_shadowed_calculated_holdings(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> sqlx::Result<()> {
    let provider_dates: Vec<(Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT DISTINCT security_id, date FROM holdings \
         WHERE account_id = $1 AND account_provider_id IS NOT NULL",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut dates_by_security: HashMap<Uuid, Vec<NaiveDate>> = HashMap::new();
    for (security_id, date) in provider_dates {
        dates_by_security.entry(security_id).or_default().push(date);
    }
    for (security_id, dates) in dates_by_security {
        sqlx::query(
            "DELETE FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL \
               AND security_id = $2 AND date = ANY($3)",
        )
        .bind(account_id)
        .bind(security_id)
        .bind(dates)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Removes non-provider rows on the latest provider snapshot's date, for the securities that
/// snapshot holds. The snapshot is authoritative there, in whatever currency it reports.
async fn cleanup_stale_calculated_rows_on_latest_provider_snapshot(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> sqlx::Result<()> {
    let latest: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT MAX(date) FROM holdings WHERE account_id = $1 AND account_provider_id IS NOT NULL",
    )
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;
    let Some(snapshot_date) = latest else {
        return Ok(());
    };

    let provider_security_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT security_id FROM holdings \
         WHERE account_id = $1 AND account_provider_id IS NOT NULL AND date = $2",
    )
    .bind(account_id)
    .bind(snapshot_date)
    .fetch_all(&mut *conn)
    .await?;
    if provider_security_ids.is_empty() {
        return Ok(());
    }

    sqlx::query(
        "DELETE FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL \
           AND date = $2 AND security_id = ANY($3)",
    )
    .bind(account_id)
    .bind(snapshot_date)
    .bind(&provider_security_ids)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
