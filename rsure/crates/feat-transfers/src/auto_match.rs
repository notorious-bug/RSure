//! Sure's `Family::AutoTransferMatchable#auto_match_transfers!`: pairs the candidates of one family
//! (or of one account) into pending transfers, one run per family at a time.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate, Utc};
use kernel::db::{Db, digest_lock_key, try_advisory_xact_lock_bigint};
use kernel::jobs::{self, JobOptions};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{Acquire, PgConnection, Postgres, Transaction as SqlxTransaction};
use uuid::Uuid;

use crate::candidates::{
    self, Candidate, CandidateError, CandidateOptions, displaceable_transfer_sql,
};
use crate::model::{self, TransferError};

/// The job that re-runs a family's matching after a skipped run (Sure's `AutoMatchTransfersJob`).
pub const AUTO_MATCH_TRANSFERS_JOB: &str = "AutoMatchTransfersJob";

/// A run skipped because the family's lock is held queues one family-wide retry this long after.
pub const AUTO_MATCH_RETRY_WAIT: Duration = Duration::seconds(60);

/// A match from a date follows chains of shared legs this many steps out (two queries each) before
/// it matches the whole history instead.
pub const AUTO_MATCH_WINDOW_MAX_STEPS: usize = 5;

/// PostgreSQL's `lock_not_available`, raised by `FOR UPDATE NOWAIT` (Sure's `LockWaitTimeout`).
const LOCK_NOT_AVAILABLE: &str = "55P03";
/// PostgreSQL's `unique_violation`.
const UNIQUE_VIOLATION: &str = "23505";

#[derive(Debug, thiserror::Error)]
pub enum AutoMatchError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error(transparent)]
    Candidates(#[from] CandidateError),
}

/// The advisory lock key of `auto_match_transfers:<family id>` (Sure's `lock_auto_match_transfers!`).
pub fn lock_key(family_id: Uuid) -> i64 {
    digest_lock_key(&format!("auto_match_transfers:{family_id}"))
}

/// `auto_match_transfers!`: creates pending transfers for the exact and cross-currency candidates of
/// `family_id` (only those touching `account_id` when given). Returns the ids of the transfers this
/// run created. Does nothing when the family disabled automatic matching.
pub async fn auto_match_transfers(
    db: &Db,
    family_id: Uuid,
    account_id: Option<Uuid>,
    exchange_rate_tolerance: f64,
) -> Result<Vec<Uuid>, AutoMatchError> {
    auto_match_transfers_from(db, family_id, account_id, None, exchange_rate_tolerance).await
}

