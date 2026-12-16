//! Sure's `Budget::Search` and `BudgetCategory::Search`: filters over rows the caller may already
//! read. The scope is a set of ids the caller authorised, so a search can only narrow it.

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::{Budget as BudgetRow, BudgetCategory as BudgetCategoryRow};
use uuid::Uuid;

/// `Budget::Search`.
#[derive(Debug, Clone, Default)]
pub struct BudgetSearch {
    pub scope: Vec<Uuid>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
}

impl BudgetSearch {
    pub fn new(scope: Vec<Uuid>) -> Self {
        Self {
            scope,
            ..Self::default()
        }
    }

    /// `budgets_scope`: budgets that start on or after `start_date` and end on or before
    /// `end_date`; a missing bound is open.
    pub async fn budgets_scope(&self, db: &Db) -> sqlx::Result<Vec<BudgetRow>> {
        sqlx::query_as(
            "SELECT * FROM budgets WHERE id = ANY($1) \
             AND ($2::date IS NULL OR start_date >= $2) AND ($3::date IS NULL OR end_date <= $3) \
             ORDER BY start_date, id",
        )
        .bind(&self.scope)
        .bind(self.start_date)
        .bind(self.end_date)
        .fetch_all(db)
        .await
    }
}

/// `BudgetCategory::Search`.
#[derive(Debug, Clone, Default)]
pub struct BudgetCategorySearch {
    pub scope: Vec<Uuid>,
    pub budget_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
}

impl BudgetCategorySearch {
    pub fn new(scope: Vec<Uuid>) -> Self {
        Self {
            scope,
            ..Self::default()
        }
    }

    /// `budget_categories_scope`: the date range applies to the budget each row belongs to.
    pub async fn budget_categories_scope(&self, db: &Db) -> sqlx::Result<Vec<BudgetCategoryRow>> {
        sqlx::query_as(
            "SELECT bc.* FROM budget_categories bc JOIN budgets b ON b.id = bc.budget_id \
             WHERE bc.id = ANY($1) \
             AND ($2::uuid IS NULL OR bc.budget_id = $2) AND ($3::uuid IS NULL OR bc.category_id = $3) \
             AND ($4::date IS NULL OR b.start_date >= $4) AND ($5::date IS NULL OR b.end_date <= $5) \
             ORDER BY bc.id",
        )
        .bind(&self.scope)
        .bind(self.budget_id)
        .bind(self.category_id)
        .bind(self.start_date)
        .bind(self.end_date)
        .fetch_all(db)
        .await
    }
}
