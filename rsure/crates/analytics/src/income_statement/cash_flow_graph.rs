//! Port of Sure's `IncomeStatement::CashFlowGraph`: the Sankey for a period with the as-of date and
//! time zone it was read in. Aggregation stays in the Sankey builders, so no caller builds its own
//! financial totals.

use chrono::NaiveDate;
use kernel::period::Period;
use serde::Serialize;

use super::IncomeStatement;
use super::account_sankey::{self, AccountSankeyError};
use super::sankey::{self, PeriodDates, Sankey};

/// `group_by`: flows through one Cash Flow node by category (the default), or through each
/// account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Category,
    Account,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown group_by: {0}")]
pub struct UnknownGroupBy(pub String);

impl GroupBy {
    pub fn parse(value: &str) -> Result<Self, UnknownGroupBy> {
        match value {
            "category" => Ok(Self::Category),
            "account" => Ok(Self::Account),
            other => Err(UnknownGroupBy(other.to_string())),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CashFlowGraphError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    AccountSankey(#[from] AccountSankeyError),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CashFlowGraph {
    pub as_of: NaiveDate,
    pub time_zone: String,
    pub currency: String,
    pub period: PeriodDates,
    pub sankey: Sankey,
}

/// `IncomeStatement::CashFlowGraph.new(statement, period:, group_by:, as_of:, time_zone:).as_json`.
pub async fn build(
    statement: &IncomeStatement,
    period: &Period,
    group_by: GroupBy,
    as_of: NaiveDate,
    time_zone: &str,
) -> Result<CashFlowGraph, CashFlowGraphError> {
    let sankey = match group_by {
        GroupBy::Category => sankey::build(statement, period).await?,
        GroupBy::Account => account_sankey::build(statement, period).await?,
    };
    Ok(CashFlowGraph {
        as_of,
        time_zone: time_zone.to_string(),
        currency: statement.family().currency.clone(),
        period: PeriodDates::of(period),
        sankey,
    })
}
