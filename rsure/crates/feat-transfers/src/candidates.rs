//! Sure's `Family::AutoTransferMatchable` candidate query, `Transaction::Transferable` (the manual
//! dialog's list, `likeliest_first`) and the "Transfer?" hint helpers.
//!
//! The SQL is Sure's, clause for clause, with bind parameters numbered and the single-user
//! simplifications: `require_common_writer` and the provider exclusion are dropped (no account is
//! writable by someone else, and no provider adapter is registered), so their clauses are gone.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, Utc};
use kernel::models::{RejectedTransfer, TransactionKind};
use rust_decimal::Decimal;
use sqlx::{Acquire, PgConnection, Postgres, Transaction as SqlxTransaction};
use uuid::Uuid;

/// `Family::AutoTransferMatchable::DEFAULT_EXCHANGE_RATE_TOLERANCE`.
pub const DEFAULT_EXCHANGE_RATE_TOLERANCE: f64 = 0.1;
/// `MAX_EXCHANGE_RATE_TOLERANCE`: beyond it the band stops meaning anything.
pub const MAX_EXCHANGE_RATE_TOLERANCE: f64 = 0.5;
/// `MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE`: the manual dialog is never narrower than this.
pub const MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE: f64 = 0.1;
/// `TRANSFER_HINT_DATE_WINDOW`, the unprompted "Transfer?" hint's window in days.
pub const TRANSFER_HINT_DATE_WINDOW: i32 = 2;
/// `TRANSFER_HINT_EXCHANGE_RATE_TOLERANCE`.
pub const TRANSFER_HINT_EXCHANGE_RATE_TOLERANCE: f64 = 0.03;
/// The default `date_window:` of `transfer_match_candidates`.
pub const DEFAULT_DATE_WINDOW: i32 = 4;

/// Sure's `Family::AutoTransferMatchable.exchange_rate_tolerance` from the value of
/// `TRANSFER_MATCH_EXCHANGE_RATE_TOLERANCE`. Unset, unparsable, non-finite or negative values fall
/// back to the default; larger ones are capped.
pub fn parse_exchange_rate_tolerance(value: Option<&str>) -> f64 {
    match value.and_then(|text| text.trim().parse::<f64>().ok()) {
        Some(tolerance) if tolerance.is_finite() && tolerance >= 0.0 => {
            tolerance.min(MAX_EXCHANGE_RATE_TOLERANCE)
        }
        _ => DEFAULT_EXCHANGE_RATE_TOLERANCE,
    }
}

/// The automatic path's tolerance, read from `TRANSFER_MATCH_EXCHANGE_RATE_TOLERANCE` at call time.
pub fn exchange_rate_tolerance() -> f64 {
    parse_exchange_rate_tolerance(
        std::env::var("TRANSFER_MATCH_EXCHANGE_RATE_TOLERANCE")
            .ok()
            .as_deref(),
    )
}

/// `manual_match_exchange_rate_tolerance`: the larger of the manual floor and the automatic one.
pub fn manual_match_exchange_rate_tolerance() -> f64 {
    MANUAL_MATCH_EXCHANGE_RATE_TOLERANCE.max(exchange_rate_tolerance())
}

