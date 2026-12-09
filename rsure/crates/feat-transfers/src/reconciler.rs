//! Sure's `Transfer::InvestmentKindReconciler`: brings the stored kinds of transfers into
//! investment and crypto accounts in line with `TransferView::kind_for_leg`.
//!
//! Bounded and idempotent:
//! - only transfers whose destination is an investment or crypto account;
//! - only legs whose current kind is a transfer kind, so a kind the user chose (standard,
//!   one_time) is never overwritten;
//! - excluded entries and transactions with a locked kind are left alone;
//! - a second run finds nothing to change.

use std::collections::BTreeMap;

use chrono::Utc;
use kernel::db::Db;
use kernel::models::TransactionKind;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::model::{self, is_locked};

/// What a run found (`checked`) and repaired (`changed`, keyed "from->to").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunResult {
    pub checked: u64,
    pub changed: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct InvestmentKindReconciler {
    dry_run: bool,
}

impl InvestmentKindReconciler {
    /// `dry_run` reports the repairs without writing them.
    pub fn new(dry_run: bool) -> Self {
        Self { dry_run }
    }

    /// Scans the transfers into investment and crypto accounts, one transaction each.
    pub async fn run(&self, db: &Db) -> sqlx::Result<RunResult> {
        let transfer_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT tr.id FROM transfers tr \
             JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = tr.inflow_transaction_id \
             JOIN accounts a ON a.id = e.account_id \
             WHERE a.accountable_type IN ('Investment', 'Crypto') \
             ORDER BY tr.id",
        )
        .fetch_all(db)
        .await?;

        let mut result = RunResult::default();
        for transfer_id in transfer_ids {
            result.checked += 1;
            let mut tx = db.begin().await?;
            let Some(view) = model::load_view(&mut tx, transfer_id).await? else {
                tx.rollback().await?;
                continue;
            };
            for leg in [view.inflow.as_ref(), view.outflow.as_ref()]
                .into_iter()
                .flatten()
            {
                let kind = leg.transaction.kind;
                let repairable = kind.is_transfer()
                    && !leg.entry.excluded
                    && !is_locked(leg.transaction.locked_attributes.as_ref(), "kind");
                if !repairable {
                    continue;
                }
                let expected = view.kind_for_leg(leg.transaction.id);
                if kind == expected {
                    continue;
                }
                *result
                    .changed
                    .entry(format!("{}->{}", kind.as_str(), expected.as_str()))
                    .or_insert(0) += 1;
                if !self.dry_run {
                    repair(&mut tx, leg.transaction.id, expected).await?;
                }
            }
            if self.dry_run {
                tx.rollback().await?;
            } else {
                tx.commit().await?;
            }
        }
        Ok(result)
    }
}

/// `repair!`: writes the kind, touches the entry so report caches expire, and drops the
/// Investment Contributions category the leg loses with its kind.
async fn repair(
    tx: &mut Transaction<'_, Postgres>,
    transaction_id: Uuid,
    kind: TransactionKind,
) -> sqlx::Result<()> {
    let now = Utc::now().naive_utc();
    sqlx::query("UPDATE transactions SET kind = $2, updated_at = $3 WHERE id = $1")
        .bind(transaction_id)
        .bind(kind.as_str())
        .bind(now)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE entries SET updated_at = $2 WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    model::drop_stale_contribution_categories(tx, &[transaction_id]).await?;
    Ok(())
}
