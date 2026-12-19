//! `InvestmentStatement::HistoricalScope`: the account scope behind the statement's chart series
//! and returns.
//!
//! Unlike the statement's `investment_accounts` (visible accounts only), this scope is
//! *historical*: it also includes disabled accounts, exactly the way net worth is charted
//! (`BalanceSheet::HistoricalAccountScope`). Closing a broker must not retroactively erase its
//! history from the portfolio chart. The trade-off is a documented divergence: the last point of
//! a series is the historical portfolio value, while `portfolio_value` is the live one.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use engine_balances::balance_sheet::{active_until_dates, historical_accounts};
use kernel::db::Db;
use uuid::Uuid;

/// `HistoricalScope::INVESTMENT_ACCOUNTABLE_TYPES`.
pub const INVESTMENT_ACCOUNTABLE_TYPES: [&str; 2] = ["Investment", "Crypto"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricalScope {
    account_ids: Vec<Uuid>,
    active_until_dates: BTreeMap<Uuid, NaiveDate>,
}

impl HistoricalScope {
    /// The family's investment and crypto accounts that are active, draft or disabled and counted
    /// in reports. `account_ids` narrows the scope to those accounts; None keeps every one.
    pub async fn load(
        db: &Db,
        family_id: Uuid,
        account_ids: Option<&[Uuid]>,
    ) -> sqlx::Result<Self> {
        let accounts: Vec<_> = historical_accounts(db, family_id, None)
            .await?
            .into_iter()
            .filter(|account| {
                INVESTMENT_ACCOUNTABLE_TYPES.contains(&account.accountable_type.as_str())
            })
            .filter(|account| account_ids.is_none_or(|ids| ids.contains(&account.id)))
            .collect();
        let refs: Vec<_> = accounts.iter().collect();
        Ok(Self {
            account_ids: accounts.iter().map(|account| account.id).collect(),
            active_until_dates: active_until_dates(&refs),
        })
    }

    pub fn account_ids(&self) -> &[Uuid] {
        &self.account_ids
    }

    /// The last date each disabled account still contributes to a series: the cut-off net worth
    /// uses, so a closed broker drops out of the chart on the day it was disabled.
    pub fn active_until_dates(&self) -> &BTreeMap<Uuid, NaiveDate> {
        &self.active_until_dates
    }
}
