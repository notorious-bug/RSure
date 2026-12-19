//! Port of Sure's `RecurringTransaction::Allocator` (app/models/recurring_transaction/allocator.rb):
//! the only supported write path for allocations. It holds the locks, freezes the amount and
//! refreshes the close state.
//!
//! Every write takes the occurrence row lock (`FOR UPDATE`). A write that touches an entry also
//! takes the entry's advisory lock, inside the occurrence lock, because two occurrences paying the
//! same transaction take different row locks and would otherwise both read the same capacity.
//!
//! Closing has two modes. A single payment within the series' tolerance of the expected amount is
//! the bill (actual-replaces-estimate). Otherwise payments close the occurrence only when they sum
//! to the full expected amount.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;

use chrono::{Duration, NaiveDate};
use kernel::db::{self, Db, lock_namespace};
use kernel::models::{
    AllocationSource, AllocationState, Entry, OccurrenceStatus, RecurringAllocation,
    RecurringOccurrence, RecurringTransaction, Transaction,
};
use kernel::money::{self, Money};
use kernel::{fx, i18n, sync};
use md5::{Digest, Md5};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;

use super::occurrence::{self, CLOSE_EPSILON};
use super::occurrence_generator::Clock;
use super::series;

/// `RecurringTransaction::Allocator`'s `MAX_LEARNED_TOLERANCE_PCT`, shared with the matcher.
const MAX_LEARNED_TOLERANCE_PCT: i64 = series::MAX_LEARNED_TOLERANCE_PCT;

/// `Transaction::TRANSFER_KINDS`.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// `Transaction::UNCATEGORIZED_EXCLUDED_KINDS`.
const UNCATEGORIZED_EXCLUDED_KINDS: [&str; 2] = ["funds_movement", "cc_payment"];

/// Failures of an allocation write. The over-allocation variants are one family, as in Sure:
/// `EntryExhausted`, `AlreadyAllocated` and `SplitCounterpartAllocated` are over-allocation too.
#[derive(Debug, thiserror::Error)]
pub enum AllocatorError {
    /// `OverAllocationError`.
    #[error("{0}")]
    OverAllocated(String),
    /// `EntryExhaustedError`: nothing of the entry is left.
    #[error("{0}")]
    EntryExhausted(String),
    /// `AlreadyAllocatedError`: this occurrence already holds the entry.
    #[error("{0}")]
    AlreadyAllocated(String),
    /// `SplitCounterpartAllocatedError`: the other side of a split already pays a bill.
    #[error("{0}")]
    SplitCounterpartAllocated(String),
    /// `MissingRateError`.
    #[error("{0}")]
    MissingRate(String),
    /// `RejectedPairError`: the person rejected the entry for this series after the matcher read its
    /// rejections.
    #[error("the entry was rejected for this bill")]
    RejectedPair,
    /// `ArgumentError`: a payment without a transaction needs an amount.
    #[error("an amount is required for a payment without a transaction")]
    AmountRequired,
    /// A row the write needs is missing (`RowNotFound`) or the database failed.
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl AllocatorError {
    /// `OverAllocationError` or one of its subclasses.
    pub fn is_over_allocation(&self) -> bool {
        matches!(
            self,
            Self::OverAllocated(_)
                | Self::EntryExhausted(_)
                | Self::AlreadyAllocated(_)
                | Self::SplitCounterpartAllocated(_)
        )
    }
}

/// `Allocator.entry_lock_id`: keyed on the split root, so a split parent and its children share one
/// lock and their counterpart checks see each other's committed writes.
pub fn entry_lock_id(entry: &Entry) -> i32 {
    let root = entry.parent_entry_id.unwrap_or(entry.id);
    let digest = Md5::digest(root.to_string().as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest);
    // `Digest::MD5.hexdigest(...).to_i(16) % (2**31)`: the digest as one big-endian integer.
    i32::try_from(u128::from_be_bytes(bytes) % (1u128 << 31)).unwrap_or_default()
}

/// A payment to record against the occurrence (`Allocator#allocate!`).
#[derive(Debug, Clone, Default)]
pub struct AllocateInput {
    /// The transaction paying the bill. `None` records an entry-less manual payment, which needs
    /// `amount`.
    pub entry_id: Option<Uuid>,
    /// The amount in the occurrence's currency. For an entry, `None` means the default amount.
    pub amount: Option<Decimal>,
    pub paid_on: Option<NaiveDate>,
    pub source: Option<AllocationSource>,
    /// Refuse an amount above what the cycle still needs.
    pub cap_at_remaining: bool,
    /// Give the transaction the bill's category, when it is blank and unlocked.
    pub categorize: bool,
}

/// A matcher's proposal or confirmed match (`Allocator#allocate_matched!`).
#[derive(Debug, Clone)]
pub struct MatchInput {
    pub entry_id: Uuid,
    pub state: AllocationState,
    pub confidence: Decimal,
    pub signals: Value,
}

/// The occurrence a write works on, with its series, both as loaded under the lock.
struct Bill {
    occurrence: RecurringOccurrence,
    series: RecurringTransaction,
}

/// The allocation writes for one occurrence of a family.
#[derive(Debug, Clone, Copy)]
pub struct Allocator {
    family_id: Uuid,
    occurrence_id: Uuid,
    clock: Clock,
}

impl Allocator {
    pub fn new(family_id: Uuid, occurrence_id: Uuid, clock: Clock) -> Self {
        Self {
            family_id,
            occurrence_id,
            clock,
        }
    }

    /// `Allocator#allocate!`: records a payment against the occurrence.
    pub async fn allocate(
        &self,
        db: &Db,
        input: AllocateInput,
    ) -> Result<RecurringAllocation, AllocatorError> {
        let mut tx = db.begin().await?;
        let allocation = self.allocate_in(&mut tx, input).await?;
        tx.commit().await?;
        Ok(allocation)
    }

