//! Port of Sure's `app/models/investment_flow_statement.rb`: the contributions and withdrawals of a
//! period, in the family currency.
//!
//! RSure is single-user, so the `user:` viewer branch is dropped; the family scope and the
//! `included_in_reports` semantics of the accounts stay as the caller's `FamilyScope` defines them.

use kernel::db::Db;
use kernel::money::Money;
use kernel::period::Period;
use rust_decimal::Decimal;

use crate::scope::{FamilyScope, not_pending_sql};
use crate::sql::quote;

const INVESTMENT_ACCOUNT_TYPES: &str = "'Investment', 'Crypto'";

/// The contributions and withdrawals of a period, and their difference.
#[derive(Debug, Clone, Copy)]
pub struct PeriodTotals {
    pub contributions: Money,
    pub withdrawals: Money,
    pub net_flow: Money,
}

#[derive(Debug, Clone)]
pub struct InvestmentFlowStatement {
    db: Db,
    family: FamilyScope,
}

impl InvestmentFlowStatement {
    pub fn new(db: Db, family: FamilyScope) -> Self {
        Self { db, family }
    }

    /// Contributions and withdrawals in the family currency. An entry in a currency with no stored
    /// rate on its date is left out of the sums, not counted at parity (see `kernel::fx::rate_sql`).
    pub async fn period_totals(&self, period: &Period) -> sqlx::Result<PeriodTotals> {
        let currency = &self.family.currency;
        let rate = kernel::fx::rate_sql("entries.currency", &quote(currency), "entries.date");
        let family_id = quote(&self.family.id.to_string());
        let sql = format!(
            "SELECT \
               COALESCE(ABS(SUM(CASE WHEN transactions.investment_activity_label = 'Contribution' THEN entries.amount * ({rate}) ELSE 0 END)), 0), \
               COALESCE(ABS(SUM(CASE WHEN transactions.investment_activity_label = 'Withdrawal' THEN entries.amount * ({rate}) ELSE 0 END)), 0) \
             FROM transactions \
             INNER JOIN entries ON entries.entryable_type = 'Transaction' AND entries.entryable_id = transactions.id \
             INNER JOIN accounts ON accounts.id = entries.account_id \
             WHERE accounts.family_id = {family_id} \
               AND accounts.status IN ('draft', 'active') \
               AND {not_pending} \
               AND entries.account_id IN (SELECT accounts.id FROM accounts WHERE accounts.family_id = {family_id}) \
               AND entries.date BETWEEN {start} AND {end} \
               AND transactions.investment_activity_label IN ('Contribution', 'Withdrawal') \
               AND (transactions.kind IN ('standard', 'investment_contribution') OR {matched})",
            not_pending = not_pending_sql("transactions"),
            start = quote(&period.start_date().to_string()),
            end = quote(&period.end_date().to_string()),
            matched = self.matched_investment_flows_sql(&family_id),
        );

        let (contributions, withdrawals): (Decimal, Decimal) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .fetch_one(&self.db)
                .await?;

        Ok(PeriodTotals {
            contributions: Money::new(contributions, currency),
            withdrawals: Money::new(withdrawals, currency),
            net_flow: Money::new(contributions - withdrawals, currency),
        })
    }

    /// A provider's contribution or withdrawal on an investment or crypto account, matched to a
    /// transfer whose other leg sits outside the investment and crypto accounts, counts once: the
    /// matched leg is a funds movement, so the kind filter alone would drop it. A movement between
    /// two investment or crypto accounts stays internal and is not counted.
    fn matched_investment_flows_sql(&self, family_id: &str) -> String {
        let contribution = self.matched_flow_sql(
            family_id,
            "Contribution",
            "inflow_transaction_id",
            "outflow_transaction_id",
        );
        let withdrawal = self.matched_flow_sql(
            family_id,
            "Withdrawal",
            "outflow_transaction_id",
            "inflow_transaction_id",
        );
        format!("({contribution} OR {withdrawal})")
    }

    fn matched_flow_sql(
        &self,
        family_id: &str,
        label: &str,
        leg: &str,
        counterpart: &str,
    ) -> String {
        format!(
            "(transactions.kind = 'funds_movement' \
               AND transactions.investment_activity_label = {label} \
               AND entries.account_id IN (SELECT accounts.id FROM accounts WHERE accounts.family_id = {family_id} AND accounts.accountable_type IN ({INVESTMENT_ACCOUNT_TYPES})) \
               AND transactions.id IN ( \
                 SELECT transfers.{leg} FROM transfers \
                 INNER JOIN transactions counterpart_transactions ON counterpart_transactions.id = transfers.{counterpart} \
                 INNER JOIN entries counterpart_entries \
                   ON counterpart_entries.entryable_type = 'Transaction' \
                   AND counterpart_entries.entryable_id = counterpart_transactions.id \
                 INNER JOIN accounts counterpart_accounts ON counterpart_accounts.id = counterpart_entries.account_id \
                 WHERE counterpart_accounts.family_id = {family_id} \
                   AND counterpart_accounts.accountable_type NOT IN ({INVESTMENT_ACCOUNT_TYPES})))",
            label = quote(label),
        )
    }
}
