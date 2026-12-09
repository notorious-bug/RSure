//! Verbatim port of `test/support/legacy_income_statement_totals.rb`: `IncomeStatement::Totals` as
//! it was on main before the `ScopedTransactionsQuery` refactor, with the same SQL (including its
//! exact-date exchange-rate join) and only the binds turned into literals. Delete with its oracle.
#![allow(dead_code)]

use analytics::scope::{FamilyScope, ScopedQuery, TransactionScope};
use analytics::sql::quote;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Read by column name: the combined and the transactions-only queries select in different orders.
#[derive(sqlx::FromRow)]
struct LegacyColumns {
    category_id: Option<Uuid>,
    parent_category_id: Option<Uuid>,
    classification: String,
    total: Option<Decimal>,
    transactions_count: i64,
    is_uncategorized_investment: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyTotalsRow {
    pub parent_category_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub classification: String,
    pub total: Option<Decimal>,
    pub transactions_count: i64,
    pub is_uncategorized_investment: bool,
}

const LEGACY_CLASSIFICATION: &str = "CASE WHEN at.kind IN ('investment_contribution', 'loan_payment') THEN 'expense' WHEN ae.amount < 0 THEN 'income' ELSE 'expense' END";

const LEGACY_CONVERTED: &str = "CASE WHEN at.kind IN ('investment_contribution', 'loan_payment') THEN ABS(ae.amount * COALESCE(er.rate, 1)) ELSE ae.amount * COALESCE(er.rate, 1) END";

/// `LegacyIncomeStatementTotals.new(family, transactions_scope:, date_range:, include_trades:,
/// included_account_ids:).call`.
pub async fn call(
    db: &Db,
    family: &FamilyScope,
    scope: &TransactionScope,
    include_trades: bool,
    included_account_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<LegacyTotalsRow>> {
    if included_account_ids.is_some_and(|ids| ids.is_empty()) {
        return Ok(Vec::new());
    }
    let query = ScopedQuery {
        family,
        account_ids: included_account_ids,
    };
    let sql = if include_trades {
        combined_query_sql(&query, scope)
    } else {
        transactions_only_query_sql(&query, scope)
    };
    let rows: Vec<LegacyColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(db)
        .await?;

    Ok(rows
        .into_iter()
        .map(|row| LegacyTotalsRow {
            parent_category_id: row.parent_category_id,
            category_id: row.category_id,
            classification: row.classification,
            total: row.total,
            transactions_count: row.transactions_count,
            is_uncategorized_investment: row.is_uncategorized_investment,
        })
        .collect())
}

fn legacy_rate_join(query: &ScopedQuery<'_>) -> String {
    format!(
        "LEFT JOIN exchange_rates er ON (er.date = ae.date AND er.from_currency = ae.currency AND er.to_currency = {})",
        quote(&query.family.currency)
    )
}

fn combined_query_sql(query: &ScopedQuery<'_>, scope: &TransactionScope) -> String {
    format!(
        "SELECT category_id, parent_category_id, classification, is_uncategorized_investment, \
           SUM(total) as total, SUM(entry_count)::bigint as transactions_count \
         FROM ( {} UNION ALL {} ) combined \
         GROUP BY category_id, parent_category_id, classification, is_uncategorized_investment;",
        transactions_subquery_sql(query, scope),
        trades_subquery_sql()
    )
}

fn transactions_only_query_sql(query: &ScopedQuery<'_>, scope: &TransactionScope) -> String {
    format!(
        "SELECT c.id as category_id, c.parent_id as parent_category_id, {LEGACY_CLASSIFICATION} as classification, \
           ABS(SUM({LEGACY_CONVERTED})) as total, COUNT(ae.id) as transactions_count, false as is_uncategorized_investment \
         FROM ({}) at \
         JOIN entries ae ON ae.entryable_id = at.id AND ae.entryable_type = 'Transaction' \
         JOIN accounts a ON a.id = ae.account_id \
         LEFT JOIN categories c ON c.id = at.category_id \
         {} \
         WHERE at.kind NOT IN ({}) \
           AND ae.excluded = false \
           AND a.family_id = {} \
           AND a.status IN ('draft', 'active') \
           AND a.exclude_from_reports = false \
           {} {} \
         GROUP BY c.id, c.parent_id, {LEGACY_CLASSIFICATION};",
        scope.to_sql(),
        legacy_rate_join(query),
        query.budget_excluded_kinds_sql(),
        quote(&query.family.id.to_string()),
        query.exclude_tax_advantaged_sql(),
        query.include_finance_accounts_sql(),
    )
}

fn transactions_subquery_sql(query: &ScopedQuery<'_>, scope: &TransactionScope) -> String {
    format!(
        "SELECT c.id as category_id, c.parent_id as parent_category_id, {LEGACY_CLASSIFICATION} as classification, \
           ABS(SUM({LEGACY_CONVERTED})) as total, COUNT(ae.id) as entry_count, false as is_uncategorized_investment \
         FROM ({}) at \
         JOIN entries ae ON ae.entryable_id = at.id AND ae.entryable_type = 'Transaction' \
         JOIN accounts a ON a.id = ae.account_id \
         LEFT JOIN categories c ON c.id = at.category_id \
         {} \
         WHERE at.kind NOT IN ({}) \
           AND (at.investment_activity_label IS NULL OR at.investment_activity_label NOT IN ('Transfer', 'Sweep In', 'Sweep Out', 'Exchange')) \
           AND ae.excluded = false \
           AND a.family_id = {} \
           AND a.status IN ('draft', 'active') \
           AND a.exclude_from_reports = false \
           {} {} \
         GROUP BY c.id, c.parent_id, {LEGACY_CLASSIFICATION}",
        scope.to_sql(),
        legacy_rate_join(query),
        query.budget_excluded_kinds_sql(),
        quote(&query.family.id.to_string()),
        query.exclude_tax_advantaged_sql(),
        query.include_finance_accounts_sql(),
    )
}

fn trades_subquery_sql() -> &'static str {
    "SELECT NULL as category_id, NULL as parent_category_id, NULL as classification, \
       NULL as total, NULL as entry_count, NULL as is_uncategorized_investment WHERE false"
}