    /// `Allocator#unallocate!`: removes an allocation and refreshes the close state. An auto-closed
    /// occurrence reopens; a user-closed one stays closed.
    pub async fn unallocate(&self, db: &Db, allocation_id: Uuid) -> Result<(), AllocatorError> {
        self.unallocate_inner(db, allocation_id, false).await
    }

    /// `Allocator#unallocate!(reject: true)`: the person taking a payment off the bill. The pair is
    /// recorded like a dismissed suggestion, so the next match run does not link it again.
    pub async fn unallocate_and_reject(
        &self,
        db: &Db,
        allocation_id: Uuid,
    ) -> Result<(), AllocatorError> {
        self.unallocate_inner(db, allocation_id, true).await
    }

    async fn unallocate_inner(
        &self,
        db: &Db,
        allocation_id: Uuid,
        reject: bool,
    ) -> Result<(), AllocatorError> {
        let mut tx = db.begin().await?;
        let mut bill = self.lock_bill(&mut tx).await?;
        let allocation = self.load_allocation(&mut tx, allocation_id).await?;
        let entry = self.entry_of(&mut tx, &allocation).await?;
        lock_entry(&mut tx, entry.as_ref()).await?;
        if reject && let Some(entry) = entry.as_ref() {
            record_rejection(&mut tx, bill.series.id, entry.id, self.clock).await?;
        }
        sqlx::query("DELETE FROM recurring_allocations WHERE id = $1")
            .bind(allocation.id)
            .execute(&mut *tx)
            .await?;
        refresh_close_state(&mut tx, &mut bill, self.clock).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `Allocator#allocate_matched!`: the matcher's write path, confirmed at the exact tier and
    /// suggested at the high tier. Returns `None` when the entry has nothing left for the bill, and
    /// then writes nothing.
    pub async fn allocate_matched(
        &self,
        db: &Db,
        input: MatchInput,
    ) -> Result<Option<RecurringAllocation>, AllocatorError> {
        let mut tx = db.begin().await?;
        match self.allocate_matched_in(&mut tx, input).await? {
            Some(allocation) => {
                tx.commit().await?;
                Ok(Some(allocation))
            }
            None => {
                tx.rollback().await?;
                Ok(None)
            }
        }
    }

    /// `Allocator#confirm_suggestion!`: accepting a suggestion makes it a real payment.
    pub async fn confirm_suggestion(
        &self,
        db: &Db,
        allocation_id: Uuid,
        categorize: bool,
    ) -> Result<(), AllocatorError> {
        let mut tx = db.begin().await?;
        let mut bill = self.lock_bill(&mut tx).await?;
        let allocation = self.load_allocation(&mut tx, allocation_id).await?;
        let entry = self.entry_of(&mut tx, &allocation).await?;
        lock_entry(&mut tx, entry.as_ref()).await?;
        freeze_expected_amount(&mut tx, &mut bill, self.clock).await?;
        // Only the move from suggested to confirmed makes a payment: a replayed confirmation of a
        // confirmed one must not categorize it later.
        let first_confirmation = allocation.state == AllocationState::Suggested;
        sqlx::query(
            "UPDATE recurring_allocations SET state = 'confirmed', source = 'user_confirmed', \
             updated_at = $2 WHERE id = $1",
        )
        .bind(allocation.id)
        .bind(self.clock.now)
        .execute(&mut *tx)
        .await?;
        if let Some(entry) = entry.as_ref()
            && categorize
            && first_confirmation
        {
            apply_bill_category(&mut tx, &bill, entry, self.clock).await?;
        }
        refresh_close_state(&mut tx, &mut bill, self.clock).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `Allocator#categorize_reattached!`: a confirmed payment re-attached to the transaction that
    /// replaced its original takes the bill's category, as the original would have.
    pub async fn categorize_reattached(
        &self,
        db: &Db,
        allocation_id: Uuid,
    ) -> Result<(), AllocatorError> {
        let mut tx = db.begin().await?;
        let bill = self.lock_bill(&mut tx).await?;
        // The caller's copy may predate a confirmation, so the state is read again under the lock.
        let allocation = self.load_allocation(&mut tx, allocation_id).await?;
        if allocation.state != AllocationState::Confirmed {
            return Ok(());
        }
        let Some(entry) = self.entry_of(&mut tx, &allocation).await? else {
            return Ok(());
        };
        lock_entry(&mut tx, Some(&entry)).await?;
        if bill.series.account_id.is_some() {
            apply_bill_category(&mut tx, &bill, &entry, self.clock).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// `Allocator#reject_suggestion!`: records the (series, entry) pair so the matcher never proposes
    /// it again, then removes the allocation.
    pub async fn reject_suggestion(
        &self,
        db: &Db,
        allocation_id: Uuid,
    ) -> Result<(), AllocatorError> {
        let mut tx = db.begin().await?;
        let bill = self.lock_bill(&mut tx).await?;
        let allocation = self.load_allocation(&mut tx, allocation_id).await?;
        let entry = self.entry_of(&mut tx, &allocation).await?;
        lock_entry(&mut tx, entry.as_ref()).await?;
        if let Some(entry) = entry.as_ref() {
            record_rejection(&mut tx, bill.series.id, entry.id, self.clock).await?;
        }
        sqlx::query("DELETE FROM recurring_allocations WHERE id = $1")
            .bind(allocation.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// `Allocator#mark_paid!`: settles the remainder with no transaction, as a user decision, so it
    /// never auto-reopens. A backdated settlement carries its real payment date.
    pub async fn mark_paid(
        &self,
        db: &Db,
        paid_on: Option<NaiveDate>,
    ) -> Result<RecurringOccurrence, AllocatorError> {
        let mut tx = db.begin().await?;
        let mut bill = self.lock_bill(&mut tx).await?;
        freeze_expected_amount(&mut tx, &mut bill, self.clock).await?;
        let remaining = occurrence::remaining(&mut tx, &bill.occurrence, &bill.series).await?;
        if remaining > Decimal::ZERO {
            insert_allocation(
                &mut tx,
                &bill.occurrence,
                NewAllocation {
                    entry_id: None,
                    allocated: remaining,
                    source_amount: None,
                    source_currency: None,
                    state: AllocationState::Confirmed,
                    source: AllocationSource::UserCreated,
                    confidence: None,
                    signals: json!({}),
                    paid_on: paid_on.unwrap_or(self.clock.today),
                },
                self.clock,
            )
            .await?;
        }
        bill.occurrence = occurrence::reload(&mut tx, bill.occurrence.id).await?;
        if bill.occurrence.status == OccurrenceStatus::Scheduled {
            bill.occurrence = occurrence::close_in(
                &mut tx,
                &bill.occurrence,
                &bill.series,
                OccurrenceStatus::Paid,
                "user",
                self.clock,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(bill.occurrence)
    }

    async fn allocate_in(
        &self,
        conn: &mut PgConnection,
        input: AllocateInput,
    ) -> Result<RecurringAllocation, AllocatorError> {
        let mut bill = self.lock_bill(conn).await?;
        let entry = match input.entry_id {
            Some(entry_id) => Some(load_entry(conn, self.family_id, entry_id).await?),
            None => None,
        };
        lock_entry(conn, entry.as_ref()).await?;

        let (allocated, source_amount, source_currency) = resolve_amounts(
            conn,
            self.clock.today,
            &bill,
            entry.as_ref(),
            input.amount,
            false,
        )
        .await?;
        if let Some(entry) = entry.as_ref() {
            guard_entry_capacity(conn, self.family_id, &bill, entry, source_amount).await?;
        }
        freeze_expected_amount(conn, &mut bill, self.clock).await?;

        // Opt-in: a single settlement above the expected amount is how a price rise gets recorded
        // and learned from. A caller that promises capping enforces it here, under the lock.
        if input.cap_at_remaining {
            let remaining = occurrence::remaining(conn, &bill.occurrence, &bill.series).await?;
            if allocated > remaining {
                let amount_text = Money::new(allocated, &bill.occurrence.currency).format();
                let remaining_text = Money::new(remaining, &bill.occurrence.currency).format();
                return Err(AllocatorError::OverAllocated(message(
                    "recurring_transactions.allocator.exceeds_remaining",
                    &[("amount", &amount_text), ("remaining", &remaining_text)],
                )));
            }
        }

        let source = input.source.unwrap_or(if entry.is_some() {
            AllocationSource::UserConfirmed
        } else {
            AllocationSource::UserCreated
        });
        let paid_on = input
            .paid_on
            .or(entry.as_ref().and_then(|entry| entry.date))
            .unwrap_or(self.clock.today);
        let mut allocation = insert_allocation(
            conn,
            &bill.occurrence,
            NewAllocation {
                entry_id: entry.as_ref().map(|entry| entry.id),
                allocated,
                source_amount,
                source_currency: source_currency.as_deref(),
                state: AllocationState::Confirmed,
                source,
                confidence: None,
                signals: json!({}),
                paid_on,
            },
            self.clock,
        )
        .await?;

        if let Some(entry) = entry.as_ref() {
            learn_from_manual_attach(conn, &mut bill, entry, self.clock).await?;
            if input.amount.is_none() {
                allocation = promote_settlement(conn, &bill, allocation, entry).await?;
            }
        }
        if let Some(entry) = entry.as_ref()
            && input.categorize
        {
            apply_bill_category(conn, &bill, entry, self.clock).await?;
        }
        refresh_close_state(conn, &mut bill, self.clock).await?;
        Ok(allocation)
    }

    async fn allocate_matched_in(
        &self,
        conn: &mut PgConnection,
        input: MatchInput,
    ) -> Result<Option<RecurringAllocation>, AllocatorError> {
        let mut bill = self.lock_bill(conn).await?;
        let entry = load_entry(conn, self.family_id, input.entry_id).await?;
        lock_entry(conn, Some(&entry)).await?;

        // The matcher reads rejections before it takes these locks; an Unlink or "Not this one"
        // committed since then takes the same entry lock, so it is visible here.
        let rejected: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM recurring_match_rejections \
              WHERE recurring_transaction_id = $1 AND entry_id = $2)",
        )
        .bind(bill.occurrence.recurring_transaction_id)
        .bind(entry.id)
        .fetch_one(&mut *conn)
        .await?;
        if rejected {
            return Err(AllocatorError::RejectedPair);
        }

        // A payment the series' bank reference identified is the bill's own whatever it amounted to,
        // so it is recorded at what was really paid instead of being capped.
        let whole_payment = json_present(input.signals.get("reference"))
            && entry.currency.as_deref() == Some(bill.occurrence.currency.as_str());

        // A suggestion pins nothing, so a confirmed reference payment replaces any it already has.
        if whole_payment && input.state == AllocationState::Confirmed {
            sqlx::query(
                "DELETE FROM recurring_allocations \
                 WHERE entry_id = $1 AND state = 'suggested' \
                   AND recurring_occurrence_id IN \
                       (SELECT id FROM recurring_occurrences WHERE family_id = $2)",
            )
            .bind(entry.id)
            .bind(self.family_id)
            .execute(&mut *conn)
            .await?;
        }

        let (allocated, source_amount, source_currency) = resolve_amounts(
            conn,
            self.clock.today,
            &bill,
            Some(&entry),
            None,
            whole_payment,
        )
        .await?;
        if allocated <= Decimal::ZERO {
            return Ok(None);
        }

        guard_entry_capacity(conn, self.family_id, &bill, &entry, source_amount).await?;
        if input.state == AllocationState::Confirmed {
            freeze_expected_amount(conn, &mut bill, self.clock).await?;
        }

        let allocation = insert_allocation(
            conn,
            &bill.occurrence,
            NewAllocation {
                entry_id: Some(entry.id),
                allocated,
                source_amount,
                source_currency: source_currency.as_deref(),
                state: input.state,
                source: AllocationSource::AutoMatched,
                confidence: Some(input.confidence),
                signals: input.signals,
                paid_on: entry.date.unwrap_or(self.clock.today),
            },
            self.clock,
        )
        .await?;

        if input.state == AllocationState::Confirmed {
            // A bill tied to an account only matches that account's transactions, so the matcher
            // may categorize for it. An account-less bill matches the whole family and is left alone.
            if bill.series.account_id.is_some() {
                apply_bill_category(conn, &bill, &entry, self.clock).await?;
            }
            refresh_close_state(conn, &mut bill, self.clock).await?;
        }
        Ok(Some(allocation))
    }

    /// Loads the occurrence and its series under the occurrence row lock.
    async fn lock_bill(&self, conn: &mut PgConnection) -> Result<Bill, AllocatorError> {
        let occurrence: RecurringOccurrence = sqlx::query_as(
            "SELECT * FROM recurring_occurrences WHERE id = $1 AND family_id = $2 FOR UPDATE",
        )
        .bind(self.occurrence_id)
        .bind(self.family_id)
        .fetch_one(&mut *conn)
        .await?;
        let series = load_series(conn, self.family_id, occurrence.recurring_transaction_id).await?;
        Ok(Bill { occurrence, series })
    }

    async fn load_allocation(
        &self,
        conn: &mut PgConnection,
        allocation_id: Uuid,
    ) -> Result<RecurringAllocation, AllocatorError> {
        let allocation = sqlx::query_as(
            "SELECT a.* FROM recurring_allocations a \
             JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
             WHERE a.id = $1 AND o.family_id = $2",
        )
        .bind(allocation_id)
        .bind(self.family_id)
        .fetch_one(&mut *conn)
        .await?;
        Ok(allocation)
    }

    async fn entry_of(
        &self,
        conn: &mut PgConnection,
        allocation: &RecurringAllocation,
    ) -> Result<Option<Entry>, AllocatorError> {
        match allocation.entry_id {
            Some(entry_id) => Ok(Some(load_entry(conn, self.family_id, entry_id).await?)),
            None => Ok(None),
        }
    }
}

/// `Allocator.remaining_by_entry`: what each entry has left, for the entries some bill uses. An
/// entry whose split counterpart already pays a bill is spent. Ended series count for nothing. One
/// query, whatever the number of entries.
pub async fn remaining_by_entry(
    db: &Db,
    family_id: Uuid,
    entries: &[Entry],
) -> sqlx::Result<HashMap<Uuid, Decimal>> {
    let ids: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
    let mut wanted = ids.clone();
    wanted.extend(entries.iter().filter_map(|entry| entry.parent_entry_id));

    let rows: Vec<(Option<Uuid>, Option<Uuid>, Decimal, bool)> = sqlx::query_as(
        "SELECT a.entry_id, e.parent_entry_id, \
             SUM(COALESCE(a.source_amount, a.allocated_amount)), BOOL_OR(a.source_amount IS NULL) \
         FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         JOIN entries e ON e.id = a.entry_id \
         JOIN accounts acc ON acc.id = e.account_id \
         WHERE acc.family_id = $1 AND rt.family_id = $1 AND rt.status <> 'ended' \
           AND (a.entry_id = ANY($2) OR e.parent_entry_id = ANY($3)) \
         GROUP BY a.entry_id, e.parent_entry_id",
    )
    .bind(family_id)
    .bind(&wanted)
    .bind(&ids)
    .fetch_all(db)
    .await?;

    let by_id: HashMap<Uuid, &Entry> = entries.iter().map(|entry| (entry.id, entry)).collect();
    let paying_ids: HashSet<Uuid> = rows.iter().filter_map(|row| row.0).collect();
    let paying_parent_ids: HashSet<Uuid> = rows.iter().filter_map(|row| row.1).collect();

    let mut remaining = HashMap::new();
    for (entry_id, _, used, unmeasurable) in &rows {
        let Some(entry) = entry_id.and_then(|id| by_id.get(&id)) else {
            continue;
        };
        let left = if *unmeasurable {
            Decimal::ZERO
        } else {
            (entry.amount.abs() - used).max(Decimal::ZERO)
        };
        remaining.insert(entry.id, left);
    }
    for entry in entries {
        let counterpart_paid = entry
            .parent_entry_id
            .is_some_and(|parent| paying_ids.contains(&parent))
            || paying_parent_ids.contains(&entry.id);
        if counterpart_paid {
            remaining.insert(entry.id, Decimal::ZERO);
        }
    }
    Ok(remaining)
}

/// A new allocation row, before insertion.
struct NewAllocation<'a> {
    entry_id: Option<Uuid>,
    allocated: Decimal,
    source_amount: Option<Decimal>,
    source_currency: Option<&'a str>,
    state: AllocationState,
    source: AllocationSource,
    confidence: Option<Decimal>,
    signals: Value,
    paid_on: NaiveDate,
}

async fn insert_allocation(
    conn: &mut PgConnection,
    occurrence: &RecurringOccurrence,
    new: NewAllocation<'_>,
    clock: Clock,
) -> sqlx::Result<RecurringAllocation> {
    sqlx::query_as(
        "INSERT INTO recurring_allocations \
         (recurring_occurrence_id, entry_id, allocated_amount, currency, source_amount, \
          source_currency, state, source, match_confidence, match_signals, paid_on, \
          created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12) RETURNING *",
    )
    .bind(occurrence.id)
    .bind(new.entry_id)
    .bind(new.allocated)
    .bind(&occurrence.currency)
    .bind(new.source_amount)
    .bind(new.source_currency)
    .bind(new.state.as_str())
    .bind(new.source.as_str())
    .bind(new.confidence)
    .bind(Json(new.signals))
    .bind(new.paid_on)
    .bind(clock.now)
    .fetch_one(conn)
    .await
}

async fn load_series(
    conn: &mut PgConnection,
    family_id: Uuid,
    series_id: Uuid,
) -> sqlx::Result<RecurringTransaction> {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND family_id = $2")
        .bind(series_id)
        .bind(family_id)
        .fetch_one(conn)
        .await
}

/// An entry of the family, found through its account.
async fn load_entry(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Entry, AllocatorError> {
    let entry: Option<Entry> = sqlx::query_as(
        "SELECT e.* FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(conn)
    .await?;
    entry.ok_or(AllocatorError::Db(sqlx::Error::RowNotFound))
}

/// Serializes every write touching this entry, whichever occurrence it targets. Taken inside the
/// occurrence row lock, so the order is always occurrence, then entry.
async fn lock_entry(conn: &mut PgConnection, entry: Option<&Entry>) -> sqlx::Result<()> {
    match entry {
        Some(entry) => {
            db::advisory_xact_lock_ints(conn, lock_namespace::RECURRING_ENTRY, entry_lock_id(entry))
                .await
        }
        None => Ok(()),
    }
}

/// `record_rejection!`: the (series, entry) pair the matcher never proposes again.
async fn record_rejection(
    conn: &mut PgConnection,
    series_id: Uuid,
    entry_id: Uuid,
    clock: Clock,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO recurring_match_rejections \
         (recurring_transaction_id, entry_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $3) \
         ON CONFLICT (recurring_transaction_id, entry_id) DO NOTHING",
    )
    .bind(series_id)
    .bind(entry_id)
    .bind(clock.now)
    .execute(conn)
    .await?;
    Ok(())
}

/// `freeze_expected_amount!`: a confirmed payment pins the obligation it was made against.
async fn freeze_expected_amount(
    conn: &mut PgConnection,
    bill: &mut Bill,
    clock: Clock,
) -> sqlx::Result<()> {
    if bill.occurrence.expected_amount.is_some() {
        return Ok(());
    }
    let amount = occurrence::resolve_expected_amount(conn, &bill.occurrence, &bill.series).await?;
    sqlx::query(
        "UPDATE recurring_occurrences SET expected_amount = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(bill.occurrence.id)
    .bind(amount)
    .bind(clock.now)
    .execute(conn)
    .await?;
    bill.occurrence.expected_amount = Some(amount);
    Ok(())
}

/// `refresh_close_state!`: closes an open occurrence that now qualifies, reopens an auto-closed one
/// that no longer does. User-closed occurrences never auto-reopen.
async fn refresh_close_state(
    conn: &mut PgConnection,
    bill: &mut Bill,
    clock: Clock,
) -> sqlx::Result<()> {
    bill.occurrence = occurrence::reload(conn, bill.occurrence.id).await?;
    if bill.occurrence.status == OccurrenceStatus::Scheduled {
        if close_worthy(conn, bill).await? {
            bill.occurrence = occurrence::close_in(
                conn,
                &bill.occurrence,
                &bill.series,
                OccurrenceStatus::Paid,
                "auto",
                clock,
            )
            .await?;
        }
    } else if bill.occurrence.status == OccurrenceStatus::Paid
        && bill.occurrence.closed_source.as_deref() == Some("auto")
        && !close_worthy(conn, bill).await?
    {
        bill.occurrence = occurrence::reopen_in(conn, bill.occurrence.id, clock).await?;
    }
    Ok(())
}

/// `close_worthy?`: whether the confirmed payments settle the occurrence.
async fn close_worthy(conn: &mut PgConnection, bill: &Bill) -> sqlx::Result<bool> {
    let expected =
        occurrence::resolve_expected_amount(conn, &bill.occurrence, &bill.series).await?;
    if expected <= Decimal::ZERO {
        return Ok(false);
    }
    let confirmed = occurrence::confirmed_allocations(conn, bill.occurrence.id).await?;
    let Some(first) = confirmed.first() else {
        return Ok(false);
    };

    // Identified by the series' bank reference: that is the cycle's payment, under- or overpaid.
    if confirmed
        .iter()
        .any(|allocation| json_present(allocation.match_signals.get("reference")))
    {
        return Ok(true);
    }

    if confirmed.len() == 1 {
        let tolerance =
            expected * (series::effective_amount_tolerance_pct(&bill.series) / Decimal::from(100));
        if (first.allocated_amount - expected).abs() <= tolerance {
            return Ok(true);
        }
    }
    let total: Decimal = confirmed
        .iter()
        .map(|allocation| allocation.allocated_amount)
        .sum();
    Ok(total >= expected - CLOSE_EPSILON)
}

/// `within_settlement_band?`: the entry's amount sits inside the series' tolerance band.
async fn within_settlement_band(
    conn: &mut PgConnection,
    bill: &Bill,
    entry_total: Decimal,
) -> sqlx::Result<bool> {
    let expected =
        occurrence::resolve_expected_amount(conn, &bill.occurrence, &bill.series).await?;
    if expected <= Decimal::ZERO {
        return Ok(false);
    }
    let tolerance =
        expected * (series::effective_amount_tolerance_pct(&bill.series) / Decimal::from(100));
    Ok((entry_total - expected).abs() <= tolerance)
}

/// `resolve_amounts`: the allocated amount, its source amount in the entry's currency, and that
/// currency, for an allocation against `entry` (or an entry-less payment).
async fn resolve_amounts(
    conn: &mut PgConnection,
    today: NaiveDate,
    bill: &Bill,
    entry: Option<&Entry>,
    amount: Option<Decimal>,
    reference: bool,
) -> Result<(Decimal, Option<Decimal>, Option<String>), AllocatorError> {
    let Some(entry) = entry else {
        return match amount {
            Some(amount) => Ok((amount, None, None)),
            None => Err(AllocatorError::AmountRequired),
        };
    };

    let entry_total = entry.amount.abs();
    let occurrence_currency = bill.occurrence.currency.as_str();
    let family_id = bill.series.family_id;

    if entry.currency.as_deref() == Some(occurrence_currency) {
        let allocated = match amount {
            Some(amount) => amount,
            None => {
                // The default is what the entry has left, bounded by what the cycle still needs.
                // A payment that settles the bill takes the entry's whole capacity instead.
                let capacity = entry_capacity(conn, family_id, entry, entry_total).await?;
                let remaining = occurrence::remaining(conn, &bill.occurrence, &bill.series).await?;
                if settles_bill(conn, bill, entry, entry_total, reference).await? {
                    capacity
                } else if remaining > Decimal::ZERO {
                    capacity.min(remaining)
                } else {
                    capacity
                }
            }
        };
        return Ok((allocated, Some(allocated), entry.currency.clone()));
    }

    let from = entry.currency.clone().unwrap_or_default();
    let rate = fx_rate(
        conn,
        &from,
        occurrence_currency,
        entry.date.unwrap_or(today),
    )
    .await?;

    if let Some(amount) = amount {
        let source = rate.map(|rate| money::round(amount / rate, 4));
        return Ok((amount, source, Some(from)));
    }
    match rate {
        Some(rate) => {
            // Bounded the same way as the same-currency default: by what is left of the entry and
            // what the occurrence still owes.
            let source = entry_capacity(conn, family_id, entry, entry_total).await?;
            let converted = money::round(source * rate, 4);
            let remaining = occurrence::remaining(conn, &bill.occurrence, &bill.series).await?;
            if remaining > Decimal::ZERO && remaining < converted {
                Ok((
                    remaining,
                    Some(money::round(remaining / rate, 4)),
                    Some(from),
                ))
            } else {
                Ok((converted, Some(source), Some(from)))
            }
        }
        None => Err(AllocatorError::MissingRate(message(
            "recurring_transactions.allocator.missing_rate",
            &[("from", &from), ("to", &occurrence_currency)],
        ))),
    }
}

/// `settles_bill?`: an entry that is the bill itself is recorded at its real amount. It qualifies only
/// when nothing has been paid against this occurrence or this entry, and its amount sits inside the
/// band. A bank reference identifies the bill whatever it amounted to.
async fn settles_bill(
    conn: &mut PgConnection,
    bill: &Bill,
    entry: &Entry,
    entry_total: Decimal,
    reference: bool,
) -> sqlx::Result<bool> {
    if reference {
        return Ok(true);
    }
    if occurrence::confirmed_count(conn, bill.occurrence.id).await? > 0 {
        return Ok(false);
    }
    if active_allocation_count(conn, bill.series.family_id, entry.id).await? > 0 {
        return Ok(false);
    }
    within_settlement_band(conn, bill, entry_total).await
}

/// `promote_settlement!`: a manual link that taught the band covering it records the whole entry, so
/// the history shows what was actually paid. Explicit amounts are never changed.
async fn promote_settlement(
    conn: &mut PgConnection,
    bill: &Bill,
    allocation: RecurringAllocation,
    entry: &Entry,
) -> sqlx::Result<RecurringAllocation> {
    if entry.currency.as_deref() != Some(bill.occurrence.currency.as_str()) {
        return Ok(allocation);
    }
    if occurrence::confirmed_count(conn, bill.occurrence.id).await? != 1 {
        return Ok(allocation);
    }
    if active_allocation_count(conn, bill.series.family_id, entry.id).await? != 1 {
        return Ok(allocation);
    }
    let entry_total = entry.amount.abs();
    if allocation.allocated_amount == entry_total
        || !within_settlement_band(conn, bill, entry_total).await?
    {
        return Ok(allocation);
    }
    sqlx::query_as(
        "UPDATE recurring_allocations SET allocated_amount = $2, source_amount = $2 \
         WHERE id = $1 RETURNING *",
    )
    .bind(allocation.id)
    .bind(entry_total)
    .fetch_one(conn)
    .await
}

/// `learn_from_manual_attach!`: a manual link can teach the series a name (an alias) and a wider
/// tolerance, both stored in the series' matcher hints. A partial payment teaches no tolerance.
async fn learn_from_manual_attach(
    conn: &mut PgConnection,
    bill: &mut Bill,
    entry: &Entry,
    clock: Clock,
) -> sqlx::Result<()> {
    let original = bill.series.matcher_hints.clone();
    let mut hints = match &original {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };

    let has_name = bill
        .series
        .name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty());
    if bill.series.merchant_id.is_none() && has_name {
        let mut known: Vec<String> = series::matcher_name(&bill.series)
            .map(series::normalize_name)
            .into_iter()
            .collect();
        known.extend(
            aliases(&hints)
                .iter()
                .map(|alias| series::normalize_name(alias)),
        );
        if !known.contains(&series::normalize_name(&entry.name)) {
            let mut names = aliases(&hints);
            names.push(entry.name.clone());
            hints.insert("name_aliases".to_string(), json!(unique(names)));
        }
    }

    let expected =
        occurrence::resolve_expected_amount(conn, &bill.occurrence, &bill.series).await?;
    if expected > Decimal::ZERO
        && occurrence::confirmed_count(conn, bill.occurrence.id).await? == 1
        && close_worthy(conn, bill).await?
    {
        let deviation_pct = (entry.amount.abs() - expected).abs() / expected * Decimal::from(100);
        let current = raw_learned_pct(&hints);
        if deviation_pct > bill.series.amount_tolerance_pct
            && deviation_pct > current
            && deviation_pct <= Decimal::from(MAX_LEARNED_TOLERANCE_PCT)
        {
            // Round up: a deviation of 7.55% stored as 7.5% would leave the payment that taught it
            // outside its own band.
            let learned = (deviation_pct * Decimal::from(10)).ceil() / Decimal::from(10);
            hints.insert(
                "learned_tolerance_pct".to_string(),
                json!(learned.to_f64().unwrap_or_default()),
            );
        }
    }

    let updated = Value::Object(hints);
    if updated != original {
        sqlx::query(
            "UPDATE recurring_transactions SET matcher_hints = $2, updated_at = $3 WHERE id = $1",
        )
        .bind(bill.series.id)
        .bind(Json(&updated))
        .bind(clock.now)
        .execute(conn)
        .await?;
        bill.series.matcher_hints = updated;
    }
    Ok(())
}

/// The name aliases in the hints: a string or an array, read as Rails' `Array(...)` reads them.
fn aliases(hints: &Map<String, Value>) -> Vec<String> {
    match hints.get("name_aliases") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(alias)) => vec![alias.clone()],
        _ => Vec::new(),
    }
}

fn unique(names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .collect()
}

/// `learned_tolerance_pct` as the allocator reads it: a blank or non-finite hint reads as zero, and
/// nothing is capped here (the matcher's band caps it).
fn raw_learned_pct(hints: &Map<String, Value>) -> Decimal {
    match hints.get("learned_tolerance_pct") {
        Some(Value::String(text)) => text.trim().parse().unwrap_or(Decimal::ZERO),
        Some(Value::Number(number)) => number.to_string().parse().unwrap_or(Decimal::ZERO),
        _ => Decimal::ZERO,
    }
}

/// `apply_bill_category!`: the bill's category fills a blank, unlocked category on the transaction.
/// Anything the user, a rule or a provider decided stays. The category is not locked afterwards.
async fn apply_bill_category(
    conn: &mut PgConnection,
    bill: &Bill,
    entry: &Entry,
    clock: Clock,
) -> sqlx::Result<()> {
    let Some(category_id) = bill.series.category_id else {
        return Ok(());
    };
    if entry.entryable_type.as_deref() != Some("Transaction") {
        return Ok(());
    }
    let Some(transaction_id) = entry.entryable_id else {
        return Ok(());
    };

    // Locked and re-read first: the matcher loaded the transaction before getting here, so a
    // category committed since would still look blank on that copy.
    let transaction: Option<Transaction> =
        sqlx::query_as("SELECT * FROM transactions WHERE id = $1 FOR UPDATE")
            .bind(transaction_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(transaction) = transaction else {
        return Ok(());
    };
    if transaction.category_id.is_some()
        || is_locked(&transaction, "category_id")
        || !category_editable(conn, &transaction).await?
    {
        return Ok(());
    }
    let category_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1)")
            .bind(category_id)
            .fetch_one(&mut *conn)
            .await?;
    if !category_exists {
        return Ok(());
    }

    // The category may be deleted between the check and the write. The payment is still a payment and
    // stays uncategorized, so the write runs in a savepoint that a foreign-key failure rolls back.
    sqlx::query("SAVEPOINT recurring_bill_category")
        .execute(&mut *conn)
        .await?;
    match write_bill_category(conn, &transaction, category_id, entry, clock).await {
        Ok(()) => {
            sqlx::query("RELEASE SAVEPOINT recurring_bill_category")
                .execute(&mut *conn)
                .await?;
            Ok(())
        }
        Err(error) if is_foreign_key_violation(&error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT recurring_bill_category")
                .execute(&mut *conn)
                .await?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

async fn write_bill_category(
    conn: &mut PgConnection,
    transaction: &Transaction,
    category_id: Uuid,
    entry: &Entry,
    clock: Clock,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE transactions SET category_id = $2, updated_at = $3 WHERE id = $1")
        .bind(transaction.id)
        .bind(category_id)
        .bind(clock.now)
        .execute(&mut *conn)
        .await?;
    // Provenance of the enriched attribute: one row per (transaction, source, attribute).
    sqlx::query(
        "INSERT INTO data_enrichments \
         (enrichable_type, enrichable_id, attribute_name, value, source, metadata, created_at, updated_at) \
         VALUES ('Transaction', $1, 'category_id', $2, 'recurring_bill', '{}', $3, $3) \
         ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name) \
         DO UPDATE SET value = EXCLUDED.value, updated_at = EXCLUDED.updated_at",
    )
    .bind(transaction.id)
    .bind(Json(category_id))
    .bind(clock.now)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE categories SET last_used_at = $2, updated_at = $2 WHERE id = $1")
        .bind(category_id)
        .bind(clock.now)
        .execute(&mut *conn)
        .await?;
    // A category change is an entry mutation: touch the entry and request the account sync.
    sqlx::query("UPDATE entries SET updated_at = $2 WHERE id = $1")
        .bind(entry.id)
        .bind(clock.now)
        .execute(&mut *conn)
        .await?;
    sync::request_in(conn, entry.account_id, entry.date, clock.now).await?;
    Ok(())
}

/// `Transaction#category_editable?`, simplified to the transfer legs the allocator meets. A regular
/// transaction is always editable. For a transfer leg, only the outflow side is, and only when its
/// inflow side is recorded and the kind allows a category.
async fn category_editable(
    conn: &mut PgConnection,
    transaction: &Transaction,
) -> sqlx::Result<bool> {
    let kind = transaction.kind.as_str();
    if !TRANSFER_KINDS.contains(&kind) {
        return Ok(true);
    }
    let legs: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT inflow_transaction_id, outflow_transaction_id FROM transfers \
         WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1 LIMIT 1",
    )
    .bind(transaction.id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((inflow, outflow)) = legs else {
        return Ok(true);
    };
    if outflow != transaction.id || inflow == transaction.id {
        return Ok(false);
    }
    let inflow_recorded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1)",
    )
    .bind(inflow)
    .fetch_one(&mut *conn)
    .await?;
    Ok(inflow_recorded && !UNCATEGORIZED_EXCLUDED_KINDS.contains(&kind))
}

/// Whether a user, rule or provider locked the transaction's attribute.
fn is_locked(transaction: &Transaction, attribute: &str) -> bool {
    json_present(
        transaction
            .locked_attributes
            .as_ref()
            .and_then(|locked| locked.get(attribute)),
    )
}

/// Ruby's `present?` on a stored JSON value.
fn json_present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(_)) => true,
    }
}

fn is_foreign_key_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23503"))
}

/// `entry_capacity`: how much of the entry no other bill has taken, in the entry's currency.
async fn entry_capacity(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry: &Entry,
    entry_total: Decimal,
) -> sqlx::Result<Decimal> {
    let used: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(COALESCE(a.source_amount, a.allocated_amount)), 0) \
         FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE a.entry_id = $1 AND rt.family_id = $2 AND rt.status <> 'ended'",
    )
    .bind(entry.id)
    .bind(family_id)
    .fetch_one(conn)
    .await?;
    Ok((entry_total - used).max(Decimal::ZERO))
}