/// `auto_match_transfers!(on_or_after:)`: with a date, only pairs with a leg on or after it are
/// matched (both legs then lie within the date window before it), for a sync that changed nothing
/// earlier. Without one, the whole history is matched.
pub async fn auto_match_transfers_from(
    db: &Db,
    family_id: Uuid,
    account_id: Option<Uuid>,
    on_or_after: Option<NaiveDate>,
    exchange_rate_tolerance: f64,
) -> Result<Vec<Uuid>, AutoMatchError> {
    let disabled: Option<bool> =
        sqlx::query_scalar("SELECT auto_match_transfers_disabled FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_optional(db)
            .await?;
    if disabled.unwrap_or(true) {
        return Ok(Vec::new());
    }

    let mut tx: SqlxTransaction<'_, Postgres> = db.begin().await?;
    // A run that finds the lock held is skipped rather than queued behind it, so the caller that
    // holds row locks of its own is never stalled; a retry for the whole family follows instead.
    if !try_advisory_xact_lock_bigint(&mut tx, lock_key(family_id)).await? {
        queue_retry(&mut tx, family_id).await?;
        tx.commit().await?;
        return Ok(Vec::new());
    }

    let options = CandidateOptions {
        account_id,
        exchange_rate_tolerance,
        include_rejected: false,
        restrict_cross_currency_to_linked_accounts: true,
        require_common_writer: true,
        exclude_same_connection_pairs: true,
        require_compatible_categories: true,
        displace_pending_cross_currency: true,
        ..Default::default()
    };
    let mut matches = candidates::transfer_match_candidates(
        &mut tx,
        family_id,
        &CandidateOptions {
            on_or_after,
            ..options.clone()
        },
    )
    .await?;
    let mut window_pairs: Option<HashSet<(Uuid, Uuid)>> = None;
    if on_or_after.is_some() {
        window_pairs = Some(matches.iter().map(legs_of).collect());
        match candidates_around(&mut tx, family_id, &options, matches).await? {
            Some(around) => matches = around,
            None => {
                // A chain too long to follow is matched in full instead.
                window_pairs = None;
                matches =
                    candidates::transfer_match_candidates(&mut tx, family_id, &options).await?;
            }
        }
    }

    let mut used: HashSet<Uuid> = HashSet::new();
    let mut created = Vec::new();
    for candidate in matches {
        if used.contains(&candidate.inflow_transaction_id)
            || used.contains(&candidate.outflow_transaction_id)
        {
            continue;
        }
        // A pair outside the window is not matched here, but a full match would take it ahead of
        // the window's lower-ranked pairs, so it holds its legs.
        if window_pairs
            .as_ref()
            .is_some_and(|pairs| !pairs.contains(&legs_of(&candidate)))
        {
            used.insert(candidate.inflow_transaction_id);
            used.insert(candidate.outflow_transaction_id);
            continue;
        }
        let Some((transfer_id, is_new)) = find_or_create_transfer(&mut tx, &candidate).await?
        else {
            continue;
        };
        if is_new {
            created.push(transfer_id);
        }
        used.insert(candidate.inflow_transaction_id);
        used.insert(candidate.outflow_transaction_id);
    }

    for transfer_id in &created {
        if model::principal_only_loan_transfer(&mut tx, *transfer_id).await? {
            // The balance was materialized before this match existed, and a principal-only loan
            // replays a linked transfer as principal.
            model::sync_accounts_later(&mut tx, *transfer_id).await?;
        }
    }

    tx.commit().await?;
    Ok(created)
}

fn legs_of(candidate: &Candidate) -> (Uuid, Uuid) {
    (
        candidate.inflow_transaction_id,
        candidate.outflow_transaction_id,
    )
}

/// `transfer_match_candidates_around`: a match from a date leaves out pairs with both legs before
/// it. One of them can rank ahead of a pair in the window that shares a leg with it (an exact pair
/// ahead of a cross-currency one, or a closer exact pair), and a full match would take it first.
/// Whether it does depends in turn on the pairs sharing its other leg, so this follows shared legs
/// until no new leg turns up and returns every pair reached, the window's own included, in the order
/// a full match takes them. Each step costs two queries, so after [`AUTO_MATCH_WINDOW_MAX_STEPS`]
/// it gives up and returns `None`.
async fn candidates_around(
    conn: &mut PgConnection,
    family_id: Uuid,
    options: &CandidateOptions,
    candidates: Vec<Candidate>,
) -> Result<Option<Vec<Candidate>>, AutoMatchError> {
    let mut leg_ids: HashSet<Uuid> = candidates
        .iter()
        .flat_map(|candidate| {
            [
                candidate.inflow_transaction_id,
                candidate.outflow_transaction_id,
            ]
        })
        .collect();
    if leg_ids.is_empty() {
        return Ok(Some(candidates));
    }
    for _ in 0..AUTO_MATCH_WINDOW_MAX_STEPS {
        let candidates = candidates::transfer_match_candidates(
            conn,
            family_id,
            &CandidateOptions {
                transaction_ids: Some(leg_ids.iter().copied().collect()),
                ..options.clone()
            },
        )
        .await?;
        let mut reached = leg_ids.clone();
        reached.extend(candidates.iter().flat_map(|candidate| {
            [
                candidate.inflow_transaction_id,
                candidate.outflow_transaction_id,
            ]
        }));
        if reached.len() == leg_ids.len() {
            return Ok(Some(candidates));
        }
        leg_ids = reached;
    }
    Ok(None)
}

/// Queues one family-wide run after the skipped one. The pending job's unique key stands in for
/// Sure's Redis guard: at most one retry waits per family.
async fn queue_retry(conn: &mut PgConnection, family_id: Uuid) -> Result<(), AutoMatchError> {
    let options = JobOptions {
        unique_key: Some(format!("auto_match_transfers:retry:{family_id}")),
        run_at: Some(Utc::now().naive_utc() + AUTO_MATCH_RETRY_WAIT),
    };
    jobs::enqueue_with(
        conn,
        AUTO_MATCH_TRANSFERS_JOB,
        &json!({ "family_id": family_id }),
        &options,
    )
    .await?;
    Ok(())
}

/// `find_or_create_transfer!`: creates the transfer for a candidate in its own savepoint. Returns
/// the transfer id and whether this call created it, or `None` when the pair must be skipped.
async fn find_or_create_transfer(
    conn: &mut PgConnection,
    candidate: &Candidate,
) -> Result<Option<(Uuid, bool)>, AutoMatchError> {
    let mut savepoint = (&mut *conn).begin().await?;
    let attempt = insert_pair(&mut savepoint, candidate).await;
    match attempt {
        Ok(Some(pair)) => {
            savepoint.commit().await?;
            Ok(Some(pair))
        }
        Ok(None) => {
            savepoint.rollback().await?;
            Ok(None)
        }
        Err(error) => {
            // Rolling back the savepoint restores any guess displaced for this pair.
            savepoint.rollback().await?;
            match sqlstate(&error) {
                Some(code) if code == LOCK_NOT_AVAILABLE => Ok(None),
                Some(code) if code == UNIQUE_VIOLATION => existing_transfer(conn, candidate).await,
                _ => match error {
                    AutoMatchError::Transfer(TransferError::Taken) => {
                        existing_transfer(conn, candidate).await
                    }
                    other => Err(other),
                },
            }
        }
    }
}

async fn insert_pair(
    conn: &mut PgConnection,
    candidate: &Candidate,
) -> Result<Option<(Uuid, bool)>, AutoMatchError> {
    if candidate.match_rank == 0
        && !displace_pending_cross_currency_guesses(conn, candidate).await?
    {
        return Ok(None);
    }
    let (transfer, is_new) = model::find_or_create_pending(
        conn,
        candidate.inflow_transaction_id,
        candidate.outflow_transaction_id,
    )
    .await?;
    Ok(Some((transfer.id, is_new)))
}

/// `existing_transfer`: the committed transfer for this exact pair, if any.
async fn existing_transfer(
    conn: &mut PgConnection,
    candidate: &Candidate,
) -> Result<Option<(Uuid, bool)>, AutoMatchError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2",
    )
    .bind(candidate.inflow_transaction_id)
    .bind(candidate.outflow_transaction_id)
    .fetch_optional(conn)
    .await?;
    Ok(id.map(|id| (id, false)))
}

