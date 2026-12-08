//! Port of `InvestmentStatement#holdings_table_rows`: every security as one row, with its positions
//! across accounts, its return over the positions whose cost basis is known, its day change and the
//! sort order.

use std::cmp::Ordering;
use std::collections::HashSet;

use kernel::money::{Money, round};
use kernel::period::Trend;
use rust_decimal::Decimal;

use crate::investment_statement::{HeldSecurity, InvestmentStatement};

/// The sort keys `holdings_table_rows` accepts. Anything else falls back to `Value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldingsSort {
    Value,
    Weight,
    Return,
    DayChange,
    Name,
}

/// The sort direction. Anything other than `asc` is `Desc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// `HoldingsTableRow`: one security rolled up across the accounts that hold it, in the family currency.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingsTableRow {
    pub security: HeldSecurity,
    /// The number of positions (holding rows) the row rolls up.
    pub position_count: usize,
    pub accounts_count: usize,
    pub qty: Decimal,
    pub avg_cost: Option<Money>,
    pub amount: Money,
    /// A percentage, rounded to two places.
    pub weight: Decimal,
    pub unrealized: Option<Trend<Money>>,
    pub day_change: Option<Trend<Money>>,
    /// The positions the day change sums. The row's value sums every position.
    pub day_change_positions: usize,
    pub missing_cost_basis: bool,
}

impl HoldingsTableRow {
    pub fn ticker(&self) -> &str {
        &self.security.ticker
    }

    pub fn name(&self) -> &str {
        self.security.display_name()
    }

    pub fn amount_money(&self) -> Money {
        self.amount
    }

    /// The day change covers only some of the positions.
    pub fn day_change_partial(&self) -> bool {
        self.day_change.is_some() && self.day_change_positions < self.position_count
    }
}

/// `InvestmentStatement.holdings_sort(sort, dir)`: the sort and direction the table applies.
pub fn holdings_sort(sort: &str, dir: &str) -> (HoldingsSort, SortDirection) {
    let key = match sort {
        "weight" => HoldingsSort::Weight,
        "return" => HoldingsSort::Return,
        "day_change" => HoldingsSort::DayChange,
        "name" => HoldingsSort::Name,
        _ => HoldingsSort::Value,
    };
    let direction = if dir == "asc" {
        SortDirection::Asc
    } else {
        SortDirection::Desc
    };
    (key, direction)
}

impl InvestmentStatement {
    /// `holdings_table_rows(sort:, dir:)`. A row without a figure for the sort key goes last in both
    /// directions. Ties, and every row without a figure, break by name ascending.
    pub async fn holdings_table_rows(
        &self,
        sort: &str,
        dir: &str,
    ) -> sqlx::Result<Vec<HoldingsTableRow>> {
        let (key, direction) = holdings_sort(sort, dir);
        let ctx = self.ctx().await?;
        let rolled = ctx.holdings_rolled_up_by_security();
        let holdings_total: Decimal = rolled.iter().map(|group| group.value).sum();
        let total = ctx.weight_denominator(holdings_total);

        let mut rows = Vec::with_capacity(rolled.len());
        for group in &rolled {
            let mut currents = Vec::new();
            let mut previouses = Vec::new();
            for position in &group.positions {
                let Some(change) = self.holding_day_change(position).await? else {
                    continue;
                };
                let currency = &position.holding.currency;
                currents.push(ctx.convert(change.current().amount(), currency));
                previouses.push(ctx.convert(change.previous().amount(), currency));
            }
            let day_change_positions = currents.len();
            let day_change = (day_change_positions > 0)
                .then(|| ctx.family_trend(currents.iter().sum(), previouses.iter().sum()));

            let unrealized = ctx.combined_holding_trend(&group.positions);
            let qty: Decimal = group.positions.iter().map(|p| p.holding.qty).sum();
            let qty_with_basis: Decimal = group
                .positions
                .iter()
                .filter(|p| p.avg_cost().is_some())
                .map(|p| p.holding.qty)
                .sum();
            let avg_cost = unrealized
                .as_ref()
                .filter(|_| !qty_with_basis.is_zero())
                .map(|trend| {
                    Money::new(
                        trend.previous().amount() / qty_with_basis,
                        ctx.family_currency(),
                    )
                });

            rows.push(HoldingsTableRow {
                security: group.security.clone(),
                position_count: group.positions.len(),
                accounts_count: group
                    .positions
                    .iter()
                    .map(|p| p.holding.account_id)
                    .collect::<HashSet<_>>()
                    .len(),
                qty,
                avg_cost,
                amount: Money::new(group.value, ctx.family_currency()),
                weight: round(group.value / total * Decimal::from(100), 2),
                unrealized,
                day_change,
                day_change_positions,
                missing_cost_basis: group.positions.iter().any(|p| p.avg_cost().is_none()),
            });
        }

        sort_rows(&mut rows, key, direction);
        Ok(rows)
    }
}

fn sort_rows(rows: &mut [HoldingsTableRow], key: HoldingsSort, direction: SortDirection) {
    rows.sort_by(|a, b| {
        let primary = match key {
            HoldingsSort::Name => apply(direction, a.name().cmp(b.name())),
            _ => match (sort_number(a, key), sort_number(b, key)) {
                (Some(x), Some(y)) => apply(direction, x.cmp(&y)),
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (None, None) => Ordering::Equal,
            },
        };
        primary.then_with(|| a.name().cmp(b.name()))
    });
}

fn apply(direction: SortDirection, ordering: Ordering) -> Ordering {
    match direction {
        SortDirection::Asc => ordering,
        SortDirection::Desc => ordering.reverse(),
    }
}

/// The figure a numeric sort key orders by. None when the row has no such figure.
fn sort_number(row: &HoldingsTableRow, key: HoldingsSort) -> Option<Decimal> {
    match key {
        HoldingsSort::Weight => Some(row.weight),
        HoldingsSort::Return => row.unrealized.as_ref().and_then(|trend| {
            let previous = trend.previous().amount();
            (!previous.is_zero()).then(|| (trend.current().amount() - previous) / previous)
        }),
        HoldingsSort::DayChange => row.day_change.as_ref().map(|trend| trend.value().amount()),
        HoldingsSort::Value | HoldingsSort::Name => Some(row.amount.amount()),
    }
}
