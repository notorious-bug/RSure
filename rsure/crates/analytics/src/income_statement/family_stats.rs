//! Port of `IncomeStatement::FamilyStats`: the median and average of each classification's totals
//! per period (month or week), across the family's accounts in scope.

use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::scope::{FamilyScope, ScopedQuery};
use crate::sql::quote;

/// The `date_trunc` unit of a stats query. A closed set: only its own literal reaches the SQL
/// text, never caller-supplied text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Interval {
    pub fn unit(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }

    /// The unit as a quoted SQL literal.
    pub fn sql_literal(self) -> String {
        quote(self.unit())
    }
}

/// One classification's median and average. Both are `None` when the classification has no
/// period with a measurable total; Sure reads that as 0.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct StatRow {
    pub classification: String,
    pub median: Option<Decimal>,
    pub avg: Option<Decimal>,
}

#[derive(Debug, Clone)]
pub struct FamilyStats<'a> {
    family: &'a FamilyScope,
    interval: Interval,
    account_ids: Option<&'a [Uuid]>,
}

impl<'a> FamilyStats<'a> {
    /// `account_ids: None` counts every family account; `Some(&[])` counts none.
    pub fn new(
        family: &'a FamilyScope,
        interval: Interval,
        account_ids: Option<&'a [Uuid]>,
    ) -> Self {
        Self {
            family,
            interval,
            account_ids,
        }
    }

    pub async fn call(&self, db: &Db) -> sqlx::Result<Vec<StatRow>> {
        if self.account_ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, StatRow>(sqlx::AssertSqlSafe(self.query_sql()))
            .fetch_all(db)
            .await
    }

    fn query_sql(&self) -> String {
        let query = ScopedQuery {
            family: self.family,
            account_ids: self.account_ids,
        };
        let classification = query.classification_sql("t");
        let converted = query.converted_amount_sql("t");
        format!(
            "WITH period_totals AS (
  SELECT
    date_trunc({interval}, ae.date) as period,
    {classification} as classification,
    SUM({converted}) as total
  FROM transactions t
  {entries}
  {accounts}
  WHERE a.family_id = '{family_id}'
    AND t.kind NOT IN ({kinds})
    AND ae.excluded = false
    AND a.exclude_from_reports = false
    {pending}
    {tax}
    {scope_accounts}
    {scheduled}
  GROUP BY period, {classification}
)
SELECT
  classification,
  CAST(ABS(PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY total)) AS numeric) as median,
  ABS(AVG(total)) as avg
FROM period_totals
GROUP BY classification;",
            interval = self.interval.sql_literal(),
            entries = query.entries_join_sql("t"),
            accounts = query.accounts_join_sql(),
            family_id = self.family.id,
            kinds = query.budget_excluded_kinds_sql(),
            pending = query.pending_providers_sql("t"),
            tax = query.exclude_tax_advantaged_sql(),
            scope_accounts = query.include_finance_accounts_sql(),
            scheduled = query.excluding_scheduled_sql(),
        )
    }
}
