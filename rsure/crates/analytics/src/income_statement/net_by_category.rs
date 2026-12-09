//! Port of Sure's `IncomeStatement::NetByCategory`: net spending per category for one period,
//! expense minus income booked to the category. A refund lowers its category instead of counting
//! as more spending.

use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::{CategoryKey, IncomeStatement};
use crate::category::Category;

#[derive(Debug, Clone, PartialEq)]
pub struct NetEntry {
    pub category: Category,
    pub net: Decimal,
}

pub struct NetByCategory<'a> {
    statement: &'a IncomeStatement,
    period: &'a Period,
    tag_ids: Option<&'a [Uuid]>,
}

impl<'a> NetByCategory<'a> {
    pub fn new(
        statement: &'a IncomeStatement,
        period: &'a Period,
        tag_ids: Option<&'a [Uuid]>,
    ) -> Self {
        Self {
            statement,
            period,
            tag_ids,
        }
    }

    /// Every category with activity, in the order Sure's hash inserts them: expense first, then
    /// the income categories not already present.
    pub async fn call(&self) -> sqlx::Result<Vec<(CategoryKey, NetEntry)>> {
        let expense = self
            .statement
            .expense_totals(self.period, self.tag_ids)
            .await?;
        let income = self
            .statement
            .income_totals(self.period, self.tag_ids)
            .await?;

        let mut result: Vec<(CategoryKey, NetEntry)> = Vec::new();
        for (period_total, sign) in [(&expense, 1), (&income, -1)] {
            for category_total in &period_total.category_totals {
                if category_total.total.is_zero() {
                    continue;
                }
                let key = CategoryKey::of(&category_total.category);
                let signed = if sign > 0 {
                    category_total.total
                } else {
                    -category_total.total
                };
                match result.iter_mut().find(|(existing, _)| *existing == key) {
                    Some((_, entry)) => entry.net += signed,
                    None => result.push((
                        key,
                        NetEntry {
                            category: category_total.category.clone(),
                            net: signed,
                        },
                    )),
                }
            }
        }
        Ok(result)
    }
}