#[derive(Debug, thiserror::Error)]
pub enum CandidateError {
    /// Sure's `ArgumentError` "exchange_rate_tolerance must be numeric" (also for non-finite values).
    #[error("exchange_rate_tolerance must be numeric")]
    NotNumeric,
    /// Sure's `ArgumentError` "exchange_rate_tolerance must be non-negative".
    #[error("exchange_rate_tolerance must be non-negative")]
    Negative,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// The arguments of `transfer_match_candidates`, with Sure's keyword defaults. Build it with
/// struct update syntax: `CandidateOptions { account_id: Some(id), ..Default::default() }`.
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateOptions {
    pub date_window: i32,
    pub exchange_rate_tolerance: f64,
    pub inflow_transaction_id: Option<Uuid>,
    pub outflow_transaction_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    /// Only pairs with a leg in this list. `None` means no filter; an empty list matches nothing.
    pub transaction_ids: Option<Vec<Uuid>>,
    pub include_rejected: bool,
    pub restrict_cross_currency_to_linked_accounts: bool,
    /// Accepted for signature parity with Sure. Single-user: every writer is the family's own, so
    /// the clause that checks it is not generated.
    pub require_common_writer: bool,
    /// Accepted for signature parity with Sure. No provider adapter is registered, so the
    /// exclusion condition is `TRUE` and the flag has no effect.
    pub exclude_same_connection_pairs: bool,
    pub require_compatible_categories: bool,
    pub displace_pending_cross_currency: bool,
    /// Only pairs with a leg on or after this date: for a sync that changed nothing earlier. The
    /// pair's other leg is at most `date_window` days before it.
    pub on_or_after: Option<NaiveDate>,
}

impl Default for CandidateOptions {
    fn default() -> Self {
        Self {
            date_window: DEFAULT_DATE_WINDOW,
            exchange_rate_tolerance: exchange_rate_tolerance(),
            inflow_transaction_id: None,
            outflow_transaction_id: None,
            account_id: None,
            transaction_ids: None,
            include_rejected: true,
            restrict_cross_currency_to_linked_accounts: false,
            require_common_writer: false,
            exclude_same_connection_pairs: false,
            require_compatible_categories: false,
            displace_pending_cross_currency: false,
            on_or_after: None,
        }
    }
}

/// One row of `transfer_match_candidates`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Candidate {
    pub inflow_transaction_id: Uuid,
    pub outflow_transaction_id: Uuid,
    pub date_diff: i32,
    /// 0 for an exact same-currency match, 1 for a cross-currency FX-tolerance guess.
    pub match_rank: i32,
    pub rejected_transfer_id: Option<Uuid>,
}

fn validate_tolerance(tolerance: f64) -> Result<(), CandidateError> {
    if !tolerance.is_finite() {
        return Err(CandidateError::NotNumeric);
    }
    if tolerance < 0.0 {
        return Err(CandidateError::Negative);
    }
    Ok(())
}

/// `Family#primary_currency_code`: the family's currency, or USD when it is blank.
async fn family_currency(conn: &mut PgConnection, family_id: Uuid) -> Result<String, sqlx::Error> {
    let currency: Option<String> =
        sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();
    Ok(currency
        .map(|code| code.trim().to_uppercase())
        .filter(|code| !code.is_empty())
        .unwrap_or_else(|| "USD".to_string()))
}

/// `transfer_match_window`: both legs of any pair touching `transaction_ids` lie within
/// `date_window` days of the ids' date span. `None` when none of the ids has an entry.
async fn transfer_match_window(
    conn: &mut PgConnection,
    transaction_ids: &[Uuid],
    date_window: i32,
) -> Result<Option<(NaiveDate, NaiveDate)>, sqlx::Error> {
    let (first, last): (Option<NaiveDate>, Option<NaiveDate>) = sqlx::query_as(
        "SELECT MIN(date), MAX(date) FROM entries \
         WHERE entryable_type = 'Transaction' AND entryable_id = ANY($1)",
    )
    .bind(transaction_ids)
    .fetch_one(&mut *conn)
    .await?;
    let window = chrono::Duration::days(i64::from(date_window));
    Ok(match (first, last) {
        (Some(first), Some(last)) => Some((first - window, last + window)),
        _ => None,
    })
}

