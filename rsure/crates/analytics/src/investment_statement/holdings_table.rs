//! Port of `InvestmentStatement#holdings_table_rows`: every security as one row, with its positions
//! across accounts, its return over the positions whose cost basis is known, its day change and the
//! sort order.

use std::cmp::Ordering;
use std::collections::HashSet;

use kernel::money::Money;
use kernel::name_sort_key::name_sort_key;
use kernel::period::Trend;
use rust_decimal::Decimal;

use crate::investment_statement::{Ctx, HeldSecurity, InvestmentStatement, Position};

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
    /// None for a security held only in currencies with no rate into the family currency.
    pub amount: Option<Money>,
    /// A percentage, rounded to two places; None without an amount.
    pub weight: Option<Decimal>,
    pub unrealized: Option<Trend<Money>>,
    pub day_change: Option<Trend<Money>>,
    /// The priced positions the day change sums.
    pub day_change_positions: usize,
    /// The positions with a family-currency value and a positive amount.
    pub priced_positions: usize,
    pub missing_cost_basis: bool,
    /// Whether any position has a known cost basis.
    pub any_cost_basis: bool,
    /// The positions with no family-currency value.
    pub unvalued_positions: usize,
}

impl HoldingsTableRow {
    pub fn ticker(&self) -> &str {
        &self.security.ticker
    }

    pub fn name(&self) -> &str {
        self.security.display_name()
    }

    pub fn amount_money(&self) -> Option<Money> {
        self.amount
    }

    /// The day change covers only some of the priced positions.
    pub fn day_change_partial(&self) -> bool {
        self.day_change.is_some() && self.day_change_positions < self.priced_positions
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
        let total = ctx.weight_denominator(Ctx::rolled_total(&rolled));

        let mut rows = Vec::with_capacity(rolled.len());
        for group in &rolled {
            let mut positions = group.positions.clone();
            positions.sort_by(|a, b| {
                let value = |p: &Position| ctx.convert(p.holding.amount, &p.holding.currency);
                value(b)
                    .cmp(&value(a))
                    .then_with(|| a.holding.id.cmp(&b.holding.id))
            });
            let qty: Decimal = positions.iter().map(|p| p.holding.qty).sum();

            // The return covers the priced positions with a known cost; the rest are counted in
            // `unvalued_positions` or have no price.
            let based: Vec<&Position> = positions
                .iter()
                .copied()
                .filter(|p| p.avg_cost().is_some())
                .collect();
            let missing_cost_basis = based.len() < positions.len();
            let known = ctx.priced(&based);
            let unrealized = ctx.combined_holding_trend(&known);

            let priced = ctx.priced(&positions);
            let mut currents = Vec::new();
            let mut previouses = Vec::new();
            for position in &priced {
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

            rows.push(HoldingsTableRow {
                security: group.security.clone(),
                position_count: positions.len(),
                accounts_count: positions
                    .iter()
                    .map(|p| p.holding.account_id)
                    .collect::<HashSet<_>>()
                    .len(),
                qty,
                avg_cost: ctx.average_cost(&based),
                amount: group
                    .value
                    .map(|value| Money::new(value, ctx.family_currency())),
                weight: ctx.weight_of(group.value, total),
                unrealized,
                day_change,
                day_change_positions,
                priced_positions: priced.len(),
                missing_cost_basis,
                any_cost_basis: !based.is_empty(),
                unvalued_positions: positions.len() - ctx.valued(&positions).len(),
            });
        }

        sort_rows(&mut rows, key, direction);
        Ok(rows)
    }
}

/// Rows without the sorted figure go last whichever direction is asked. Ties break by name, then
/// security id, in both directions, so rows with the same figure keep their order between requests.
fn sort_rows(rows: &mut Vec<HoldingsTableRow>, key: HoldingsSort, direction: SortDirection) {
    let (mut present, mut absent): (Vec<_>, Vec<_>) = std::mem::take(rows)
        .into_iter()
        .partition(|row| sort_key_present(row, key));
    present.sort_by(|a, b| {
        let primary = match key {
            HoldingsSort::Name => name_key(a).cmp(&name_key(b)),
            _ => sort_number(a, key).cmp(&sort_number(b, key)),
        };
        apply(direction, primary).then_with(|| tiebreak(a, b))
    });
    absent.sort_by(tiebreak);
    present.extend(absent);
    *rows = present;
}

fn name_key(row: &HoldingsTableRow) -> String {
    name_sort_key(Some(row.name()))
}

fn tiebreak(a: &HoldingsTableRow, b: &HoldingsTableRow) -> Ordering {
    name_key(a)
        .cmp(&name_key(b))
        .then_with(|| a.security.id.to_string().cmp(&b.security.id.to_string()))
}

fn apply(direction: SortDirection, ordering: Ordering) -> Ordering {
    match direction {
        SortDirection::Asc => ordering,
        SortDirection::Desc => ordering.reverse(),
    }
}

fn sort_key_present(row: &HoldingsTableRow, key: HoldingsSort) -> bool {
    match key {
        HoldingsSort::Value => row.amount.is_some(),
        HoldingsSort::Weight => row.weight.is_some(),
        HoldingsSort::Return => row.unrealized.is_some(),
        HoldingsSort::DayChange => row.day_change.is_some(),
        HoldingsSort::Name => true,
    }
}

/// The figure a numeric sort key orders by. Weight is value over one total, rounded for display,
/// so value orders it without the rounding's ties.
fn sort_number(row: &HoldingsTableRow, key: HoldingsSort) -> Option<Decimal> {
    match key {
        HoldingsSort::Weight | HoldingsSort::Value => row.amount.map(|amount| amount.amount()),
        HoldingsSort::Return => row.unrealized.as_ref().map(|trend| trend.value().amount()),
        HoldingsSort::DayChange => row.day_change.as_ref().map(|trend| trend.value().amount()),
        HoldingsSort::Name => None,
    }
}
