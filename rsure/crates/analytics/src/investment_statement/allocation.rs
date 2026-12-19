//! Port of `InvestmentStatement`'s allocation: the portfolio grouped by security, account, currency,
//! kind or a classification column, with the drill-down from asset class to sub-class to holdings.
//!
//! Every grouping measures the same portfolio: the allocatable holdings plus each account's cash
//! (balance less holdings, positive only). Cash is filed where each grouping says it belongs.

use std::collections::HashMap;

use kernel::money::{Money, round};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::investment_statement::{
    Ctx, HeldSecurity, HoldingAllocation, InvestmentStatement, Position,
};

/// `InvestmentStatement::ALLOCATION_GROUPINGS`.
pub const ALLOCATION_GROUPINGS: [&str; 8] = [
    "security",
    "asset_class",
    "asset_sub_class",
    "sector",
    "region",
    "account",
    "currency",
    "kind",
];

/// The bucket a holding falls into when the column it is grouped by is empty. It is a real segment,
/// not a gap.
pub const UNCLASSIFIED: &str = "unclassified";

/// The asset class and sub-class a cash balance is filed under.
pub const CASH_ASSET_CLASS: &str = "liquidity";
pub const CASH_SUB_CLASS: &str = "cash";

/// One segment of an allocation grouping (`AllocationSegment`). `id` is a security, account or
/// currency id, or a bucket name.
#[derive(Debug, Clone, PartialEq)]
pub struct AllocationSegment {
    pub id: String,
    pub name: String,
    pub amount: Money,
    pub weight: Decimal,
}

/// The classification columns of a security a grouping reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    AssetClass,
    AssetSubClass,
    Sector,
    Region,
}

impl Column {
    fn of(self, security: &HeldSecurity) -> Option<&str> {
        match self {
            Column::AssetClass => security.asset_class.as_deref(),
            Column::AssetSubClass => security.asset_sub_class.as_deref(),
            Column::Sector => security.sector.as_deref(),
            Column::Region => security.region.as_deref(),
        }
    }
}

