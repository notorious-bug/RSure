//! The writes of `Budget`: `find_or_bootstrap`, `sync_budget_categories`, `copy_from!` and the
//! amounts of the setup form.
//!
//! The household budget only: `budgets.user_id` stays NULL, and personal budgets, budget shares
//! and the viewer's account scope are not ported.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Budget as BudgetRow;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::budget::{Budget, budget_date_valid, period_for};
use crate::family::FamilyInfo;
use crate::rollover::{RolloverCache, RolloverCalculator};

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == "23505")
}

/// `Budget.find_or_bootstrap`: the household budget of the month `start_date` falls in, created
/// with a line per category when it does not exist; `None` outside the valid range of months.
pub async fn find_or_bootstrap(
    db: &Db,
    family: &FamilyInfo,
    start_date: NaiveDate,
    cache: &RolloverCache,
) -> sqlx::Result<Option<Budget>> {
    if !budget_date_valid(start_date, family) {
        return Ok(None);
    }
    let (budget_start, budget_end) = period_for(start_date, family);
    let id = match find_id(db, family.id, budget_start, budget_end).await? {
        Some(id) => id,
        None => match insert_budget(db, family, budget_start, budget_end).await {
            Ok(id) => id,
            Err(error) if is_unique_violation(&error) => {
                find_id(db, family.id, budget_start, budget_end)
                    .await?
                    .ok_or(error)?
            }
            Err(error) => return Err(error),
        },
    };
    sync_budget_categories(db, family, id).await?;
    RolloverCalculator::new(family, cache).recompute(db).await?;
    Budget::load(db, family, id).await.map(Some)
}

/// `Budget.find_existing`: the budget if it exists, written nowhere.
pub async fn find_existing(
    db: &Db,
    family: &FamilyInfo,
    start_date: NaiveDate,
) -> sqlx::Result<Option<Budget>> {
    let (budget_start, budget_end) = period_for(start_date, family);
    match find_id(db, family.id, budget_start, budget_end).await? {
        Some(id) => Budget::load(db, family, id).await.map(Some),
        None => Ok(None),
    }
}

async fn find_id(
    db: &Db,
    family_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM budgets WHERE family_id = $1 AND start_date = $2 AND end_date = $3 \
         AND user_id IS NULL",
    )
    .bind(family_id)
    .bind(start)
    .bind(end)
    .fetch_optional(db)
    .await
}

async fn insert_budget(
    db: &Db,
    family: &FamilyInfo,
    start: NaiveDate,
    end: NaiveDate,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(family.id)
    .bind(start)
    .bind(end)
    .bind(&family.currency)
    .fetch_one(db)
    .await
}

/// `most_recent_initialized_budget`: the latest earlier budget that was set up.
pub async fn most_recent_initialized_budget(
    db: &Db,
    budget: &BudgetRow,
) -> sqlx::Result<Option<BudgetRow>> {
    sqlx::query_as(
        "SELECT * FROM budgets WHERE family_id = $1 AND start_date < $2 AND budgeted_spending IS NOT NULL \
         AND user_id IS NOT DISTINCT FROM $3 ORDER BY start_date DESC LIMIT 1",
    )
    .bind(budget.family_id)
    .bind(budget.start_date)
    .bind(budget.user_id)
    .fetch_optional(db)
    .await
}

