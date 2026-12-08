//! Oracle comparison against balances that Sure persisted: the calculators run over a copy of
//! Sure's data, and every day's components are compared with the `balances` rows.
//!
//! The `tools/parity` check for WS-12 runs this over each account of a family.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use sqlx::FromRow;
use uuid::Uuid;

use crate::cache::HoldingsSource;
use crate::calc::{BalanceData, CalcError, Strategy, calculate_forward_for, calculate_reverse_for};
use crate::facts::AccountFacts;

#[derive(Debug, Clone, PartialEq)]
pub enum Difference {
    /// The calculation yields a day that the database has no row for.
    Missing { date: NaiveDate },
    /// The database has a row for a day outside the calculated range.
    Extra { date: NaiveDate },
    /// A column differs.
    Column {
        date: NaiveDate,
        column: &'static str,
        calculated: Decimal,
        stored: Decimal,
    },
}

#[derive(Debug, FromRow)]
struct Stored {
    date: NaiveDate,
    balance: Decimal,
    cash_balance: Decimal,
    start_cash_balance: Decimal,
    start_non_cash_balance: Decimal,
    cash_inflows: Decimal,
    cash_outflows: Decimal,
    non_cash_inflows: Decimal,
    non_cash_outflows: Decimal,
    cash_adjustments: Decimal,
    non_cash_adjustments: Decimal,
    net_market_flows: Decimal,
    flows_factor: i32,
    end_balance: Decimal,
}

/// Calculates the account the way a sync would (backwards when linked, else forwards from the
/// opening anchor, over its whole history) and compares with the stored rows in its currency.
pub async fn compare_account(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
) -> Result<Vec<Difference>, CalcError> {
    let account = AccountFacts::load(db, account_id, today).await?;
    let strategy = if account.linked {
        Strategy::Reverse
    } else {
        Strategy::Forward
    };
    let calculation = match strategy {
        Strategy::Reverse => {
            calculate_reverse_for(db, &account, today, HoldingsSource::Table).await?
        }
        Strategy::Forward => {
            calculate_forward_for(db, &account, today, None, HoldingsSource::Table).await?
        }
    };
    let stored: Vec<Stored> = sqlx::query_as(
        "SELECT date, balance, cash_balance, start_cash_balance, start_non_cash_balance, \
           cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows, cash_adjustments, \
           non_cash_adjustments, net_market_flows, flows_factor, end_balance \
         FROM balances WHERE account_id = $1 AND currency = $2 ORDER BY date",
    )
    .bind(account_id)
    .bind(&account.currency)
    .fetch_all(db)
    .await?;
    Ok(diff(&calculation.balances, stored))
}

/// The ids of a family's accounts (every account when `family_id` is `None`), oldest first.
pub async fn account_ids(db: &Db, family_id: Option<Uuid>) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM accounts WHERE $1::uuid IS NULL OR family_id = $1 ORDER BY created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

fn diff(calculated: &[BalanceData], stored: Vec<Stored>) -> Vec<Difference> {
    let mut stored: BTreeMap<NaiveDate, Stored> = stored.into_iter().map(|s| (s.date, s)).collect();
    let mut differences = Vec::new();
    for day in calculated {
        let Some(row) = stored.remove(&day.date) else {
            differences.push(Difference::Missing { date: day.date });
            continue;
        };
        let mut check = |column: &'static str, calculated: Decimal, stored: Decimal| {
            if calculated != stored {
                differences.push(Difference::Column {
                    date: day.date,
                    column,
                    calculated,
                    stored,
                });
            }
        };
        check("balance", day.balance, row.balance);
        check("cash_balance", day.cash_balance, row.cash_balance);
        check(
            "start_cash_balance",
            day.start_cash_balance,
            row.start_cash_balance,
        );
        check(
            "start_non_cash_balance",
            day.start_non_cash_balance,
            row.start_non_cash_balance,
        );
        check("cash_inflows", day.cash_inflows, row.cash_inflows);
        check("cash_outflows", day.cash_outflows, row.cash_outflows);
        check(
            "non_cash_inflows",
            day.non_cash_inflows,
            row.non_cash_inflows,
        );
        check(
            "non_cash_outflows",
            day.non_cash_outflows,
            row.non_cash_outflows,
        );
        check(
            "cash_adjustments",
            day.cash_adjustments,
            row.cash_adjustments,
        );
        check(
            "non_cash_adjustments",
            day.non_cash_adjustments,
            row.non_cash_adjustments,
        );
        check(
            "net_market_flows",
            day.net_market_flows,
            row.net_market_flows,
        );
        check(
            "flows_factor",
            Decimal::from(day.flows_factor),
            Decimal::from(row.flows_factor),
        );
        check("end_balance", day.end_balance(), row.end_balance);
    }
    for date in stored.keys() {
        differences.push(Difference::Extra { date: *date });
    }
    differences
}
