//! Port of Sure's `IncomeStatement::CategoryNetting`: nets refunds within each category before
//! arranging flows. Parent totals already include children, so the children are subtracted before
//! partitioning by direction, and a refund in a child cannot be counted again in its parent.

use rust_decimal::Decimal;

use super::{CategoryKey, IncomeStatement};
use crate::category::Category;
use kernel::period::Period;

/// Which side of the flow a net amount lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Expense,
    Income,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NettedEntry {
    pub category: Category,
    pub net: Decimal,
}

/// One top-level category: its own net (`direct`) and its subcategories' nets (`children`),
/// positive meaning spending.
#[derive(Debug, Clone, PartialEq)]
pub struct NettedGroup {
    pub category: Category,
    pub direct: Decimal,
    pub children: Vec<NettedEntry>,
}

pub struct CategoryNetting<'a> {
    statement: &'a IncomeStatement,
    period: &'a Period,
}

impl<'a> CategoryNetting<'a> {
    pub fn new(statement: &'a IncomeStatement, period: &'a Period) -> Self {
        Self { statement, period }
    }

    /// Keep this hierarchy-aware netting separate from `net_category_totals` while the original
    /// dashboard Sankey remains available for preview comparisons.
    pub async fn groups(&self) -> sqlx::Result<Vec<NettedGroup>> {
        let expense = self.statement.expense_totals(self.period, None).await?;
        let income = self.statement.income_totals(self.period, None).await?;

        let mut keys: Vec<(String, CategoryKey)> = Vec::new();
        for total in expense
            .category_totals
            .iter()
            .chain(income.category_totals.iter())
        {
            let key = CategoryKey::of(&total.category);
            if !keys.iter().any(|(_, existing)| *existing == key) {
                keys.push((key.sort_label(), key));
            }
        }
        keys.sort_by(|a, b| a.0.cmp(&b.0));

        let entries: Vec<NettedEntry> = keys
            .into_iter()
            .filter_map(|(_, key)| {
                let exp = expense
                    .category_totals
                    .iter()
                    .find(|ct| CategoryKey::of(&ct.category) == key);
                let inc = income
                    .category_totals
                    .iter()
                    .find(|ct| CategoryKey::of(&ct.category) == key);
                let category = exp.or(inc)?.category.clone();
                let net = exp.map(|ct| ct.total).unwrap_or_default()
                    - inc.map(|ct| ct.total).unwrap_or_default();
                Some(NettedEntry { category, net })
            })
            .collect();

        Ok(entries
            .iter()
            .filter(|entry| !entry.category.is_subcategory())
            .map(|root| {
                let children: Vec<NettedEntry> = entries
                    .iter()
                    .filter(|entry| {
                        entry.category.is_subcategory()
                            && entry.category.parent_id == root.category.id
                    })
                    .cloned()
                    .collect();
                let subs: Decimal = children.iter().map(|child| child.net).sum();
                NettedGroup {
                    category: root.category.clone(),
                    direct: root.net - subs,
                    children,
                }
            })
            .collect())
    }
}

/// `side_amount`: the part of a net amount on one side, never negative.
pub fn side_amount(net: Decimal, side: Side) -> Decimal {
    let signed = match side {
        Side::Expense => net,
        Side::Income => -net,
    };
    signed.max(Decimal::ZERO)
}

/// `side_total`: a group's direct amount plus its children's, on one side.
pub fn side_total(group: &NettedGroup, side: Side) -> Decimal {
    side_amount(group.direct, side)
        + group
            .children
            .iter()
            .map(|child| side_amount(child.net, side))
            .sum::<Decimal>()
}