/// Sure's `Family#transfer_match_candidates`, ordered by `match_rank` then `date_diff`.
pub async fn transfer_match_candidates(
    conn: &mut PgConnection,
    family_id: Uuid,
    options: &CandidateOptions,
) -> Result<Vec<Candidate>, CandidateError> {
    validate_tolerance(options.exchange_rate_tolerance)?;
    let family_currency = family_currency(&mut *conn, family_id).await?;

    let transaction_ids = options.transaction_ids.clone().unwrap_or_default();
    let window = if transaction_ids.is_empty() {
        None
    } else {
        transfer_match_window(&mut *conn, &transaction_ids, options.date_window).await?
    };
    let (mut window_start, window_end) =
        window.map_or((None, None), |(start, end)| (Some(start), Some(end)));
    if let Some(on_or_after) = options.on_or_after {
        // A pair with a leg on or after the date has its other leg at most `date_window` days
        // earlier, so both legs start there at the latest.
        let earliest = on_or_after - chrono::Duration::days(i64::from(options.date_window));
        window_start = Some(window_start.map_or(earliest, |start| start.max(earliest)));
    }

    let lower = 1.0 - options.exchange_rate_tolerance;
    let upper = 1.0 + options.exchange_rate_tolerance;

    let rows = sqlx::query_as::<_, Candidate>(sqlx::AssertSqlSafe(candidates_sql()))
        .bind(options.date_window)
        .bind(family_id)
        .bind(family_currency)
        .bind(options.inflow_transaction_id)
        .bind(options.outflow_transaction_id)
        .bind(options.account_id)
        .bind(options.transaction_ids.is_some())
        .bind(transaction_ids)
        .bind(window_start)
        .bind(window_end)
        .bind(options.include_rejected)
        .bind(options.restrict_cross_currency_to_linked_accounts)
        .bind(options.require_compatible_categories)
        .bind(options.displace_pending_cross_currency)
        .bind(lower)
        .bind(upper)
        .bind(options.on_or_after)
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows)
}

/// `displaceable_transfer_sql`: a pending cross-currency auto-match guess that the user has not
/// judged (no notes, no fee, both legs still standard). `alias` names the transfers row.
pub(crate) fn displaceable_transfer_sql(alias: &str) -> String {
    format!(
        "({alias}.status = 'pending' AND \
          EXISTS ( \
            SELECT 1 \
            FROM transactions displaced_inflows \
            JOIN entries displaced_inflow_entries ON ( \
              displaced_inflow_entries.entryable_type = 'Transaction' AND \
              displaced_inflow_entries.entryable_id = displaced_inflows.id \
            ) \
            JOIN transactions displaced_outflows ON displaced_outflows.id = {alias}.outflow_transaction_id \
            JOIN entries displaced_outflow_entries ON ( \
              displaced_outflow_entries.entryable_type = 'Transaction' AND \
              displaced_outflow_entries.entryable_id = displaced_outflows.id \
            ) \
            WHERE \
              displaced_inflows.id = {alias}.inflow_transaction_id AND \
              displaced_inflows.kind = 'standard' AND \
              displaced_outflows.kind = 'standard' AND \
              displaced_inflow_entries.currency <> displaced_outflow_entries.currency \
          ) AND \
          NOT EXISTS ( \
            SELECT 1 FROM transactions displaced_fees \
            WHERE displaced_fees.transfer_id = {alias}.id \
          ) AND \
          ({alias}.notes IS NULL OR btrim({alias}.notes) = ''))"
    )
}

/// `linked_account_sql`: an account with a live provider connection.
fn linked_account_sql(alias: &str) -> String {
    format!(
        "({alias}.plaid_account_id IS NOT NULL OR \
          {alias}.simplefin_account_id IS NOT NULL OR \
          EXISTS (SELECT 1 FROM account_providers WHERE account_providers.account_id = {alias}.id))"
    )
}

