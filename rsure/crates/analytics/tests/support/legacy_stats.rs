//! The pre-refactor IncomeStatement queries, kept as an oracle (Sure's
//! `test/support/legacy_income_statement_{family_stats,category_stats,daily_expense_totals}.rb`).
//! Each is the SQL as it was on main before the ScopedTransactionsQuery refactor, with its
//! `COALESCE(er.rate, 1)` join and its own scoping. Two Rust-side changes only: PERCENTILE_CONT
//! is cast to numeric so it decodes as a Decimal like the refactored query's, and the daily
//! query takes no date range, since its SQL never read one.
#![allow(dead_code)]

use analytics::income_statement::family_stats::Interval;
use analytics::scope::{BUDGET_EXCLUDED_KINDS, FamilyScope, TransactionScope, not_pending_sql};
use analytics::sql::{quote, text_list, uuid_list};
use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LegacyStatRow {
    pub classification: String,
    pub median: Option<Decimal>,
    pub avg: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LegacyCategoryStatRow {
    pub category_id: Option<Uuid>,
    pub classification: String,
    pub median: Option<Decimal>,
    pub avg: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LegacyDailyTotal {
    pub day: NaiveDate,
    pub total: Decimal,
}

/// The accounts-scoping and tax-advantaged fragments the legacy queries share.
fn exclude_tax_advantaged_sql(family: &FamilyScope) -> String {
    if family.tax_advantaged_account_ids.is_empty() {
        String::new()
    } else {
        format!(
            "AND a.id NOT IN ({})",
            uuid_list(&family.tax_advantaged_account_ids)
        )
    }
}

fn scope_to_account_ids_sql(account_ids: Option<&[Uuid]>) -> String {
    match account_ids {
        None => String::new(),
        Some(ids) => format!("AND a.id IN ({})", uuid_list(ids)),
    }
}

fn budget_excluded_kinds_sql() -> String {
    text_list(&BUDGET_EXCLUDED_KINDS)
}

const LEGACY_CLASSIFICATION: &str = "CASE WHEN t.kind IN ('investment_contribution', 'loan_payment') THEN 'expense' WHEN ae.amount < 0 THEN 'income' ELSE 'expense' END";
const LEGACY_TOTAL: &str = "SUM(CASE WHEN t.kind IN ('investment_contribution', 'loan_payment') THEN ABS(ae.amount * COALESCE(er.rate, 1)) ELSE ae.amount * COALESCE(er.rate, 1) END)";

pub async fn legacy_family_stats(
    db: &Db,
    family: &FamilyScope,
    interval: Interval,
    account_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<LegacyStatRow>> {
    if account_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    let sql = format!(
        "WITH period_totals AS (
          SELECT
            date_trunc({interval}, ae.date) as period,
            {LEGACY_CLASSIFICATION} as classification,
            {LEGACY_TOTAL} as total
          FROM transactions t
          JOIN entries ae ON ae.entryable_id = t.id AND ae.entryable_type = 'Transaction'
          JOIN accounts a ON a.id = ae.account_id
          LEFT JOIN exchange_rates er ON (
            er.date = ae.date AND
            er.from_currency = ae.currency AND
            er.to_currency = {currency}
          )
          WHERE a.family_id = '{family_id}'
            AND t.kind NOT IN ({kinds})
            AND ae.excluded = false
            AND a.exclude_from_reports = false
            AND {pending}
            {tax}
            {accounts}
          GROUP BY period, {LEGACY_CLASSIFICATION}
        )
        SELECT
          classification,
          CAST(ABS(PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY total)) AS numeric) as median,
          ABS(AVG(total)) as avg
        FROM period_totals
        GROUP BY classification;",
        interval = interval.sql_literal(),
        currency = quote(&family.currency),
        family_id = family.id,
        kinds = budget_excluded_kinds_sql(),
        pending = not_pending_sql("t"),
        tax = exclude_tax_advantaged_sql(family),
        accounts = scope_to_account_ids_sql(account_ids),
    );
    sqlx::query_as::<_, LegacyStatRow>(sqlx::AssertSqlSafe(sql))
        .fetch_all(db)
        .await
}

pub async fn legacy_category_stats(
    db: &Db,
    family: &FamilyScope,
    interval: Interval,
    account_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<LegacyCategoryStatRow>> {
    if account_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    let unit = interval.sql_literal();
    let today = family.today;
    let sql = format!(
        "WITH period_totals AS (
          SELECT
            c.id as category_id,
            date_trunc({unit}, ae.date) as period,
            {LEGACY_CLASSIFICATION} as classification,
            {LEGACY_TOTAL} as total
          FROM transactions t
          JOIN entries ae ON ae.entryable_id = t.id AND ae.entryable_type = 'Transaction'
          JOIN accounts a ON a.id = ae.account_id
          LEFT JOIN categories c ON c.id = t.category_id
          LEFT JOIN exchange_rates er ON (
            er.date = ae.date AND
            er.from_currency = ae.currency AND
            er.to_currency = {currency}
          )
          WHERE a.family_id = '{family_id}'
            AND t.kind NOT IN ({kinds})
            AND ae.excluded = false
            AND a.exclude_from_reports = false
            AND {pending}
            {tax}
            {accounts}
          GROUP BY c.id, period, {LEGACY_CLASSIFICATION}
        ),
        bounds AS (
          SELECT COALESCE(MAX(period), date_trunc({unit}, CAST('{today}' AS date)) - CAST('1 ' || {unit} AS interval)) AS last_p
          FROM period_totals WHERE period < date_trunc({unit}, CAST('{today}' AS date))
        ),
        windowed AS (
          SELECT period_totals.*, GREATEST(MAX(period) OVER (PARTITION BY category_id, classification), (SELECT last_p FROM bounds)) AS end_p
          FROM period_totals
        )
        SELECT
          category_id,
          classification,
          CAST(ABS(PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY total)) AS numeric) as median,
          ABS(COALESCE(SUM(total) FILTER (WHERE period > end_p - CAST('12 ' || {unit} AS interval)), 0) / (
            SELECT COUNT(*) FROM generate_series(GREATEST(MIN(period), MAX(end_p) - CAST('11 ' || {unit} AS interval)),
              MAX(end_p), CAST('1 ' || {unit} AS interval))
          )) as avg
        FROM windowed
        GROUP BY category_id, classification;",
        currency = quote(&family.currency),
        family_id = family.id,
        kinds = budget_excluded_kinds_sql(),
        pending = not_pending_sql("t"),
        tax = exclude_tax_advantaged_sql(family),
        accounts = scope_to_account_ids_sql(account_ids),
    );
    sqlx::query_as::<_, LegacyCategoryStatRow>(sqlx::AssertSqlSafe(sql))
        .fetch_all(db)
        .await
}

