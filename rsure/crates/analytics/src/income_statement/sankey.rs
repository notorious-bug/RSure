//! Port of Sure's `IncomeStatement::Sankey`: the cash-flow Sankey by category. Income categories
//! flow into one Cash Flow node and out to expense categories. Netting is `CategoryNetting`'s.
//!
//! The JSON shape is Sure's `as_json`: decimals are plain strings (`"100.0"`), percentages are
//! rounded to one place, and nodes and links keep Sure's insertion order.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::period::Period;
use rust_decimal::Decimal;
use serde::Serialize;
use uuid::Uuid;

use super::CategoryKey;
use super::IncomeStatement;
use super::category_netting::{CategoryNetting, NettedGroup, Side, side_amount, side_total};
use crate::category::Category;

/// The default colour of the Investment Contributions node.
pub const INVESTED_COLOR: &str = "#0d9488";

/// `{ start_date:, end_date: }` as Sure's cash-flow and graph JSON writes a period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PeriodDates {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}

impl PeriodDates {
    pub fn of(period: &Period) -> Self {
        Self {
            start_date: period.start_date(),
            end_date: period.end_date(),
        }
    }
}

/// The cash-flow Sankey, shared by the category and account groupings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sankey {
    /// `net_by_category` or `net_by_account`.
    pub basis: &'static str,
    #[serde(with = "plain_decimal")]
    pub income: Decimal,
    #[serde(with = "plain_decimal")]
    pub spending: Decimal,
    #[serde(with = "plain_decimal")]
    pub invested: Decimal,
    #[serde(with = "plain_decimal")]
    pub net_savings: Decimal,
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    CashFlow,
    Account,
    Income,
    Expense,
    Invested,
    Surplus,
    Deficit,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub kind: NodeKind,
    #[serde(with = "plain_decimal")]
    pub value: Decimal,
    #[serde(with = "plain_decimal")]
    pub percentage: Decimal,
    pub category_id: Option<Uuid>,
    pub filter_value: Option<String>,
    pub color: Option<String>,
}

impl Node {
    /// A node with no amount yet. Like Sure's `add_node`, it takes the category's id, filter value
    /// and colour; Other Investments has no filter value.
    pub(crate) fn new(
        id: String,
        name: String,
        kind: NodeKind,
        category: Option<&Category>,
    ) -> Self {
        Self {
            id,
            name,
            kind,
            value: Decimal::ZERO,
            percentage: Decimal::ZERO,
            category_id: category.and_then(|category| category.id),
            filter_value: category
                .filter(|category| !category.is_other_investments())
                .map(Category::filter_value),
            color: category.map(|category| category.color.clone()),
        }
    }

    pub(crate) fn with_color(mut self, color: &str) -> Self {
        self.color = Some(color.to_string());
        self
    }

    pub(crate) fn with_amount(mut self, value: Decimal, percentage: Decimal) -> Self {
        self.value = value;
        self.percentage = percentage;
        self
    }
}

/// Indexes into `nodes`, with the link's value and its percentage of the centre's capacity.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    pub source: usize,
    pub target: usize,
    #[serde(with = "plain_decimal")]
    pub value: Decimal,
    #[serde(with = "plain_decimal")]
    pub percentage: Decimal,
}

/// The nodes and links of one graph under construction, with a lookup by node id.
#[derive(Default)]
pub(crate) struct Graph {
    pub(crate) nodes: Vec<Node>,
    pub(crate) links: Vec<Link>,
    index: HashMap<String, usize>,
}