/// `transfer_match_candidates_sql`. Bind parameters: $1 date_window, $2 family_id, $3 family
/// currency, $4 inflow_transaction_id, $5 outflow_transaction_id, $6 account_id, $7 filter by
/// transaction ids, $8 transaction ids, $9/$10 window start/end, $11 include_rejected,
/// $12 restrict cross-currency to linked accounts, $13 require_compatible_categories,
/// $14 displace_pending_cross_currency, $15/$16 tolerance bounds, $17 on_or_after.
fn candidates_sql() -> String {
    let displaceable_existing = displaceable_transfer_sql("existing_transfers");
    let linked_inflow = linked_account_sql("inflow_accounts");
    let linked_outflow = linked_account_sql("outflow_accounts");
    format!(
        r#"
SELECT transfer_match_candidates.*
FROM (
  SELECT
    inflow_candidates.entryable_id AS inflow_transaction_id,
    outflow_candidates.entryable_id AS outflow_transaction_id,
    ABS(inflow_candidates.date - outflow_candidates.date) AS date_diff,
    0 AS match_rank,
    rejected_transfers.id AS rejected_transfer_id
  FROM entries inflow_candidates
  JOIN accounts inflow_accounts ON inflow_accounts.id = inflow_candidates.account_id
  JOIN entries outflow_candidates ON (
    outflow_candidates.entryable_type = 'Transaction' AND
    outflow_candidates.excluded = FALSE AND
    outflow_candidates.amount > 0 AND
    outflow_candidates.account_id <> inflow_candidates.account_id AND
    outflow_candidates.date BETWEEN inflow_candidates.date - $1 AND inflow_candidates.date + $1 AND
    outflow_candidates.currency = inflow_candidates.currency AND
    outflow_candidates.amount = -inflow_candidates.amount
  )
  JOIN accounts outflow_accounts ON outflow_accounts.id = outflow_candidates.account_id
  JOIN transactions exact_inflow_txns ON exact_inflow_txns.id = inflow_candidates.entryable_id
  JOIN transactions exact_outflow_txns ON exact_outflow_txns.id = outflow_candidates.entryable_id
  LEFT JOIN transfers existing_transfers ON (
    (
      existing_transfers.inflow_transaction_id = inflow_candidates.entryable_id OR
      existing_transfers.outflow_transaction_id = outflow_candidates.entryable_id
    ) AND
    NOT (
      $14 = TRUE AND
      {displaceable_existing} AND
      (
        exact_inflow_txns.category_id IS NULL OR
        exact_outflow_txns.category_id IS NULL OR
        exact_inflow_txns.category_id = exact_outflow_txns.category_id
      )
    )
  )
  LEFT JOIN rejected_transfers ON (
    rejected_transfers.inflow_transaction_id = inflow_candidates.entryable_id AND
    rejected_transfers.outflow_transaction_id = outflow_candidates.entryable_id
  )
  WHERE
    inflow_candidates.entryable_type = 'Transaction' AND
    inflow_candidates.excluded = FALSE AND
    inflow_candidates.amount < 0 AND
    inflow_accounts.family_id = $2 AND
    outflow_accounts.family_id = $2 AND
    inflow_accounts.status IN ('draft', 'active') AND
    outflow_accounts.status IN ('draft', 'active') AND
    existing_transfers.id IS NULL AND
    ($6::uuid IS NULL OR inflow_candidates.account_id = $6 OR outflow_candidates.account_id = $6) AND
    ($4::uuid IS NULL OR inflow_candidates.entryable_id = $4) AND
    ($5::uuid IS NULL OR outflow_candidates.entryable_id = $5) AND
    ($7 = FALSE OR inflow_candidates.entryable_id = ANY($8) OR outflow_candidates.entryable_id = ANY($8)) AND
    ($9::date IS NULL OR (inflow_candidates.date >= $9 AND outflow_candidates.date >= $9)) AND
    ($10::date IS NULL OR (inflow_candidates.date <= $10 AND outflow_candidates.date <= $10)) AND
    ($17::date IS NULL OR inflow_candidates.date >= $17 OR outflow_candidates.date >= $17) AND
    ($11 = TRUE OR rejected_transfers.id IS NULL)
  UNION ALL
  SELECT
    inflow_candidates.entryable_id AS inflow_transaction_id,
    outflow_candidates.entryable_id AS outflow_transaction_id,
    ABS(inflow_candidates.date - outflow_candidates.date) AS date_diff,
    1 AS match_rank,
    rejected_transfers.id AS rejected_transfer_id
  FROM entries inflow_candidates
  JOIN accounts inflow_accounts ON inflow_accounts.id = inflow_candidates.account_id
  JOIN entries outflow_candidates ON (
    outflow_candidates.entryable_type = 'Transaction' AND
    outflow_candidates.excluded = FALSE AND
    outflow_candidates.amount > 0 AND
    outflow_candidates.account_id <> inflow_candidates.account_id AND
    outflow_candidates.date BETWEEN inflow_candidates.date - $1 AND inflow_candidates.date + $1 AND
    outflow_candidates.currency <> inflow_candidates.currency
  )
  JOIN accounts outflow_accounts ON outflow_accounts.id = outflow_candidates.account_id
  JOIN transactions inflow_txns ON inflow_txns.id = inflow_candidates.entryable_id
  JOIN transactions outflow_txns ON outflow_txns.id = outflow_candidates.entryable_id
  LEFT JOIN exchange_rates direct_rates ON (
    direct_rates.date = outflow_candidates.date AND
    direct_rates.from_currency = outflow_candidates.currency AND
    direct_rates.to_currency = inflow_candidates.currency
  )
  LEFT JOIN exchange_rates outflow_family_rates ON (
    outflow_family_rates.date = outflow_candidates.date AND
    outflow_family_rates.from_currency = outflow_candidates.currency AND
    outflow_family_rates.to_currency = $3
  )
  LEFT JOIN exchange_rates inflow_family_rates ON (
    inflow_family_rates.date = outflow_candidates.date AND
    inflow_family_rates.from_currency = inflow_candidates.currency AND
    inflow_family_rates.to_currency = $3
  )
  LEFT JOIN (
    SELECT DISTINCT
      route_outflows.account_id AS outflow_account_id,
      route_inflows.account_id AS inflow_account_id
    FROM transfers confirmed_transfers
    JOIN entries route_outflows ON (
      route_outflows.entryable_type = 'Transaction' AND
      route_outflows.entryable_id = confirmed_transfers.outflow_transaction_id
    )
    JOIN entries route_inflows ON (
      route_inflows.entryable_type = 'Transaction' AND
      route_inflows.entryable_id = confirmed_transfers.inflow_transaction_id
    )
    JOIN accounts route_accounts ON route_accounts.id = route_outflows.account_id
    WHERE
      $12 = TRUE AND
      confirmed_transfers.status = 'confirmed' AND
      route_accounts.family_id = $2
  ) confirmed_routes ON (
    confirmed_routes.outflow_account_id = outflow_candidates.account_id AND
    confirmed_routes.inflow_account_id = inflow_candidates.account_id
  )
  LEFT JOIN transfers existing_transfers ON (
    existing_transfers.inflow_transaction_id = inflow_candidates.entryable_id OR
    existing_transfers.outflow_transaction_id = outflow_candidates.entryable_id
  )
  LEFT JOIN rejected_transfers ON (
    rejected_transfers.inflow_transaction_id = inflow_candidates.entryable_id AND
    rejected_transfers.outflow_transaction_id = outflow_candidates.entryable_id
  )
  WHERE
    inflow_candidates.entryable_type = 'Transaction' AND
    inflow_candidates.excluded = FALSE AND
    inflow_candidates.amount < 0 AND
    inflow_accounts.family_id = $2 AND
    outflow_accounts.family_id = $2 AND
    inflow_accounts.status IN ('draft', 'active') AND
    outflow_accounts.status IN ('draft', 'active') AND
    existing_transfers.id IS NULL AND
    ($6::uuid IS NULL OR inflow_candidates.account_id = $6 OR outflow_candidates.account_id = $6) AND
    ABS(inflow_candidates.amount / NULLIF(outflow_candidates.amount * COALESCE(
      NULLIF(direct_rates.rate, 0),
      (CASE WHEN outflow_candidates.currency = $3 THEN 1 ELSE outflow_family_rates.rate END) /
        NULLIF(CASE WHEN inflow_candidates.currency = $3 THEN 1 ELSE inflow_family_rates.rate END, 0)
    ), 0))::float8 BETWEEN $15 AND $16 AND
    ($4::uuid IS NULL OR inflow_candidates.entryable_id = $4) AND
    ($5::uuid IS NULL OR outflow_candidates.entryable_id = $5) AND
    ($7 = FALSE OR inflow_candidates.entryable_id = ANY($8) OR outflow_candidates.entryable_id = ANY($8)) AND
    ($9::date IS NULL OR (inflow_candidates.date >= $9 AND outflow_candidates.date >= $9)) AND
    ($10::date IS NULL OR (inflow_candidates.date <= $10 AND outflow_candidates.date <= $10)) AND
    ($17::date IS NULL OR inflow_candidates.date >= $17 OR outflow_candidates.date >= $17) AND
    ($11 = TRUE OR rejected_transfers.id IS NULL) AND
    (
      $12 = FALSE OR
      ({linked_inflow} AND {linked_outflow}) OR
      confirmed_routes.outflow_account_id IS NOT NULL
    ) AND
    (
      $13 = FALSE OR
      inflow_txns.category_id IS NULL OR
      outflow_txns.category_id IS NULL OR
      inflow_txns.category_id = outflow_txns.category_id
    )
) transfer_match_candidates
ORDER BY
  transfer_match_candidates.match_rank ASC,
  transfer_match_candidates.date_diff ASC,
  transfer_match_candidates.inflow_transaction_id ASC,
  transfer_match_candidates.outflow_transaction_id ASC
"#
    )
}