pub async fn legacy_daily_expense_totals(
    db: &Db,
    family: &FamilyScope,
    transactions: &TransactionScope,
    included_account_ids: Option<&[Uuid]>,
) -> sqlx::Result<Vec<LegacyDailyTotal>> {
    if included_account_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    let include_accounts = match included_account_ids {
        None => String::new(),
        Some(ids) => format!("AND a.id IN ({})", uuid_list(ids)),
    };
    const DAILY_CLASSIFICATION: &str = "CASE WHEN at.kind IN ('investment_contribution', 'loan_payment') THEN 'expense' WHEN ae.amount < 0 THEN 'income' ELSE 'expense' END";
    let sql = format!(
        "SELECT day, total FROM (
          SELECT
            ae.date as day,
            {DAILY_CLASSIFICATION} as classification,
            ABS(SUM(CASE WHEN at.kind IN ('investment_contribution', 'loan_payment') THEN ABS(ae.amount * COALESCE(er.rate, 1)) ELSE ae.amount * COALESCE(er.rate, 1) END)) as total
          FROM ({scope}) at
          JOIN entries ae ON ae.entryable_id = at.id AND ae.entryable_type = 'Transaction'
          JOIN accounts a ON a.id = ae.account_id
          LEFT JOIN exchange_rates er ON (
            er.date = ae.date AND
            er.from_currency = ae.currency AND
            er.to_currency = {currency}
          )
          WHERE at.kind NOT IN ({kinds})
            AND (
              at.investment_activity_label IS NULL
              OR at.investment_activity_label NOT IN ('Transfer', 'Sweep In', 'Sweep Out', 'Exchange')
            )
            AND ae.excluded = false
            AND a.family_id = '{family_id}'
            AND a.status IN ('draft', 'active')
            AND a.exclude_from_reports = false
            {tax}
            {include_accounts}
          GROUP BY ae.date, {DAILY_CLASSIFICATION}
        ) daily
        WHERE classification = 'expense'
        ORDER BY day",
        scope = transactions.to_sql(),
        currency = quote(&family.currency),
        family_id = family.id,
        kinds = budget_excluded_kinds_sql(),
        tax = exclude_tax_advantaged_sql(family),
    );
    sqlx::query_as::<_, LegacyDailyTotal>(sqlx::AssertSqlSafe(sql))
        .fetch_all(db)
        .await
}
