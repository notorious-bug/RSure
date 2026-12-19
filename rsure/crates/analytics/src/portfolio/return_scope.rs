//! Port of `app/models/portfolio/return_scope.rb`: what return method an account's data can
//! support.
//!
//! The engine must not quote a figure the records do not justify: a manually valued account has no
//! record of what was paid in, so a money-weighted return over its flows would be a fabrication,
//! and an account with one day of history has no return at all. The scope is resolved before the
//! metrics rather than filtered afterwards.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::period::Period;
use uuid::Uuid;

use crate::portfolio::flow_classifier::FlowClassifier;

/// The entries the external-flow check reads: transactions, and trades that moved cash. A trade
/// with neither a quantity nor an amount records nothing paid in or out, whatever its label says.
const CASH_FLOW_ENTRY_SQL: &str = "(entries.entryable_type = 'Transaction' OR entries.amount <> 0)";

/// Only a trade that moved a quantity is a record of the position; a cash-only one counts when the
/// classifier calls it an external flow.
const QUANTITY_TRADES_JOIN: &str =
    "JOIN trades ON trades.id = entries.entryable_id AND trades.qty <> 0";

/// Which return an account supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnKind {
    /// The account records buys, sells, transfers or other external flows, so every method is
    /// available.
    TradeTracked,
    /// The account's value is asserted by valuations. Its change over time is a value return; its
    /// flows are unknown, so no money-weighted return.
    ValuationTracked,
    /// Fewer than two days of balance history in the period: no return exists.
    Insufficient,
}

/// One account's resolved inputs and the kind derived from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnScope {
    account_id: Uuid,
    active_until_date: Option<NaiveDate>,
    balance_days: i64,
    trades: bool,
    external_transactions: bool,
}

impl ReturnScope {
    /// The scope for one account.
    pub async fn load(
        db: &Db,
        account_id: Uuid,
        period: &Period,
        active_until_date: Option<NaiveDate>,
        today: NaiveDate,
    ) -> sqlx::Result<Self> {
        let cutoffs = active_until_date
            .map(|date| BTreeMap::from([(account_id, date)]))
            .unwrap_or_default();
        let mut all = Self::resolve_all(db, &[account_id], period, &cutoffs, today).await?;
        Ok(all.remove(&account_id).unwrap_or(Self {
            account_id,
            active_until_date,
            balance_days: 0,
            trades: false,
            external_transactions: false,
        }))
    }

    /// Eligibility for a set of accounts, keyed by account id, in a fixed number of round trips.
    /// Each account is its own classifier scope, so a transfer to a sibling account in the set is
    /// still an external flow from where the question is asked. `cutoffs` is
    /// `{ account_id => last day it contributes }`; every check reads an account's history only up
    /// to its own cut-off.
    pub async fn resolve_all(
        db: &Db,
        account_ids: &[Uuid],
        period: &Period,
        cutoffs: &BTreeMap<Uuid, NaiveDate>,
        today: NaiveDate,
    ) -> sqlx::Result<HashMap<Uuid, ReturnScope>> {
        if account_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let cutoff_json = cutoffs
            .iter()
            .map(|(id, date)| (id.to_string(), date.to_string()))
            .collect::<BTreeMap<_, _>>();
        let cutoff_json = serde_json::to_string(&cutoff_json).unwrap_or_else(|_| "{}".into());

        let days: HashMap<Uuid, i64> =
            Self::balance_days_by_account(db, account_ids, period, &cutoff_json).await?;
        let traded = Self::trade_account_ids(db, account_ids, period, &cutoff_json, today).await?;
        let external =
            Self::external_transaction_account_ids(db, account_ids, period, cutoffs, today).await?;

        Ok(account_ids
            .iter()
            .map(|id| {
                (
                    *id,
                    ReturnScope {
                        account_id: *id,
                        active_until_date: cutoffs.get(id).copied(),
                        // An account with no rows gets no GROUP BY row; zero means "holds nothing
                        // here, so it neither contributes nor withholds".
                        balance_days: days.get(id).copied().unwrap_or(0),
                        trades: traded.contains(id),
                        external_transactions: external.contains(id),
                    },
                )
            })
            .collect())
    }

