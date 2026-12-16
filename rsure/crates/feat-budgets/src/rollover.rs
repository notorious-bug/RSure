//! Sure's `Budget::RolloverCalculator`: materialises `budget_categories.rolled_over_amount` for
//! the household chain of budgets, in one forward pass.
//!
//! The amount rolled into month n depends on month n-1, so it is stored and recomputed whenever a
//! budget is bootstrapped or an allocation changes, never derived on read.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use kernel::db::{Db, advisory_xact_lock, lock_namespace};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::budget::Budget;
use crate::budget_category::BudgetCategory;
use crate::family::FamilyInfo;

/// Where a recompute left a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recompute {
    /// Rollover was never switched on and nothing is left to clear: one query, nothing else.
    NothingToDo,
    /// The inputs match the last pass that changed nothing, so the chain was not read again.
    Unchanged,
    /// The chain was read; `wrote` says whether any carry changed.
    Chain { wrote: bool },
}

/// What a chain's last settled pass saw (`Rails.cache` in Sure): the fingerprint of the inputs
/// a pass that wrote nothing proved the stored amounts match.
#[derive(Debug, Default)]
pub struct RolloverCache(Mutex<HashMap<String, String>>);

impl RolloverCache {
    fn read(&self, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
    }

    fn write(&self, key: String, value: String) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key, value);
    }
}

/// The cache the pages share, standing in for the process-wide `Rails.cache`.
pub fn shared_cache() -> &'static RolloverCache {
    static CACHE: std::sync::OnceLock<RolloverCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(RolloverCache::default)
}

/// One carry a pass found different from what is stored.
#[derive(Debug, Clone, PartialEq)]
pub struct CarryUpdate {
    pub budget_category_id: Uuid,
    pub rolled_over_amount: Decimal,
}

/// `Budget::RolloverCalculator` for a family's household chain.
pub struct RolloverCalculator<'a> {
    family: &'a FamilyInfo,
    cache: &'a RolloverCache,
}

impl<'a> RolloverCalculator<'a> {
    pub fn new(family: &'a FamilyInfo, cache: &'a RolloverCache) -> Self {
        Self { family, cache }
    }

    /// `chain_key`.
    fn chain_key(&self) -> String {
        format!("budget_rollover:{}:", self.family.id)
    }

    /// `recompute!`: serialised per chain by a transaction-scoped advisory lock, taken after the
    /// cheap guard and re-read under the lock because the chain may have changed while waiting.
    pub async fn recompute(&self, db: &Db) -> sqlx::Result<Recompute> {
        if self.first_relevant_budget_date(db).await?.is_none() {
            return Ok(Recompute::NothingToDo);
        }
        let cache_key = self.cache_key(db).await?;
        if self.cache.read(&cache_key) == Some(self.inputs_fingerprint(db).await?) {
            return Ok(Recompute::Unchanged);
        }

        let mut tx = db.begin().await?;
        advisory_xact_lock(&mut tx, lock_namespace::BUDGET_ROLLOVER, &self.chain_key()).await?;
        let fingerprint = self.inputs_fingerprint(db).await?;
        let wrote = match self.first_relevant_budget_date(db).await? {
            Some(from) => {
                let updates = self.compute_updates(db, from).await?;
                write_updates(&mut tx, &updates).await?;
                !updates.is_empty()
            }
            None => false,
        };
        tx.commit().await?;
        // Only a pass that changed nothing proves the stored amounts match these inputs.
        if !wrote {
            self.cache.write(cache_key, fingerprint);
        }
        Ok(Recompute::Chain { wrote })
    }

    /// The cache key names the database too: a process may serve several.
    async fn cache_key(&self, db: &Db) -> sqlx::Result<String> {
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(db)
            .await?;
        Ok(format!("{database}:{}:inputs", self.chain_key()))
    }