/// `Transaction#transfer_match_candidates`: the manual dialog's pairs for one transaction, in
/// `likeliest_first` order. The family is the transaction's account's family.
pub async fn transaction_transfer_match_candidates(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    date_window: i32,
    exchange_rate_tolerance: f64,
) -> Result<Vec<Candidate>, CandidateError> {
    let Some((amount, family_id)) =
        transaction_entry_and_family(&mut *conn, transaction_id).await?
    else {
        return Ok(Vec::new());
    };
    let (inflow, outflow) = if amount < Decimal::ZERO {
        (Some(transaction_id), None)
    } else {
        (None, Some(transaction_id))
    };
    let options = CandidateOptions {
        date_window,
        exchange_rate_tolerance,
        inflow_transaction_id: inflow,
        outflow_transaction_id: outflow,
        ..Default::default()
    };
    let candidates = transfer_match_candidates(&mut *conn, family_id, &options).await?;
    Ok(likeliest_first(&mut *conn, transaction_id, candidates).await?)
}

async fn transaction_entry_and_family(
    conn: &mut PgConnection,
    transaction_id: Uuid,
) -> Result<Option<(Decimal, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT entries.amount, accounts.family_id FROM entries \
         JOIN accounts ON accounts.id = entries.account_id \
         WHERE entries.entryable_type = 'Transaction' AND entries.entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_optional(conn)
    .await
}

