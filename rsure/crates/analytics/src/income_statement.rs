//! Port of Sure's `IncomeStatement`: how much came in and went out of a family's accounts.
//!
//! One `IncomeStatement` is a request-scoped reporting snapshot, like Sure's. Sure's Rails
//! cache keys are not ported (report caching is out of scope); results are computed from the
//! tables on each call.

pub mod account_sankey;
pub mod cash_flow;
pub mod cash_flow_graph;
pub mod category_netting;
pub mod category_stats;
pub mod daily_expense_totals;
pub mod expense_category_filter;
pub mod family_stats;
pub mod net_by_category;
pub mod sankey;
pub mod spending_comparison;
pub mod stats;
pub mod totals;

use kernel::db::Db;
use uuid::Uuid;

use crate::scope::{FamilyScope, ScopedQuery};

#[derive(Clone)]
pub struct IncomeStatement {
    pub(crate) db: Db,
    pub(crate) family: FamilyScope,
    /// `accounts:` in Sure: overrides the account scope entirely (a personal budget's "owned
    /// accounts only" view). `None` counts every family account. RSure has one user, so there
    /// is no `user.finance_accounts` to infer it from.
    pub(crate) accounts: Option<Vec<Uuid>>,
}

impl IncomeStatement {
    pub fn new(db: Db, family: FamilyScope, accounts: Option<Vec<Uuid>>) -> Self {
        Self {
            db,
            family,
            accounts,
        }
    }

    pub fn family(&self) -> &FamilyScope {
        &self.family
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// `IncomeStatement#included_account_ids`: the accounts these reports count; `None` means
    /// every family account.
    pub fn included_account_ids(&self) -> Option<&[Uuid]> {
        self.accounts.as_deref()
    }

    /// The SQL fragments of `ScopedTransactionsQuery`, bound to this statement's family and
    /// accounts.
    pub fn scoped_query(&self) -> ScopedQuery<'_> {
        ScopedQuery {
            family: &self.family,
            account_ids: self.accounts.as_deref(),
        }
    }
}