    /// `first_relevant_budget_date`: the earliest month the chain has anything to say about:
    /// rollover switched on, or an amount a switched-off toggle left behind.
    async fn first_relevant_budget_date(&self, db: &Db) -> sqlx::Result<Option<NaiveDate>> {
        sqlx::query_scalar(
            "SELECT MIN(b.start_date) FROM budgets b \
             JOIN budget_categories bc ON bc.budget_id = b.id \
             WHERE b.family_id = $1 AND b.user_id IS NULL AND b.budgeted_spending IS NOT NULL \
               AND (bc.rollover_enabled OR bc.rolled_over_amount <> 0)",
        )
        .bind(self.family.id)
        .fetch_one(db)
        .await
    }

    /// Only what the chain reads, digested row by row so a late-committing or `update_all` write
    /// still counts.
    async fn inputs_fingerprint(&self, db: &Db) -> sqlx::Result<String> {
        let family_id = self.family.id;
        let digest = |source: &'static str| async move {
            let sql =
                format!("SELECT md5(string_agg(r::text, '|' ORDER BY r.id)) FROM ({source}) r");
            sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql))
                .bind(family_id)
                .fetch_one(db)
                .await
        };
        let budgets =
            digest("SELECT * FROM budgets WHERE family_id = $1 AND user_id IS NULL").await?;
        let lines = digest(
            "SELECT * FROM budget_categories WHERE budget_id IN \
             (SELECT id FROM budgets WHERE family_id = $1 AND user_id IS NULL)",
        )
        .await?;
        let accounts = digest(
            "SELECT id, owner_id, status, exclude_from_reports FROM accounts WHERE family_id = $1",
        )
        .await?;
        let shares = digest(
            "SELECT id, account_id, user_id, include_in_finances FROM account_shares \
             WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
        )
        .await?;
        let mut tax_advantaged = FamilyScope::load(db, family_id, self.family.today)
            .await?
            .tax_advantaged_account_ids;
        tax_advantaged.sort();
        let tax_advantaged = tax_advantaged
            .iter()
            .map(Uuid::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let (count, max_updated): (i64, Option<f64>) = sqlx::query_as(
            "SELECT count(*), EXTRACT(EPOCH FROM max(e.updated_at))::float8 FROM entries e \
             JOIN accounts a ON a.id = e.account_id WHERE a.family_id = $1",
        )
        .bind(family_id)
        .fetch_one(db)
        .await?;
        let categories_version = feat_taxonomy::models::category::categories_version(db, family_id)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let rates = kernel::fx::updated_at_version(db, Some(&self.family.currency)).await?;
        let family_updated: f64 = sqlx::query_scalar(
            "SELECT EXTRACT(EPOCH FROM updated_at)::float8 FROM families WHERE id = $1",
        )
        .bind(family_id)
        .fetch_one(db)
        .await?;
        Ok([
            budgets.unwrap_or_default(),
            lines.unwrap_or_default(),
            accounts.unwrap_or_default(),
            shares.unwrap_or_default(),
            tax_advantaged,
            format!(
                "{count}-{}-{categories_version}",
                max_updated.unwrap_or(0.0)
            ),
            format!("{rates:?}"),
            family_updated.to_string(),
        ]
        .join("|"))
    }

    /// The initialized household budgets of the chain, in date order.
    async fn initialized_budget_ids(&self, db: &Db, from: NaiveDate) -> sqlx::Result<Vec<Uuid>> {
        // Months before `from` cannot change a stored amount, but the month just before it is
        // where its carry comes from.
        let seed: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(start_date) FROM budgets WHERE family_id = $1 AND user_id IS NULL \
             AND budgeted_spending IS NOT NULL AND start_date < $2",
        )
        .bind(self.family.id)
        .bind(from)
        .fetch_one(db)
        .await?;
        sqlx::query_scalar(
            "SELECT id FROM budgets WHERE family_id = $1 AND user_id IS NULL \
             AND budgeted_spending IS NOT NULL AND start_date >= $2 ORDER BY start_date",
        )
        .bind(self.family.id)
        .bind(seed.unwrap_or(from))
        .fetch_all(db)
        .await
    }

    /// `recompute_chain!`, without the write: the carries that differ from what is stored. A
    /// month the user never set up is a gap in the chain, so the carry crosses it untouched.
    pub async fn compute_updates(
        &self,
        db: &Db,
        from: NaiveDate,
    ) -> sqlx::Result<Vec<CarryUpdate>> {
        let mut updates = Vec::new();
        // category_id => (amount, currency). A budget freezes its currency when it is created, so
        // a currency change leaves a break the carry must not cross.
        let mut carry: HashMap<Uuid, (Decimal, String)> = HashMap::new();

        for budget_id in self.initialized_budget_ids(db, from).await? {
            let budget = Budget::load(db, self.family, budget_id).await?;
            let mut next_carry = HashMap::new();
            for line in budget.category_views() {
                // Subcategories that share their parent's budget have no allocation to carry.
                if line.inherits_parent_budget() {
                    continue;
                }
                let incoming = incoming_carry(&carry, line.bc);
                if line.bc.rolled_over_amount_stored != incoming {
                    updates.push(CarryUpdate {
                        budget_category_id: line.id,
                        rolled_over_amount: incoming,
                    });
                }
                // Switching the toggle off stops the money in both directions.
                let outgoing = if line.rollover_enabled {
                    leftover_for(&budget, line.bc, incoming)
                } else {
                    Decimal::ZERO
                };
                if let Some(category_id) = line.category_id {
                    next_carry.insert(category_id, (outgoing, line.currency.clone()));
                }
            }
            carry = next_carry;
        }
        Ok(updates)
    }

    /// Computes and writes the chain from `from`, outside the lock and the cache.
    pub async fn recompute_chain(&self, db: &Db, from: NaiveDate) -> sqlx::Result<bool> {
        let updates = self.compute_updates(db, from).await?;
        let mut tx = db.begin().await?;
        write_updates(&mut tx, &updates).await?;
        tx.commit().await?;
        Ok(!updates.is_empty())
    }
}