/// `displace_pending_cross_currency_guesses!`: destroys the pending cross-currency guesses holding
/// either leg of an exact same-currency candidate. Returns false, displacing nothing, when a
/// blocker remains or the pair is no longer exact. Locks are taken without waiting.
async fn displace_pending_cross_currency_guesses(
    conn: &mut PgConnection,
    candidate: &Candidate,
) -> Result<bool, AutoMatchError> {
    let legs = vec![
        candidate.inflow_transaction_id,
        candidate.outflow_transaction_id,
    ];

    let locked_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers \
         WHERE inflow_transaction_id = ANY($1) OR outflow_transaction_id = ANY($1) \
         ORDER BY id FOR UPDATE NOWAIT",
    )
    .bind(&legs)
    .fetch_all(&mut *conn)
    .await?;
    if locked_ids.is_empty() {
        return Ok(true);
    }

    let guess_legs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT inflow_transaction_id, outflow_transaction_id FROM transfers WHERE id = ANY($1)",
    )
    .bind(&locked_ids)
    .fetch_all(&mut *conn)
    .await?;
    let also_lock: Vec<Uuid> = guess_legs
        .into_iter()
        .flat_map(|(inflow, outflow)| [inflow, outflow])
        .collect();
    if !exact_pair_under_lock(conn, candidate, &also_lock).await? {
        return Ok(false);
    }

    let displaceable_sql = format!(
        "SELECT id FROM transfers WHERE id = ANY($1) AND {} ORDER BY id",
        displaceable_transfer_sql("transfers")
    );
    let displaceable: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(displaceable_sql))
        .bind(&locked_ids)
        .fetch_all(&mut *conn)
        .await?;
    for transfer_id in displaceable {
        model::destroy(conn, transfer_id).await?;
    }

    // A blocker the candidate query could not see (held in the other role) still holds a leg. A
    // transfer for this exact pair, committed concurrently, is the match itself.
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
           SELECT 1 FROM transfers WHERE id = ANY($1) \
           AND NOT (inflow_transaction_id = $2 AND outflow_transaction_id = $3))",
    )
    .bind(&locked_ids)
    .bind(candidate.inflow_transaction_id)
    .bind(candidate.outflow_transaction_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(!blocked)
}