/// The number of allocations on the entry, outside ended series.
async fn active_allocation_count(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE a.entry_id = $1 AND rt.family_id = $2 AND rt.status <> 'ended'",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_one(conn)
    .await
}

/// Whether the entry is one side of a split whose other side already pays a bill
/// (`Entry#split_counterparts`), counting active allocations only.
async fn counterpart_has_active_allocations(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry: &Entry,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE rt.family_id = $1 AND rt.status <> 'ended' \
           AND a.entry_id IN (SELECT e.id FROM entries e WHERE e.id = $2 OR e.parent_entry_id = $3))",
    )
    .bind(family_id)
    .bind(entry.parent_entry_id)
    .bind(entry.id)
    .fetch_one(conn)
    .await
}

/// Whether any active allocation on the entry has no source amount (`unmeasurable_entry?`).
async fn unmeasurable_entry(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE a.entry_id = $1 AND rt.family_id = $2 AND rt.status <> 'ended' \
           AND a.source_amount IS NULL)",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_one(conn)
    .await
}

/// `guard_entry_capacity!`: refuses an allocation the entry cannot pay for.
async fn guard_entry_capacity(
    conn: &mut PgConnection,
    family_id: Uuid,
    bill: &Bill,
    entry: &Entry,
    source_amount: Option<Decimal>,
) -> Result<(), AllocatorError> {
    // A split parent and its children are the same money, so whichever side pays a bill first takes
    // the other side out.
    if counterpart_has_active_allocations(conn, family_id, entry).await? {
        return Err(AllocatorError::SplitCounterpartAllocated(i18n::t(
            "recurring_transactions.allocator.split_counterpart_allocated",
        )));
    }

    let unmeasurable = match source_amount {
        None => true,
        Some(_) => unmeasurable_entry(conn, family_id, entry.id).await?,
    };
    if unmeasurable {
        // The first such allocation is a judgement the user made; a second one is unbounded fan-out.
        if active_allocation_count(conn, family_id, entry.id).await? == 0 {
            return Ok(());
        }
        let currency = entry.currency.clone().unwrap_or_default();
        let date = entry.date.map(|date| date.to_string()).unwrap_or_default();
        return Err(AllocatorError::OverAllocated(message(
            "recurring_transactions.allocator.unmeasurable",
            &[("currency", &currency), ("date", &date)],
        )));
    }
    let Some(source_amount) = source_amount else {
        return Ok(());
    };

    let capacity = entry_capacity(conn, family_id, entry, entry.amount.abs()).await?;
    // An exhausted entry defaults to zero. Used up by this occurrence means a repeated link (a double
    // submit, a stale tab), which is a duplicate rather than exhaustion.
    if capacity <= Decimal::ZERO {
        let held: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM recurring_allocations \
             WHERE recurring_occurrence_id = $1 AND entry_id = $2)",
        )
        .bind(bill.occurrence.id)
        .bind(entry.id)
        .fetch_one(&mut *conn)
        .await?;
        return Err(if held {
            AllocatorError::AlreadyAllocated(i18n::t(
                "recurring_transactions.allocator.already_allocated",
            ))
        } else {
            AllocatorError::EntryExhausted(i18n::t(
                "recurring_transactions.allocator.entry_exhausted",
            ))
        });
    }

    if source_amount > capacity + CLOSE_EPSILON {
        let currency = entry.currency.clone().unwrap_or_default();
        return Err(AllocatorError::OverAllocated(message(
            "recurring_transactions.allocator.over_allocated",
            &[
                ("amount", &source_amount),
                ("capacity", &capacity),
                ("currency", &currency),
            ],
        )));
    }
    Ok(())
}

/// `I18n.t` with `%{name}` arguments, as Sure's allocator messages interpolate them.
fn message(key: &str, args: &[(&str, &dyn Display)]) -> String {
    i18n::t_with(key, args)
}

/// Sure's `ExchangeRate.find_or_fetch_rate` without the fetch, read inside the caller's transaction:
/// the same lookup as `kernel::fx::find_rate`.
async fn fx_rate(
    conn: &mut PgConnection,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Decimal>> {
    sqlx::query_scalar(
        "SELECT rate FROM exchange_rates \
         WHERE from_currency = $1 AND to_currency = $2 AND rate > 0 AND date BETWEEN $3 AND $4 \
         ORDER BY date DESC LIMIT 1",
    )
    .bind(from)
    .bind(to)
    .bind(date - Duration::days(fx::NEAREST_RATE_LOOKBACK_DAYS))
    .bind(date)
    .fetch_optional(conn)
    .await
}
