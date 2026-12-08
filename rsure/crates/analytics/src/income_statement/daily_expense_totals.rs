//! Port of `IncomeStatement::DailyExpenseTotals`: expense per day, in the family currency, over a
//! transactions scope. Sure's `by_category:` flag is the choice between the two methods here.

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::scope::{FamilyScope, ScopedQuery, TransactionScope};

#[derive(Debug, Clone, PartialEq)]
pub struct DailyTotal {
    pub date: NaiveDate,
    pub total: Decimal,
}

/// A day's expense in one category; `category_id` is `None` for uncategorized spending.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryDailyTotal {
    pub date: NaiveDate,
    pub category_id: Option<Uuid>,
    pub total: Decimal,
}

#[derive(sqlx::FromRow)]
struct DailyRow {
    day: NaiveDate,
    /// Only the by-category query selects it.
    #[sqlx(default)]
    category_id: Option<Uuid>,
    total: Decimal,
}

#[derive(Debug, Clone)]
pub struct DailyExpenseTotals<'a> {
    family: &'a FamilyScope,
    transactions: TransactionScope,
    included_account_ids: Option<&'a [Uuid]>,
}

impl<'a> DailyExpenseTotals<'a> {
    /// `included_account_ids: None` counts every family account; `Some(&[])` counts none.
    pub fn new(
        family: &'a FamilyScope,
        transactions: TransactionScope,
        included_account_ids: Option<&'a [Uuid]>,
    ) -> Self {
        Self {
            family,
            transactions,
            included_account_ids,
        }
    }

    /// Expense per day.
    pub async fn call(&self, db: &Db) -> sqlx::Result<Vec<DailyTotal>> {
        let rows = self.fetch(db, false).await?;
        Ok(rows
            .into_iter()
            .map(|row| DailyTotal {
                date: row.day,
                total: row.total,
            })
            .collect())
    }

    /// Expense per day and category.
    pub async fn call_by_category(&self, db: &Db) -> sqlx::Result<Vec<CategoryDailyTotal>> {
        let rows = self.fetch(db, true).await?;
        Ok(rows
            .into_iter()
            .map(|row| CategoryDailyTotal {
                date: row.day,
                category_id: row.category_id,
                total: row.total,
            })
            .collect())
    }

    async fn fetch(&self, db: &Db, by_category: bool) -> sqlx::Result<Vec<DailyRow>> {
        if self.included_account_ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, DailyRow>(sqlx::AssertSqlSafe(self.query_sql(by_category)))
            .fetch_all(db)
            .await
    }

    /// Mirrors `IncomeStatement::Totals`' transactions subquery, but groups by entry date (and
    /// category, when asked) instead of category alone, and keeps only the expense rows. The
    /// classification CASE is repeated in the GROUP BY because some databases reject aliases there.
    fn query_sql(&self, by_category: bool) -> String {
        let query = ScopedQuery {
            family: self.family,
            account_ids: self.included_account_ids,
        };
        let (outer_category, inner_category, group_category) = if by_category {
            (
                "category_id, ",
                "at.category_id as category_id, ",
                "at.category_id, ",
            )
        } else {
            ("", "", "")
        };
        let classification = query.classification_sql("at");
        format!(
            "SELECT day, {outer_category}total FROM (
  SELECT
    ae.date as day,
    {inner_category}{classification} as classification,
    ABS(COALESCE(SUM({converted}), 0)) as total
  FROM ({scope}) at
  {entries}
  {accounts}
  WHERE at.kind NOT IN ({kinds})
    {activity}
    AND ae.excluded = false
    AND a.family_id = '{family_id}'
    AND a.status IN ('draft', 'active')
    AND a.exclude_from_reports = false
    {tax}
    {scope_accounts}
  GROUP BY ae.date, {group_category}{classification}
) daily
WHERE classification = 'expense'
ORDER BY day",
            converted = query.converted_amount_sql("at"),
            scope = self.transactions.to_sql(),
            entries = query.entries_join_sql("at"),
            accounts = query.accounts_join_sql(),
            kinds = query.budget_excluded_kinds_sql(),
            activity = query.investment_activity_label_sql("at"),
            family_id = self.family.id,
            tax = query.exclude_tax_advantaged_sql(),
            scope_accounts = query.include_finance_accounts_sql(),
        )
    }
}