/// `exact_pair_under_lock?`: locks the pair's transactions and entries (plus `also_lock`) without
/// waiting, then re-reads the pair: neither excluded, categories not apart, same currency, opposite
/// amounts.
async fn exact_pair_under_lock(
    conn: &mut PgConnection,
    candidate: &Candidate,
    also_lock: &[Uuid],
) -> Result<bool, AutoMatchError> {
    let mut lock_ids = vec![
        candidate.inflow_transaction_id,
        candidate.outflow_transaction_id,
    ];
    lock_ids.extend_from_slice(also_lock);
    lock_ids.sort();
    lock_ids.dedup();

    let categories: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, category_id FROM transactions WHERE id = ANY($1) ORDER BY id FOR UPDATE NOWAIT",
    )
    .bind(&lock_ids)
    .fetch_all(&mut *conn)
    .await?;
    let entries: Vec<(Uuid, Decimal, Option<String>, bool)> = sqlx::query_as(
        "SELECT entryable_id, amount, currency, excluded FROM entries \
         WHERE entryable_type = 'Transaction' AND entryable_id = ANY($1) \
         ORDER BY id FOR UPDATE NOWAIT",
    )
    .bind(&lock_ids)
    .fetch_all(&mut *conn)
    .await?;

    let categories: HashMap<Uuid, Option<Uuid>> = categories.into_iter().collect();
    let mut by_transaction: HashMap<Uuid, (Decimal, Option<String>, bool)> = HashMap::new();
    for (transaction_id, amount, currency, excluded) in entries {
        by_transaction.insert(transaction_id, (amount, currency, excluded));
    }

    let (Some(inflow), Some(outflow)) = (
        by_transaction.get(&candidate.inflow_transaction_id),
        by_transaction.get(&candidate.outflow_transaction_id),
    ) else {
        return Ok(false);
    };
    let inflow_category = categories
        .get(&candidate.inflow_transaction_id)
        .copied()
        .flatten();
    let outflow_category = categories
        .get(&candidate.outflow_transaction_id)
        .copied()
        .flatten();
    let same_or_missing_category = inflow_category.is_none()
        || outflow_category.is_none()
        || inflow_category == outflow_category;

    let (inflow_amount, inflow_currency, inflow_excluded) = inflow;
    let (outflow_amount, outflow_currency, outflow_excluded) = outflow;
    Ok(!inflow_excluded
        && !outflow_excluded
        && same_or_missing_category
        && inflow_currency == outflow_currency
        && *inflow_amount < Decimal::ZERO
        && *inflow_amount == -*outflow_amount)
}

/// The PostgreSQL SQLSTATE of a failed query, if any.
fn sqlstate(error: &AutoMatchError) -> Option<String> {
    let database_error = match error {
        AutoMatchError::Db(sqlx::Error::Database(database)) => database,
        AutoMatchError::Transfer(TransferError::Db(sqlx::Error::Database(database))) => database,
        _ => return None,
    };
    database_error.code().map(|code| code.into_owned())
}
