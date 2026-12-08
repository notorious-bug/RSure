//! Port of Sure's `InvestmentStatement::Totals`: the contributions, withdrawals, trades and
//! investment income of a set of accounts over a date range, in the family currency.
//!
//! The SQL is Sure's, with the binds inlined. Every amount converts at the entry's own date through
//! `kernel::fx::rate_sql`; an entry with no rate at all is left out of its sum, as in Sure.

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::portfolio::flow_classifier::{
    FlowClassifier, LabelRule, TRANSFER_KINDS, TRANSFER_LABEL,
};
use crate::scope::not_pending_sql;
use crate::sql::{quote, text_list, uuid_list};

/// `Transaction` kinds a liability payment carries (`Transfer.kind_for_account`).
const LIABILITY_PAYMENT_KINDS: [&str; 2] = ["cc_payment", "loan_payment"];

/// The sums of one period in the family currency, before they become `Money`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TotalsSums {
    pub contributions: Decimal,
    pub withdrawals: Decimal,
    pub buys: Decimal,
    pub sells: Decimal,
    pub dividends: Decimal,
    pub interest: Decimal,
    pub trades_count: i64,
}

/// `InvestmentStatement::Totals`.
///
/// `settlement_account_ids` are the accounts among `account_ids` that a broker settles trades on
/// but that the user may also run as a current account (see `totals_account_ids`); they decide
/// which liability payments [`Totals::recorded_flow_sql`] leaves out.
pub(crate) struct Totals<'a> {
    db: &'a Db,
    target_currency: &'a str,
    account_ids: &'a [Uuid],
    settlement_account_ids: Vec<Uuid>,
    start: NaiveDate,
    end: NaiveDate,
}

impl<'a> Totals<'a> {
    pub(crate) fn new(
        db: &'a Db,
        target_currency: &'a str,
        account_ids: &'a [Uuid],
        settlement_account_ids: &[Uuid],
        start: NaiveDate,
        end: NaiveDate,
    ) -> Self {
        let settlement_account_ids = settlement_account_ids
            .iter()
            .copied()
            .filter(|id| account_ids.contains(id))
            .collect();
        Self {
            db,
            target_currency,
            account_ids,
            settlement_account_ids,
            start,
            end,
        }
    }

    /// `Totals#call`. Zero everywhere when the statement counts no accounts.
    pub(crate) async fn call(&self) -> sqlx::Result<TotalsSums> {
        if self.account_ids.is_empty() {
            return Ok(TotalsSums::default());
        }
        let classifier = FlowClassifier::new(self.account_ids.iter().copied());
        let (contributions, withdrawals, buys, sells, dividends, interest, trades_count): (
            Decimal,
            Decimal,
            Decimal,
            Decimal,
            Decimal,
            Decimal,
            i64,
        ) = sqlx::query_as(sqlx::AssertSqlSafe(self.aggregation_sql(&classifier)))
            .fetch_one(self.db)
            .await?;
        Ok(TotalsSums {
            contributions,
            withdrawals,
            buys,
            sells,
            dividends,
            interest,
            trades_count,
        })
    }