/// `sync_budget_categories`: a line for every category of the family, none for a category that is
/// gone. A new line inherits the rollover choice of the last initialized month: it is a standing
/// choice about an envelope, not about one month.
pub async fn sync_budget_categories(
    db: &Db,
    family: &FamilyInfo,
    budget_id: Uuid,
) -> sqlx::Result<()> {
    let budget: BudgetRow = sqlx::query_as("SELECT * FROM budgets WHERE id = $1")
        .bind(budget_id)
        .fetch_one(db)
        .await?;
    let current: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM categories WHERE family_id = $1 ORDER BY id")
            .bind(family.id)
            .fetch_all(db)
            .await?;
    let existing: Vec<Uuid> =
        sqlx::query_scalar("SELECT category_id FROM budget_categories WHERE budget_id = $1")
            .bind(budget_id)
            .fetch_all(db)
            .await?;
    let to_add: Vec<Uuid> = current
        .iter()
        .filter(|id| !existing.contains(id))
        .copied()
        .collect();
    let to_remove: Vec<Uuid> = existing
        .iter()
        .filter(|id| !current.contains(id))
        .copied()
        .collect();

    if !to_add.is_empty() {
        let inherited: Vec<Uuid> = match most_recent_initialized_budget(db, &budget).await? {
            Some(source) => {
                sqlx::query_scalar(
                    "SELECT category_id FROM budget_categories WHERE budget_id = $1 \
                     AND category_id = ANY($2) AND rollover_enabled",
                )
                .bind(source.id)
                .bind(&to_add)
                .fetch_all(db)
                .await?
            }
            None => Vec::new(),
        };
        for category_id in to_add {
            sqlx::query(
                "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, \
                 rollover_enabled, created_at, updated_at) \
                 VALUES ($1, $2, 0, $3, $4, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
                 ON CONFLICT (budget_id, category_id) DO NOTHING",
            )
            .bind(budget_id)
            .bind(category_id)
            .bind(&family.currency)
            .bind(inherited.contains(&category_id))
            .execute(db)
            .await?;
        }
    }
    if !to_remove.is_empty() {
        sqlx::query("DELETE FROM budget_categories WHERE budget_id = $1 AND category_id = ANY($2)")
            .bind(budget_id)
            .bind(&to_remove)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// `copy_from!` refused its arguments (`ArgumentError`).
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error("source budget must belong to the same family")]
    DifferentFamily,
    #[error("source budget must belong to the same user")]
    DifferentUser,
    #[error("source budget must precede target budget")]
    NotEarlier,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// `copy_from!`: the amounts, expected income and rollover choices of `source`, for the lines
/// both budgets have. The rollover toggle is a preference and travels with the copy; the carried
/// amount is derived state only the calculator may write, so the chain is recomputed after.
pub async fn copy_from(
    db: &Db,
    family: &FamilyInfo,
    cache: &RolloverCache,
    target_id: Uuid,
    source_id: Uuid,
) -> Result<(), CopyError> {
    let target: BudgetRow = sqlx::query_as("SELECT * FROM budgets WHERE id = $1")
        .bind(target_id)
        .fetch_one(db)
        .await?;
    let source: BudgetRow = sqlx::query_as("SELECT * FROM budgets WHERE id = $1")
        .bind(source_id)
        .fetch_one(db)
        .await?;
    if source.family_id != target.family_id {
        return Err(CopyError::DifferentFamily);
    }
    if source.user_id != target.user_id {
        return Err(CopyError::DifferentUser);
    }
    if source.start_date >= target.start_date {
        return Err(CopyError::NotEarlier);
    }
    let mut tx = db.begin().await?;
    sqlx::query(
        "UPDATE budgets SET budgeted_spending = $2, expected_income = $3, \
         updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(target_id)
    .bind(source.budgeted_spending)
    .bind(source.expected_income)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE budget_categories t SET budgeted_spending = s.budgeted_spending, \
         rollover_enabled = s.rollover_enabled, updated_at = (now() AT TIME ZONE 'utc') \
         FROM budget_categories s WHERE s.budget_id = $2 AND t.budget_id = $1 AND t.category_id = s.category_id",
    )
    .bind(target_id)
    .bind(source_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    RolloverCalculator::new(family, cache).recompute(db).await?;
    Ok(())
}

/// The amounts the setup form sends: a key left out is left alone, a blank one clears the amount.
#[derive(Debug, Clone, Default)]
pub struct BudgetAmounts {
    pub budgeted_spending: Option<Option<Decimal>>,
    pub expected_income: Option<Option<Decimal>>,
}

/// `@budget.update!(budgeted_spending:, expected_income:)`.
pub async fn update_amounts(db: &Db, budget_id: Uuid, amounts: &BudgetAmounts) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    if let Some(value) = amounts.budgeted_spending {
        sqlx::query("UPDATE budgets SET budgeted_spending = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
            .bind(budget_id)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(value) = amounts.expected_income {
        sqlx::query("UPDATE budgets SET expected_income = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
            .bind(budget_id)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}