/// Writes only the two rollover columns: a concurrent request that changed an allocation between
/// the read and this write must not have it clobbered by the stale value.
pub async fn write_updates(
    tx: &mut sqlx::PgConnection,
    updates: &[CarryUpdate],
) -> sqlx::Result<()> {
    for update in updates {
        sqlx::query(
            "UPDATE budget_categories SET rolled_over_amount = $2, updated_at = (now() AT TIME ZONE 'utc') \
             WHERE id = $1",
        )
        .bind(update.budget_category_id)
        .bind(update.rolled_over_amount)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

fn incoming_carry(carry: &HashMap<Uuid, (Decimal, String)>, line: &BudgetCategory) -> Decimal {
    if !line.rollover_enabled {
        return Decimal::ZERO;
    }
    match line.category_id.and_then(|id| carry.get(&id)) {
        Some((amount, currency)) if *currency == line.currency => *amount,
        _ => Decimal::ZERO,
    }
}

/// `max(0, budgeted + rolled_over - actual)`: only a surplus is carried, a negative balance stops
/// at the month it happened in. A parent's allocation and spending already contain its
/// ring-fenced subcategories', which carry their own surplus, so those are taken out.
fn leftover_for(budget: &Budget, line: &BudgetCategory, incoming: Decimal) -> Decimal {
    let mut budgeted = line.budgeted_spending + incoming;
    let mut actual = budget.budget_category_actual_spending(line);
    let parent_category = line.category_id;
    let fenced: HashSet<Uuid> = budget
        .category_views()
        .filter(|child| {
            child.bc.subcategory()
                && !child.inherits_parent_budget()
                && child.category().parent_id == parent_category
                && parent_category.is_some()
        })
        .map(|child| child.id)
        .collect();
    for child in budget
        .categories
        .iter()
        .filter(|child| fenced.contains(&child.id))
    {
        budgeted -= child.budgeted_spending;
        actual -= budget.budget_category_actual_spending(child);
    }
    (budgeted - actual).max(Decimal::ZERO)
}