/// `likeliest_first`: a pair the user already rejected goes last, and a counterpart in this
/// transaction's category goes first; otherwise the query order (exact amounts, then nearest date)
/// stays.
async fn likeliest_first(
    conn: &mut PgConnection,
    transaction_id: Uuid,
    candidates: Vec<Candidate>,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let counterpart = |candidate: &Candidate| {
        if candidate.inflow_transaction_id == transaction_id {
            candidate.outflow_transaction_id
        } else {
            candidate.inflow_transaction_id
        }
    };
    let counterpart_ids: Vec<Uuid> = candidates.iter().map(counterpart).collect();

    let category_ids: HashMap<Uuid, Option<Uuid>> = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
        "SELECT id, category_id FROM transactions WHERE id = ANY($1)",
    )
    .bind(&counterpart_ids)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let own_category: Option<Uuid> =
        sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
            .bind(transaction_id)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();

    let rejected: HashSet<Uuid> = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT inflow_transaction_id, outflow_transaction_id FROM rejected_transfers \
         WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|(inflow, outflow)| {
        if inflow == transaction_id {
            outflow
        } else {
            inflow
        }
    })
    .collect();

    let mut ranked: Vec<(usize, Candidate)> = candidates.into_iter().enumerate().collect();
    ranked.sort_by_key(|(index, candidate)| {
        let other = counterpart(candidate);
        let same_category = category_ids.get(&other).copied().flatten() == own_category;
        (
            usize::from(rejected.contains(&other)),
            usize::from(!same_category),
            *index,
        )
    });
    Ok(ranked.into_iter().map(|(_, candidate)| candidate).collect())
}

/// `Family#transaction_ids_with_transfer_candidates`: which of `transaction_ids` have a "Transfer?"
/// hint counterpart. Returns the ids among `transaction_ids` that appear in a hinted pair.
pub async fn transaction_ids_with_transfer_candidates(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_ids: &[Uuid],
) -> Result<HashSet<Uuid>, CandidateError> {
    let page: HashSet<Uuid> = transaction_ids.iter().copied().collect();
    let pairs = transfer_hint_candidates(&mut *conn, family_id, transaction_ids).await?;
    Ok(pairs
        .into_iter()
        .flat_map(|candidate| {
            [
                candidate.inflow_transaction_id,
                candidate.outflow_transaction_id,
            ]
        })
        .filter(|id| page.contains(id))
        .collect())
}