    /// Balance rows are counted in each account's own currency.
    async fn balance_days_by_account(
        db: &Db,
        account_ids: &[Uuid],
        period: &Period,
        cutoff_json: &str,
    ) -> sqlx::Result<HashMap<Uuid, i64>> {
        let rows: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT balances.account_id, COUNT(*) FROM balances \
             JOIN accounts ON accounts.id = balances.account_id \
             WHERE balances.account_id = ANY($1) \
               AND balances.date BETWEEN $2 AND $3 \
               AND balances.currency = accounts.currency \
               AND ((CAST($4 AS jsonb) ->> balances.account_id::text) IS NULL \
                    OR balances.date <= (CAST($4 AS jsonb) ->> balances.account_id::text)::date) \
             GROUP BY balances.account_id",
        )
        .bind(account_ids)
        .bind(period.start_date())
        .bind(period.end_date())
        .bind(cutoff_json)
        .fetch_all(db)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// The accounts with a live trade that moved a quantity, up to the history end.
    async fn trade_account_ids(
        db: &Db,
        account_ids: &[Uuid],
        period: &Period,
        cutoff_json: &str,
        today: NaiveDate,
    ) -> sqlx::Result<HashSet<Uuid>> {
        let sql = format!(
            "SELECT DISTINCT entries.account_id FROM entries {QUANTITY_TRADES_JOIN} \
             WHERE entries.account_id = ANY($1) AND entries.entryable_type = 'Trade' \
               AND entries.excluded = false AND entries.date <= $2 \
               AND ((CAST($3 AS jsonb) ->> entries.account_id::text) IS NULL \
                    OR entries.date <= (CAST($3 AS jsonb) ->> entries.account_id::text)::date)"
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(account_ids)
            .bind(history_end_date(period, None, today))
            .bind(cutoff_json)
            .fetch_all(db)
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// One round trip, one fragment per account: each account is its own classifier scope. Each
    /// fragment carries its own account's history end.
    async fn external_transaction_account_ids(
        db: &Db,
        account_ids: &[Uuid],
        period: &Period,
        cutoffs: &BTreeMap<Uuid, NaiveDate>,
        today: NaiveDate,
    ) -> sqlx::Result<HashSet<Uuid>> {
        let fragments: Vec<String> = account_ids
            .iter()
            .map(|id| {
                let classifier = FlowClassifier::new([*id]);
                let end = history_end_date(period, cutoffs.get(id).copied(), today);
                format!(
                    "SELECT '{id}'::uuid AS account_id WHERE EXISTS ( \
                       SELECT 1 FROM entries {joins} \
                       WHERE entries.account_id = '{id}' \
                         AND {CASH_FLOW_ENTRY_SQL} \
                         AND entries.date <= '{end}' \
                         AND entries.excluded = false \
                         AND {case} IN ('external_inflow', 'external_outflow') \
                     )",
                    joins = classifier.sql_joins(),
                    case = classifier.sql_case(),
                )
            })
            .collect();
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(fragments.join(" UNION ALL ")))
            .fetch_all(db)
            .await?;
        Ok(ids.into_iter().collect())
    }

    pub fn account_id(&self) -> Uuid {
        self.account_id
    }

    pub fn active_until_date(&self) -> Option<NaiveDate> {
        self.active_until_date
    }

    /// Balance rows in the account's currency inside the period, up to its cut-off. A caller
    /// weighing several accounts tells one that holds nothing in the period (no rows) from one
    /// with a single day, which has no return.
    pub fn balance_days(&self) -> i64 {
        self.balance_days
    }

    pub fn kind(&self) -> ReturnKind {
        if self.balance_days < 2 {
            ReturnKind::Insufficient
        } else if self.trades || self.external_transactions {
            ReturnKind::TradeTracked
        } else {
            // Balances exist but no trade or transfer explains them: the value change is real and
            // reportable, the flows are not known.
            ReturnKind::ValuationTracked
        }
    }

    pub fn is_insufficient(&self) -> bool {
        self.kind() == ReturnKind::Insufficient
    }

    pub fn is_trade_tracked(&self) -> bool {
        self.kind() == ReturnKind::TradeTracked
    }

    pub fn is_valuation_tracked(&self) -> bool {
        self.kind() == ReturnKind::ValuationTracked
    }

    pub fn supports_time_weighted_return(&self) -> bool {
        !self.is_insufficient()
    }

    /// Only an account whose flows are known supports a money-weighted return.
    pub fn supports_money_weighted_return(&self) -> bool {
        self.is_trade_tracked()
    }

    /// The i18n key suffix the UI uses to label the figure, so a valuation-tracked account is never
    /// captioned "time-weighted return".
    pub fn return_label_key(&self) -> &'static str {
        if self.is_valuation_tracked() {
            "value_return"
        } else {
            "time_weighted_return"
        }
    }
}

/// The last day any tracking check reads: the period end, the account's cut-off when that comes
/// first, and today. A trade or deposit scheduled after today has not moved the balance.
pub(crate) fn history_end_date(
    period: &Period,
    cutoff: Option<NaiveDate>,
    today: NaiveDate,
) -> NaiveDate {
    [Some(period.end_date()), cutoff, Some(today)]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(today)
}
