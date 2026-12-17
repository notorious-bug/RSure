//! WS-22: budget rollover, checked against the `rolled_over_amount` Sure stored.
//!
//! Read-only. The rollover chain is computed again over the copied ledger, from the earliest month
//! with rollover in play, and every carry that differs from the amount Sure stored on the budget
//! category is reported with both values. Budgeted amounts are stored, not derived, so they are
//! not compared; actual spending and the available figure are derived from the same income
//! statement WS-15 checks, and from the carry compared here.
//!
//! Limitation: Sure recomputes the chain when a budget page is rendered, so a month nobody has
//! opened since the last change can legitimately hold a stale stored carry.

use std::collections::HashMap;

use chrono::NaiveDate;
use feat_budgets::family::FamilyInfo;
use feat_budgets::rollover::{RolloverCache, RolloverCalculator};
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::{Check, Mismatch, TOLERANCE};

pub(crate) struct Rollover(pub NaiveDate);

impl Check for Rollover {
    fn name(&self) -> &'static str {
        "WS-22 budget rollover"
    }

    async fn run(&self, sure: &Db, rs: &Db) -> anyhow::Result<Vec<Mismatch>> {
        let Some(family_id) = crate::family(sure, rs).await? else {
            return Ok(Vec::new());
        };
        let family = FamilyInfo::load(rs, family_id, self.0).await?;
        let earliest: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MIN(start_date) FROM budgets \
             WHERE family_id = $1 AND user_id IS NULL AND budgeted_spending IS NOT NULL",
        )
        .bind(family_id)
        .fetch_one(rs)
        .await?;
        let Some(from) = earliest else {
            return Ok(Vec::new());
        };

        let cache = RolloverCache::default();
        let updates = RolloverCalculator::new(&family, &cache)
            .compute_updates(rs, from)
            .await?;
        let mut lines: HashMap<Uuid, (NaiveDate, String)> =
            sqlx::query_as::<_, (Uuid, NaiveDate, String)>(
                "SELECT bc.id, b.start_date, COALESCE(c.name, 'Uncategorized') \
             FROM budget_categories bc \
             JOIN budgets b ON b.id = bc.budget_id \
             LEFT JOIN categories c ON c.id = bc.category_id \
             WHERE b.family_id = $1",
            )
            .bind(family_id)
            .fetch_all(rs)
            .await?
            .into_iter()
            .map(|(id, date, name)| (id, (date, name)))
            .collect();

        let mut mismatches = Vec::new();
        for update in updates {
            let stored: Decimal = sqlx::query_scalar(
                "SELECT rolled_over_amount FROM budget_categories WHERE id = $1",
            )
            .bind(update.budget_category_id)
            .fetch_one(rs)
            .await?;
            if (stored - update.rolled_over_amount).abs() <= TOLERANCE {
                continue;
            }
            let (month, name) = lines
                .remove(&update.budget_category_id)
                .unwrap_or_else(|| (from, update.budget_category_id.to_string()));
            mismatches.push(
                Mismatch::values(
                    "budget_categories",
                    format!("{name} rolled_over_amount"),
                    stored,
                    update.rolled_over_amount,
                )
                .on(month),
            );
        }
        Ok(mismatches)
    }
}