impl Graph {
    pub(crate) fn push(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// The node with this id, created by `make` the first time it is named (`@node_index ||=`).
    pub(crate) fn node_or_insert(&mut self, id: &str, make: impl FnOnce() -> Node) -> usize {
        if let Some(&index) = self.index.get(id) {
            return index;
        }
        let index = self.push(make());
        self.index.insert(id.to_string(), index);
        index
    }

    pub(crate) fn index_of(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub(crate) fn link(
        &mut self,
        source: usize,
        target: usize,
        value: Decimal,
        percentage: Decimal,
    ) {
        self.links.push(Link {
            source,
            target,
            value,
            percentage,
        });
    }

    pub(crate) fn into_sankey(self, basis: &'static str, totals: Totals) -> Sankey {
        Sankey {
            basis,
            income: totals.income,
            spending: totals.spending,
            invested: totals.invested,
            net_savings: totals.income - totals.spending,
            nodes: self.nodes,
            links: self.links,
        }
    }
}

/// The grand totals a Sankey reports beside its graph.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Totals {
    pub income: Decimal,
    pub spending: Decimal,
    pub invested: Decimal,
}

/// `IncomeStatement::Sankey.new(statement, period:).as_json`.
pub async fn build(statement: &IncomeStatement, period: &Period) -> sqlx::Result<Sankey> {
    let groups = CategoryNetting::new(statement, period).groups().await?;
    let income: Decimal = groups
        .iter()
        .map(|group| side_total(group, Side::Income))
        .sum();
    let spending: Decimal = groups
        .iter()
        .map(|group| side_total(group, Side::Expense))
        .sum();
    // Non-zero only for a family that does not count investing as spending: it leaves the centre
    // as its own outflow, next to spending.
    let invested = statement.invested_total(period).await?.amount();
    let capacity = income.max(spending + invested);
    let totals = Totals {
        income,
        spending,
        invested,
    };
    let mut graph = Graph::default();
    if !capacity.is_zero() {
        let center = graph.push(
            Node::new(
                "cash_flow_node".to_string(),
                "Cash Flow".to_string(),
                NodeKind::CashFlow,
                None,
            )
            .with_amount(capacity, Decimal::from(100)),
        );
        for group in &groups {
            add_group(&mut graph, group, Side::Income, income, center);
            add_group(&mut graph, group, Side::Expense, spending, center);
        }
        if !invested.is_zero() {
            let pct = percentage(invested, capacity);
            let index = graph.push(
                Node::new(
                    "invested_node".to_string(),
                    "Invested".to_string(),
                    NodeKind::Invested,
                    None,
                )
                .with_color(INVESTED_COLOR)
                .with_amount(invested, pct),
            );
            graph.link(center, index, invested, pct);
        }
        let net = income - spending - invested;
        if !net.is_zero() {
            let amount = net.abs();
            let pct = percentage(amount, capacity);
            let (kind, name) = if net > Decimal::ZERO {
                (NodeKind::Surplus, "Surplus")
            } else {
                (NodeKind::Deficit, "Deficit")
            };
            let index = graph.push(
                Node::new(balance_id(kind).to_string(), name.to_string(), kind, None)
                    .with_amount(amount, pct),
            );
            if net > Decimal::ZERO {
                graph.link(center, index, amount, pct);
            } else {
                graph.link(index, center, amount, pct);
            }
        }
    }
    Ok(graph.into_sankey("net_by_category", totals))
}

/// One category's flow: its root node, with its subcategories hanging off it.
fn add_group(graph: &mut Graph, group: &NettedGroup, side: Side, total: Decimal, center: usize) {
    let amount = side_total(group, side);
    if amount.is_zero() {
        return;
    }
    let pct = percentage(amount, total);
    let root_id = side_node_id(side, &group.category);
    let root = graph.push(
        Node::new(
            root_id.clone(),
            group.category.name.clone(),
            side_kind(side),
            Some(&group.category),
        )
        .with_amount(amount, pct),
    );
    if side == Side::Income {
        graph.link(root, center, amount, pct);
    } else {
        graph.link(center, root, amount, pct);
    }
    for child in &group.children {
        let value = side_amount(child.net, side);
        if value.is_zero() {
            continue;
        }
        let child_pct = percentage(value, amount);
        let index = graph.push(
            Node::new(
                subcategory_node_id(side, &child.category),
                child.category.name.clone(),
                side_kind(side),
                Some(&child.category),
            )
            .with_amount(value, child_pct),
        );
        if side == Side::Income {
            graph.link(index, root, value, child_pct);
        } else {
            graph.link(root, index, value, child_pct);
        }
    }
}

/// `"#{side}_#{category_key}"`: the id of a parent category's node on one side.
pub(crate) fn side_node_id(side: Side, category: &Category) -> String {
    format!(
        "{}_{}",
        side_name(side),
        CategoryKey::of(category).sort_label()
    )
}

/// `"#{side}_sub_#{category.id}"`: the id of a subcategory's node on one side.
pub(crate) fn subcategory_node_id(side: Side, category: &Category) -> String {
    format!(
        "{}_sub_{}",
        side_name(side),
        CategoryKey::of(category).sort_label()
    )
}

pub(crate) fn side_name(side: Side) -> &'static str {
    match side {
        Side::Income => "income",
        Side::Expense => "expense",
    }
}

pub(crate) fn side_kind(side: Side) -> NodeKind {
    match side {
        Side::Income => NodeKind::Income,
        Side::Expense => NodeKind::Expense,
    }
}

fn balance_id(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Surplus => "surplus_node",
        _ => "deficit_node",
    }
}

/// `percentage(value, total)`: `(value / total * 100).round(1)`, and zero when the total is zero.
pub(crate) fn percentage(value: Decimal, total: Decimal) -> Decimal {
    if total.is_zero() {
        return Decimal::ZERO;
    }
    kernel::money::round(value / total * Decimal::from(100), 1)
}

/// Sure's `decimal`: `BigDecimal#to_s("F")`, a plain decimal string with at least one fractional
/// digit (`"100.0"`, `"0.2001"`, `"-70.0"`).
pub fn plain(value: &Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// Serde adapters for decimals written as Sure writes them.
pub mod plain_decimal {
    use rust_decimal::Decimal;
    use serde::Serializer;

    pub fn serialize<S: Serializer>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::plain(value))
    }

    pub mod option {
        use rust_decimal::Decimal;
        use serde::Serializer;

        pub fn serialize<S: Serializer>(
            value: &Option<Decimal>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(value) => serializer.serialize_str(&super::super::plain(value)),
                None => serializer.serialize_none(),
            }
        }
    }
}