    /// Contributions and withdrawals are money that entered or left the accounts in scope:
    /// deposits, withdrawals, and transfers or journalled positions whose other leg is outside the
    /// scope. The flow classifier decides that. A buy or a sale is internal to the account, so it
    /// is not money added or taken out.
    ///
    /// The card counts a flow only when the row says it is one (see [`Totals::recorded_flow_sql`]).
    /// Buys (qty > 0) and sells (qty < 0) are summed under their own names. Investment income
    /// (dividends, interest) is aggregated by activity label, from the trade or from the transaction
    /// that carries it, and is summed signed then negated, so a charge labelled as income reduces it.
    ///
    /// The buy and sell sums exclude income labels so no row is counted both as income and as a
    /// trade. A row in a currency with no rate at all drops out of every sum.
    fn aggregation_sql(&self, classifier: &FlowClassifier) -> String {
        let rate = kernel::fx::rate_sql(
            "entries.currency",
            &quote(self.target_currency),
            "entries.date",
        );
        let recorded = self.recorded_flow_sql();
        let flow_class = format!("({})", classifier.sql_case());
        let label =
            "COALESCE(trades.investment_activity_label, transactions.investment_activity_label)";
        let income = "COALESCE(trades.investment_activity_label, '') IN ('Dividend', 'Interest')";
        format!(
            "SELECT \
               COALESCE(SUM(CASE WHEN flow.flow_class = 'external_inflow' THEN ABS(entries.amount * fx.rate) ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN flow.flow_class = 'external_outflow' THEN ABS(entries.amount * fx.rate) ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN trades.qty > 0 AND NOT {income} THEN ABS(entries.amount * fx.rate) ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN trades.qty < 0 AND NOT {income} THEN ABS(entries.amount * fx.rate) ELSE 0 END), 0), \
               COALESCE(-SUM(CASE WHEN {label} = 'Dividend' THEN entries.amount * fx.rate ELSE 0 END), 0), \
               COALESCE(-SUM(CASE WHEN {label} = 'Interest' THEN entries.amount * fx.rate ELSE 0 END), 0), \
               COUNT(trades.id) \
             FROM entries \
             {joins} \
             CROSS JOIN LATERAL ( \
               SELECT {rate} AS rate \
               OFFSET 0 \
             ) fx \
             LEFT JOIN LATERAL ( \
               SELECT {flow_class} AS flow_class \
               WHERE {recorded} \
               OFFSET 0 \
             ) flow ON true \
             WHERE entries.account_id IN ({accounts}) \
               AND entries.date BETWEEN {start} AND {end} \
               AND entries.excluded = false \
               AND ( \
                 entries.entryable_type = 'Trade' \
                 OR ( \
                   entries.entryable_type = 'Transaction' \
                   AND (transactions.investment_activity_label IN ('Dividend', 'Interest') OR {recorded}) \
                   AND {not_pending} \
                 ) \
               )",
            joins = classifier.sql_joins(),
            accounts = uuid_list(self.account_ids),
            start = quote(&self.start.to_string()),
            end = quote(&self.end.to_string()),
            not_pending = not_pending_sql("transactions"),
        )
    }

    /// The rows that record a movement of money in or out: a Trade or a Transaction labelled
    /// Contribution, Withdrawal or Transfer, a Transaction of a transfer kind, or a leg of a
    /// confirmed transfer whose other leg is outside the scope. Any other cash row is left out,
    /// even though the classifier would give it a direction by its sign.
    ///
    /// On a settlement account a credit card or loan payment is not counted, unless it carries one
    /// of the labels above: that account is often the user's current account, where such a payment
    /// is spending, not money taken out of the broker.
    fn recorded_flow_sql(&self) -> String {
        let mut labels = FlowClassifier::labels_for(LabelRule::External);
        labels.push(TRANSFER_LABEL);
        format!(
            "(\
               COALESCE(trades.investment_activity_label, transactions.investment_activity_label) IN ({labels}) \
               OR ( \
                 ( \
                   transactions.kind IN ({transfer_kinds}) \
                   OR (flow_transfers.inflow_transaction_id IS NOT NULL AND flow_counterpart_entries.account_id IS NULL) \
                 ) \
                 {settlement_exclusion} \
               ) \
             )",
            labels = text_list(&labels),
            transfer_kinds = text_list(&TRANSFER_KINDS),
            settlement_exclusion = self.settlement_payment_exclusion_sql(),
        )
    }

    fn settlement_payment_exclusion_sql(&self) -> String {
        if self.settlement_account_ids.is_empty() {
            return String::new();
        }
        format!(
            "AND NOT (entries.account_id = ANY(ARRAY[{ids}]::uuid[]) AND transactions.kind IN ({kinds}))",
            ids = uuid_list(&self.settlement_account_ids),
            kinds = text_list(&LIABILITY_PAYMENT_KINDS),
        )
    }
}
