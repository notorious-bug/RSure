//! Port of Sure's `IncomeStatement::Totals`: the per-category, per-classification sums of a
//! transactions scope, in the family currency. The SQL is Sure's, with the binds inlined.
//!
//! The rows keep Sure's NULL semantics: a group whose entries had no exchange rate to the family
//! currency has a NULL total, which is reported as `any_converted: false` with a zero total, so a
//! missing rate is never read as a recorded zero.

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::FromRow;
use uuid::Uuid;

use crate::scope::{ScopedQuery, TransactionScope};

#[derive(Debug, Clone, PartialEq)]
pub struct TotalsRow {
    pub parent_category_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub classification: String,
    /// Zero when `any_converted` is false; see the module docs.
    pub total: Decimal,
    pub transactions_count: i64,
    pub any_converted: bool,
    pub is_uncategorized_investment: bool,
    /// The first day of the entry's month, when the rows are grouped by month.
    pub month: Option<NaiveDate>,
}

#[derive(FromRow)]
struct Row {
    category_id: Option<Uuid>,
    parent_category_id: Option<Uuid>,
    classification: String,
    total: Option<Decimal>,
    transactions_count: i64,
    is_uncategorized_investment: bool,
    /// Only the monthly query selects it.
    #[sqlx(default)]
    month: Option<NaiveDate>,
}

impl From<Row> for TotalsRow {
    fn from(row: Row) -> Self {
        Self {
            parent_category_id: row.parent_category_id,
            category_id: row.category_id,
            classification: row.classification,
            any_converted: row.total.is_some(),
            total: row.total.unwrap_or_default(),
            transactions_count: row.transactions_count,
            is_uncategorized_investment: row.is_uncategorized_investment,
            month: row.month,
        }
    }
}

/// `IncomeStatement::Totals`. It has no date range: Sure's date range only validates the call,
/// and the period is already part of the transactions scope.
pub struct Totals<'a> {
    query: ScopedQuery<'a>,
    scope: TransactionScope,
    include_trades: bool,
    group_by_month: bool,
}

impl<'a> Totals<'a> {
    pub fn new(query: ScopedQuery<'a>, scope: TransactionScope) -> Self {
        Self {
            query,
            scope,
            include_trades: true,
            group_by_month: false,
        }
    }

    /// Sure's `include_trades: false`: the transactions-only query, without the investment
    /// activity filter.
    pub fn transactions_only(mut self) -> Self {
        self.include_trades = false;
        self
    }

    /// Sure's `group_by_month: true`: adds the `month` dimension.
    pub fn group_by_month(mut self) -> Self {
        self.group_by_month = true;
        self
    }

    /// `Totals#call`. Empty when the statement counts no accounts.
    pub async fn call(&self, db: &Db) -> sqlx::Result<Vec<TotalsRow>> {
        if self.query.account_ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        let sql = if self.include_trades {
            self.combined_sql()
        } else {
            self.transactions_only_sql()
        };
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(db)
            .await?;
        Ok(rows.into_iter().map(TotalsRow::from).collect())
    }

    /// `Totals#reportable_transactions`: the ids of the reportable transactions that are not
    /// investment activity.
    pub async fn reportable_transaction_ids(&self, db: &Db) -> sqlx::Result<Vec<Uuid>> {
        let sql = format!(
            "SELECT DISTINCT at.id FROM ({}) at {} {} WHERE {} AND ({}) != 'investment'",
            self.scope.to_sql(),
            self.query.entries_join_sql("at"),
            self.query.accounts_join_sql(),
            self.query.reportable_conditions_sql("at", true),
            self.query.classification_sql("at"),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(db)
            .await
    }

    fn combined_sql(&self) -> String {
        let (month_select, month_group) = if self.group_by_month {
            ("month,", ", month")
        } else {
            ("", "")
        };
        format!(
            "SELECT category_id, parent_category_id, classification, is_uncategorized_investment, \
               {month_select} SUM(total) as total, SUM(entry_count)::bigint as transactions_count \
             FROM ( {} UNION ALL {} ) combined \
             GROUP BY category_id, parent_category_id, classification, is_uncategorized_investment{month_group}",
            self.transactions_subquery_sql(),
            self.trades_subquery_sql(),
        )
    }

    fn transactions_only_sql(&self) -> String {
        format!(
            "SELECT c.id as category_id, c.parent_id as parent_category_id, {cls} as classification, \
               ABS(SUM({conv})) as total, COUNT(ae.id)::bigint as transactions_count, \
               false as is_uncategorized_investment \
             FROM ({scope}) at {entries} {accounts} \
             LEFT JOIN categories c ON c.id = at.category_id \
             WHERE {reportable} \
             GROUP BY c.id, c.parent_id, {cls}",
            cls = self.query.classification_sql("at"),
            conv = self.query.converted_amount_sql("at"),
            scope = self.scope.to_sql(),
            entries = self.query.entries_join_sql("at"),
            accounts = self.query.accounts_join_sql(),
            reportable = self.query.reportable_conditions_sql("at", false),
        )
    }

    fn transactions_subquery_sql(&self) -> String {
        let (month_select, month_group) = if self.group_by_month {
            (
                ", date_trunc('month', ae.date)::date as month",
                ", date_trunc('month', ae.date)::date",
            )
        } else {
            ("", "")
        };
        format!(
            "SELECT c.id as category_id, c.parent_id as parent_category_id, {cls} as classification, \
               ABS(SUM({conv})) as total, COUNT(ae.id) as entry_count, \
               false as is_uncategorized_investment{month_select} \
             FROM ({scope}) at {entries} {accounts} \
             LEFT JOIN categories c ON c.id = at.category_id \
             WHERE {reportable} \
             GROUP BY c.id, c.parent_id, {cls}{month_group}",
            cls = self.query.classification_sql("at"),
            conv = self.query.converted_amount_sql("at"),
            scope = self.scope.to_sql(),
            entries = self.query.entries_join_sql("at"),
            accounts = self.query.accounts_join_sql(),
            reportable = self.query.reportable_conditions_sql("at", true),
        )
    }

    /// Trades are excluded from income and expense: they rebalance a portfolio, and their
    /// contributions and withdrawals are transactions with activity labels. The branch yields no
    /// rows; it keeps the union's column list.
    fn trades_subquery_sql(&self) -> &'static str {
        if self.group_by_month {
            "SELECT NULL as category_id, NULL as parent_category_id, NULL as classification, \
               NULL as total, NULL as entry_count, NULL as is_uncategorized_investment, \
               NULL::date as month WHERE false"
        } else {
            "SELECT NULL as category_id, NULL as parent_category_id, NULL as classification, \
               NULL as total, NULL as entry_count, NULL as is_uncategorized_investment \
             WHERE false"
        }
    }
}
