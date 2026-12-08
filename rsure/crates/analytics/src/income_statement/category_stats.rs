//! Port of `IncomeStatement::CategoryStats`: the median and average of each category's totals per
//! period, where the average runs over the category's own window of at most 12 periods.

use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::family_stats::Interval;
use crate::scope::{FamilyScope, ScopedQuery};

/// One category's median and average for a classification. `category_id` is `None` for
/// uncategorized spending.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CategoryStatRow {
    pub category_id: Option<Uuid>,
    pub classification: String,
    pub median: Option<Decimal>,
    pub avg: Option<Decimal>,
}

#[derive(Debug, Clone)]
pub struct CategoryStats<'a> {
    family: &'a FamilyScope,
    interval: Interval,
    account_ids: Option<&'a [Uuid]>,
}

impl<'a> CategoryStats<'a> {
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

    pub async fn call(&self, db: &Db) -> sqlx::Result<Vec<CategoryStatRow>> {
        if self.account_ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, CategoryStatRow>(sqlx::AssertSqlSafe(self.query_sql()))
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
        let unit = self.interval.sql_literal();
        format!(
            "WITH period_totals AS (
  SELECT
    c.id as category_id,
    date_trunc({unit}, ae.date) as period,
    {classification} as classification,
    SUM({converted}) as total
  FROM transactions t
  {entries}
  {accounts}
  LEFT JOIN categories c ON c.id = t.category_id
  WHERE a.family_id = '{family_id}'
    AND t.kind NOT IN ({kinds})
    AND ae.excluded = false
    AND a.exclude_from_reports = false
    {pending}
    {tax}
    {scope_accounts}
    {scheduled}
  GROUP BY c.id, period, {classification}
),
bounds AS (
  SELECT COALESCE(MAX(period), date_trunc({unit}, CAST('{today}' AS date)) - CAST('1 ' || {unit} AS interval)) AS last_p
  FROM period_totals WHERE period < date_trunc({unit}, CAST('{today}' AS date)) AND total IS NOT NULL
),
-- A NULL total is a period whose only rows have no exchange rate (see converted_amount_sql). It
-- has no measurable spending, so it neither starts, ends nor counts toward a category's run of
-- periods. start_p: the category's first period with measurable spending. end_p: its latest one,
-- or the latest past period in scope.
windowed AS (
  SELECT period_totals.*,
    MIN(period) FILTER (WHERE total IS NOT NULL) OVER (PARTITION BY category_id, classification) AS start_p,
    GREATEST(MAX(period) FILTER (WHERE total IS NOT NULL) OVER (PARTITION BY category_id, classification), (SELECT last_p FROM bounds)) AS end_p
  FROM period_totals
)
SELECT
  category_id,
  classification,
  CAST(ABS(PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY total)) AS numeric) as median,
  -- Average over every period from start_p to end_p, at most 12 periods, so periods without
  -- spending count as zero. The unfinished current period counts only once it has spending.
  -- Periods with nothing convertible are left out of the count, and a category with no
  -- measurable period has no average.
  CASE WHEN MAX(start_p) IS NOT NULL THEN
    ABS(COALESCE(SUM(total) FILTER (WHERE period > end_p - CAST('12 ' || {unit} AS interval)), 0) / NULLIF((
      SELECT COUNT(*) FROM generate_series(GREATEST(MAX(start_p), MAX(end_p) - CAST('11 ' || {unit} AS interval)),
        MAX(end_p), CAST('1 ' || {unit} AS interval))
    ) - COUNT(*) FILTER (
      WHERE total IS NULL AND period > start_p AND period <= end_p
        AND period > end_p - CAST('12 ' || {unit} AS interval)
    ), 0))
  END as avg
FROM windowed
GROUP BY category_id, classification;",
            entries = query.entries_join_sql("t"),
            accounts = query.accounts_join_sql(),
            family_id = self.family.id,
            kinds = query.budget_excluded_kinds_sql(),
            pending = query.pending_providers_sql("t"),
            tax = query.exclude_tax_advantaged_sql(),
            scope_accounts = query.include_finance_accounts_sql(),
            scheduled = query.excluding_scheduled_sql(),
            today = self.family.today,
        )
    }
}