/// `Security#presence`: a blank column is no value.
fn presence(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

/// `classification_bucket`: one rule for which bucket a holding falls in. A cash security is answered
/// from its kind, not its columns, when the grouping has a cash bucket.
fn classification_bucket(
    security: &HeldSecurity,
    column: Column,
    cash_bucket: Option<&str>,
) -> String {
    if let (true, Some(cash)) = (security.is_cash(), cash_bucket) {
        return cash.to_string();
    }
    presence(column.of(security))
        .unwrap_or(UNCLASSIFIED)
        .to_string()
}

/// Sums keyed by bucket, in first-seen order (Ruby's `Hash.new(0)` with `+=`).
#[derive(Default)]
struct Buckets(Vec<(String, Decimal)>);

impl Buckets {
    fn add(&mut self, key: &str, value: Decimal) {
        match self.0.iter_mut().find(|(existing, _)| existing == key) {
            Some((_, total)) => *total += value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    /// Each bucket as a row whose id and name are the bucket.
    fn into_rows(self) -> Vec<Row> {
        self.0
            .into_iter()
            .map(|(key, value)| (key.clone(), key, value))
            .collect()
    }
}

/// An unsorted row of a grouping: id, name and family-currency value.
type Row = (String, String, Decimal);

/// `build_segments`: drops non-positive rows, sorts the rest largest first and weights each on the
/// total of what is left. Empty when nothing is left.
fn build_segments(rows: Vec<Row>, currency: &str) -> Vec<AllocationSegment> {
    let mut rows: Vec<Row> = rows
        .into_iter()
        .filter(|(_, _, value)| *value > Decimal::ZERO)
        .collect();
    let total: Decimal = rows.iter().map(|(_, _, value)| *value).sum();
    if total.is_zero() {
        return Vec::new();
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.2));
    rows.into_iter()
        .map(|(id, name, value)| AllocationSegment {
            id,
            name,
            amount: Money::new(value, currency),
            weight: round(value / total * Decimal::from(100), 2),
        })
        .collect()
}

/// `I18n.t("models.investment_statement.cash")`.
fn cash_label() -> String {
    kernel::i18n::t("models.investment_statement.cash")
}

/// `allocation_by_security`: one row per security, then the cash row.
fn by_security(ctx: &Ctx) -> Vec<AllocationSegment> {
    let mut rows: Vec<Row> = ctx
        .holdings_rolled_up_by_security()
        .iter()
        .map(|group| {
            (
                group.security.id.to_string(),
                group.security.display_name().to_string(),
                group.value.unwrap_or_default(),
            )
        })
        .collect();
    rows.push(("cash".to_string(), cash_label(), ctx.account_cash_total()));
    build_segments(rows, ctx.family_currency())
}

/// `allocation_by_account`: each investment account's holdings plus its cash.
fn by_account(ctx: &Ctx) -> Vec<AllocationSegment> {
    let cash: HashMap<Uuid, Decimal> = ctx
        .positive_account_cash()
        .into_iter()
        .map(|(account, value)| (account.id, value))
        .collect();
    let holdings = ctx.account_holdings_totals();
    let rows: Vec<Row> = ctx
        .accounts
        .iter()
        .map(|account| {
            let held = holdings.get(&account.id).copied().unwrap_or_default();
            let account_cash = cash.get(&account.id).copied().unwrap_or_default();
            (
                account.id.to_string(),
                account.name.clone().unwrap_or_default(),
                held + account_cash,
            )
        })
        .collect();
    build_segments(rows, ctx.family_currency())
}

/// `allocation_by_currency`: the currency each holding is priced in, plus each account's cash in the
/// account's currency. Values are in the family currency.
fn by_currency(ctx: &Ctx) -> Vec<AllocationSegment> {
    let mut buckets = Buckets::default();
    for position in ctx.allocatable_holdings() {
        let value = ctx.convert(position.holding.amount, &position.holding.currency);
        buckets.add(&position.holding.currency, value);
    }
    for (account, value) in ctx.positive_account_cash() {
        buckets.add(&account.currency, value);
    }
    build_segments(buckets.into_rows(), ctx.family_currency())
}

/// `allocation_by_kind`: cash, crypto or standard, from the security's own flags. Each account's cash
/// goes under cash.
fn by_kind(ctx: &Ctx) -> Vec<AllocationSegment> {
    let mut buckets = Buckets::default();
    for position in ctx.allocatable_holdings() {
        let kind = if position.security.is_cash() {
            "cash"
        } else if position.security.is_crypto() {
            "crypto"
        } else {
            "standard"
        };
        let value = ctx.convert(position.holding.amount, &position.holding.currency);
        buckets.add(kind, value);
    }
    let cash = ctx.account_cash_total();
    if cash > Decimal::ZERO {
        buckets.add("cash", cash);
    }
    build_segments(buckets.into_rows(), ctx.family_currency())
}

/// `allocation_by_classification`: one shape for the four classification groupings. Account cash goes
/// to `cash_bucket`, or to Unclassified where the grouping has none.
fn by_classification(
    ctx: &Ctx,
    column: Column,
    cash_bucket: Option<&str>,
) -> Vec<AllocationSegment> {
    let mut buckets = Buckets::default();
    for position in ctx.allocatable_holdings() {
        let value = ctx.convert(position.holding.amount, &position.holding.currency);
        buckets.add(
            &classification_bucket(&position.security, column, cash_bucket),
            value,
        );
    }
    let cash = ctx.account_cash_total();
    if cash > Decimal::ZERO {
        buckets.add(cash_bucket.unwrap_or(UNCLASSIFIED), cash);
    }
    build_segments(buckets.into_rows(), ctx.family_currency())
}

/// The allocatable holdings filed under `bucket` for `column`. `parent`, when given, also requires the
/// holding's asset class to match, because a sub-class name such as `unclassified` repeats across
/// asset classes.
fn holdings_classified_as<'a>(
    ctx: &'a Ctx,
    column: Column,
    bucket: &str,
    cash_bucket: Option<&str>,
    parent: Option<&str>,
) -> Vec<&'a Position> {
    ctx.allocatable_holdings()
        .into_iter()
        .filter(|position| {
            if classification_bucket(&position.security, column, cash_bucket) != bucket {
                return false;
            }
            match parent {
                None => true,
                Some(parent) => {
                    classification_bucket(
                        &position.security,
                        Column::AssetClass,
                        Some(CASH_ASSET_CLASS),
                    ) == parent
                }
            }
        })
        .collect()
}

/// `sub_classes_within`: the sub-classes of one asset class. Cash is carried here for liquidity, so
/// the children add up to their parent.
fn sub_classes_within(ctx: &Ctx, asset_class: &str) -> Vec<AllocationSegment> {
    let mut buckets = Buckets::default();
    for position in holdings_classified_as(
        ctx,
        Column::AssetClass,
        asset_class,
        Some(CASH_ASSET_CLASS),
        None,
    ) {
        let bucket = classification_bucket(
            &position.security,
            Column::AssetSubClass,
            Some(CASH_SUB_CLASS),
        );
        let value = ctx.convert(position.holding.amount, &position.holding.currency);
        buckets.add(&bucket, value);
    }
    let cash = ctx.account_cash_total();
    if asset_class == CASH_ASSET_CLASS && cash > Decimal::ZERO {
        buckets.add(CASH_SUB_CLASS, cash);
    }
    build_segments(buckets.into_rows(), ctx.family_currency())
}