/// `Family#transfer_hint_pair_ids`: both sides of every hinted pair for `transaction_ids`, including
/// legs outside them.
pub async fn transfer_hint_pair_ids(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_ids: &[Uuid],
) -> Result<HashSet<Uuid>, CandidateError> {
    Ok(transfer_hint_candidates(conn, family_id, transaction_ids)
        .await?
        .into_iter()
        .flat_map(|candidate| {
            [
                candidate.inflow_transaction_id,
                candidate.outflow_transaction_id,
            ]
        })
        .collect())
}

/// `Family#dismiss_transfer_hint!`: "Not a transfer" on a hint rejects every pair the hint offered
/// for `transaction_id`, so neither the hint nor the automatic matcher suggests them again.
pub async fn dismiss_transfer_hint(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_id: Uuid,
) -> Result<(), CandidateError> {
    let mut tx: SqlxTransaction<'_, Postgres> = (&mut *conn).begin().await?;
    let pairs = transfer_hint_candidates(&mut tx, family_id, &[transaction_id]).await?;
    for candidate in pairs {
        find_or_create_rejection(
            &mut tx,
            candidate.inflow_transaction_id,
            candidate.outflow_transaction_id,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn find_or_create_rejection(
    conn: &mut PgConnection,
    inflow: Uuid,
    outflow: Uuid,
) -> Result<RejectedTransfer, sqlx::Error> {
    if let Some(existing) = sqlx::query_as::<_, RejectedTransfer>(
        "SELECT * FROM rejected_transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(existing);
    }
    let now = Utc::now().naive_utc();
    sqlx::query_as(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $3) RETURNING *",
    )
    .bind(inflow)
    .bind(outflow)
    .bind(now)
    .fetch_one(conn)
    .await
}

/// `transfer_hint_candidates`: the hint's pairs for `transaction_ids` (narrow window and tolerance,
/// no rejected pairs, both legs in the same category, neither leg already in a transfer or a
/// transfer-kind transaction). Single-user: the writable-account check is dropped.
async fn transfer_hint_candidates(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_ids: &[Uuid],
) -> Result<Vec<Candidate>, CandidateError> {
    let transfer_kinds: Vec<String> = TransactionKind::TRANSFER
        .iter()
        .map(|kind| kind.as_str().to_string())
        .collect();
    let unmatched: Vec<Uuid> = sqlx::query_scalar(
        "SELECT transactions.id FROM transactions \
         WHERE transactions.id = ANY($1) AND transactions.kind <> ALL($2) AND NOT EXISTS ( \
           SELECT 1 FROM transfers WHERE transfers.inflow_transaction_id = transactions.id \
             OR transfers.outflow_transaction_id = transactions.id)",
    )
    .bind(transaction_ids)
    .bind(&transfer_kinds)
    .fetch_all(&mut *conn)
    .await?;
    if unmatched.is_empty() {
        return Ok(Vec::new());
    }

    let candidates = transfer_match_candidates(
        &mut *conn,
        family_id,
        &CandidateOptions {
            date_window: TRANSFER_HINT_DATE_WINDOW,
            exchange_rate_tolerance: TRANSFER_HINT_EXCHANGE_RATE_TOLERANCE,
            transaction_ids: Some(unmatched),
            include_rejected: false,
            ..Default::default()
        },
    )
    .await?;
    if candidates.is_empty() {
        return Ok(candidates);
    }

    let legs: Vec<Uuid> = candidates
        .iter()
        .flat_map(|candidate| {
            [
                candidate.inflow_transaction_id,
                candidate.outflow_transaction_id,
            ]
        })
        .collect();
    let categories: HashMap<Uuid, Option<Uuid>> = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
        "SELECT id, category_id FROM transactions WHERE id = ANY($1)",
    )
    .bind(&legs)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let category = |id: &Uuid| categories.get(id).copied().flatten();

    Ok(candidates
        .into_iter()
        .filter(|candidate| {
            category(&candidate.inflow_transaction_id)
                == category(&candidate.outflow_transaction_id)
        })
        .collect())
}