/// The cash row a bucket lists below its parent: one position, the account cash its parent counts.
/// Only the cash bucket of Liquidity has one.
fn account_cash_rows(
    ctx: &Ctx,
    bucket: &str,
    cash_bucket: Option<&str>,
    parent: Option<&str>,
) -> Vec<Row> {
    let Some(cash_bucket) = cash_bucket else {
        return Vec::new();
    };
    let under_liquidity = parent.is_none() || parent == Some(CASH_ASSET_CLASS);
    if bucket != cash_bucket || !under_liquidity {
        return Vec::new();
    }
    vec![("cash".to_string(), cash_label(), ctx.account_cash_total())]
}

/// `allocation_holdings_within`: the bottom level, one row per security summed in the family currency,
/// plus the account cash row the parent counts.
fn holdings_within(
    ctx: &Ctx,
    column: Column,
    bucket: &str,
    cash_bucket: Option<&str>,
    parent: Option<&str>,
) -> Vec<AllocationSegment> {
    let cash_rows = account_cash_rows(ctx, bucket, cash_bucket, parent);
    let mut buckets = Buckets::default();
    let mut names: HashMap<String, String> = HashMap::new();
    for position in holdings_classified_as(ctx, column, bucket, cash_bucket, parent) {
        let id = position.security.id.to_string();
        let value = ctx.convert(position.holding.amount, &position.holding.currency);
        buckets.add(&id, value);
        names
            .entry(id)
            .or_insert_with(|| position.security.display_name().to_string());
    }
    let mut rows: Vec<Row> = buckets
        .0
        .into_iter()
        .map(|(id, value)| {
            let name = names.get(&id).cloned().unwrap_or_default();
            (id, name, value)
        })
        .collect();
    rows.extend(cash_rows);
    build_segments(rows, ctx.family_currency())
}

impl InvestmentStatement {
    /// `allocation`: each security rolled up across accounts, weighted on the denominator every grouping
    /// shares, then the account cash row when it is positive.
    pub async fn allocation(&self) -> sqlx::Result<Vec<HoldingAllocation>> {
        let ctx = self.ctx().await?;
        let rolled = ctx.holdings_rolled_up_by_security();
        let total = ctx.weight_denominator(Ctx::rolled_total(&rolled));

        let mut rows: Vec<HoldingAllocation> = rolled
            .iter()
            .map(|group| HoldingAllocation {
                security: Some(group.security.clone()),
                amount: group
                    .value
                    .map(|value| Money::new(value, ctx.family_currency())),
                weight: ctx.weight_of(group.value, total),
                trend: ctx.combined_holding_trend(&ctx.priced(&group.positions)),
                unvalued_positions: group.positions.len() - ctx.valued(&group.positions).len(),
            })
            .collect();

        let cash = ctx.account_cash_total();
        if cash > Decimal::ZERO {
            rows.push(HoldingAllocation {
                security: None,
                amount: Some(Money::new(cash, ctx.family_currency())),
                weight: ctx.weight_of(Some(cash), total),
                trend: None,
                unvalued_positions: 0,
            });
        }
        Ok(rows)
    }

    /// `allocation_by(by)`. Anything that is not a grouping is the security roll-up, so a name taken
    /// from a query string cannot fail.
    pub async fn allocation_by(&self, by: &str) -> sqlx::Result<Vec<AllocationSegment>> {
        let ctx = self.ctx().await?;
        Ok(match by {
            "account" => by_account(&ctx),
            "currency" => by_currency(&ctx),
            "kind" => by_kind(&ctx),
            "asset_class" => by_classification(&ctx, Column::AssetClass, Some(CASH_ASSET_CLASS)),
            "asset_sub_class" => {
                by_classification(&ctx, Column::AssetSubClass, Some(CASH_SUB_CLASS))
            }
            "sector" => by_classification(&ctx, Column::Sector, None),
            "region" => by_classification(&ctx, Column::Region, None),
            _ => by_security(&ctx),
        })
    }

    /// `allocation_children(by, bucket, parent:)`: one level down from a classification segment. Only
    /// asset class and asset sub-class nest; every other grouping has no children.
    pub async fn allocation_children(
        &self,
        by: &str,
        bucket: &str,
        parent: Option<&str>,
    ) -> sqlx::Result<Vec<AllocationSegment>> {
        let ctx = self.ctx().await?;
        Ok(match by {
            "asset_class" => sub_classes_within(&ctx, bucket),
            "asset_sub_class" => holdings_within(
                &ctx,
                Column::AssetSubClass,
                bucket,
                Some(CASH_SUB_CLASS),
                parent,
            ),
            _ => Vec::new(),
        })
    }
}
