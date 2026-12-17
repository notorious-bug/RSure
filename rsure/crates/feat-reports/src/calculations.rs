//! Report category selection and calendar-bucketed activity.
use analytics::category::{Category, UNCATEGORIZED_FILTER_VALUE};
use analytics::income_statement::{CategoryKey, IncomeStatement, net_by_category::NetByCategory};
use chrono::{Datelike, Months, NaiveDate};
use kernel::period::Period;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct CategorySelection {
    values: Vec<String>,
    groups: Vec<String>,
}

impl CategorySelection {
    pub fn new(categories: &[Category], values: &[String]) -> Self {
        let mut selected = Vec::new();
        for value in values {
            if (value == UNCATEGORIZED_FILTER_VALUE
                || categories
                    .iter()
                    .any(|c| c.id.is_some_and(|id| id.to_string() == *value)))
                && !selected.contains(value)
            {
                selected.push(value.clone());
            }
        }
        let groups = selected
            .iter()
            .filter(|value| {
                let category = categories
                    .iter()
                    .find(|c| c.id.is_some_and(|id| id.to_string() == value.as_str()));
                !category
                    .and_then(|c| c.parent_id)
                    .is_some_and(|parent| selected.contains(&parent.to_string()))
            })
            .cloned()
            .collect();
        Self {
            values: selected,
            groups,
        }
    }

    pub fn active(&self) -> bool {
        !self.values.is_empty()
    }
    pub fn groups(&self) -> &[String] {
        &self.groups
    }
    pub fn values(&self) -> &[String] {
        &self.values
    }
    pub fn checked(&self, category: &Category) -> bool {
        category
            .id
            .is_some_and(|id| self.values.contains(&id.to_string()))
            || category
                .parent_id
                .is_some_and(|id| self.values.contains(&id.to_string()))
            || (category.is_uncategorized()
                && self.values.iter().any(|v| v == UNCATEGORIZED_FILTER_VALUE))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    Month,
    Year,
}

pub fn bucket_periods(period: &Period, granularity: Granularity) -> Vec<(NaiveDate, Period)> {
    let start = period.start_date();
    let mut cursor = match granularity {
        Granularity::Month => start.with_day(1),
        Granularity::Year => start.with_month(1).and_then(|d| d.with_day(1)),
    }
    .expect("calendar bucket start exists");
    let mut buckets = Vec::new();
    while cursor <= period.end_date() {
        let months = match granularity {
            Granularity::Month => 1,
            Granularity::Year => 12,
        };
        let next = cursor.checked_add_months(Months::new(months));
        let end = next
            .and_then(|d| d.pred_opt())
            .unwrap_or(NaiveDate::MAX)
            .min(period.end_date());
        let range = Period::custom(cursor.max(start), end).expect("bucket is inside period");
        buckets.push((cursor, range));
        let Some(next) = next else { break };
        cursor = next;
    }
    buckets
}

#[derive(Debug, Clone, Serialize)]
pub struct TrendPoint {
    pub date: NaiveDate,
    pub label: String,
    pub short_label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrendSeries {
    pub name: String,
    pub color: String,
    pub values: Vec<TrendPoint>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryTrend {
    pub granularity: Granularity,
    pub currency: String,
    pub series: Vec<TrendSeries>,
}

impl CategoryTrend {
    pub async fn load(
        statement: &IncomeStatement,
        period: &Period,
        selection: &CategorySelection,
        granularity: Granularity,
        tags: Option<&[Uuid]>,
    ) -> sqlx::Result<Self> {
        let categories = Category::for_family(statement.db(), statement.family().id).await?;
        let mut series = Vec::new();
        for value in selection.groups() {
            let category = if value == UNCATEGORIZED_FILTER_VALUE {
                Some(Category::uncategorized())
            } else {
                categories
                    .iter()
                    .find(|c| c.id.is_some_and(|id| id.to_string() == *value))
                    .cloned()
            };
            if let Some(category) = category {
                let name = category
                    .parent_id
                    .and_then(|id| categories.iter().find(|c| c.id == Some(id)))
                    .map_or_else(
                        || category.name.clone(),
                        |parent| format!("{} > {}", parent.name, category.name),
                    );
                series.push((
                    CategoryKey::of(&category),
                    TrendSeries {
                        name,
                        color: if category.color.is_empty() {
                            analytics::category::UNCATEGORIZED_COLOR.to_owned()
                        } else {
                            category.color
                        },
                        values: Vec::new(),
                    },
                ));
            }
        }
        for (start, range) in bucket_periods(period, granularity) {
            let nets = NetByCategory::new(statement, &range, tags).call().await?;
            for (key, line) in &mut series {
                let value = nets
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, n)| n.net)
                    .unwrap_or_default();
                let (label, short_label) = match granularity {
                    Granularity::Month => (
                        start.format("%b %Y").to_string(),
                        start.format("%b").to_string(),
                    ),
                    Granularity::Year => (start.year().to_string(), start.year().to_string()),
                };
                line.values.push(TrendPoint {
                    date: start,
                    label,
                    short_label,
                    value: value.to_f64().unwrap_or_default(),
                });
            }
        }
        let mut series: Vec<_> = series.into_iter().map(|(_, line)| line).collect();
        series.sort_by(|a, b| {
            let activity = |s: &TrendSeries| s.values.iter().map(|p| p.value.abs()).sum::<f64>();
            activity(b)
                .total_cmp(&activity(a))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(Self {
            granularity,
            currency: statement.family().currency.clone(),
            series,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SummaryMetrics {
    pub income: rust_decimal::Decimal,
    pub expenses: rust_decimal::Decimal,
    pub net_savings: rust_decimal::Decimal,
    pub income_change: Option<rust_decimal::Decimal>,
    pub expense_change: Option<rust_decimal::Decimal>,
    pub budget_percent: Option<rust_decimal::Decimal>,
}

fn percentage_change(
    previous: rust_decimal::Decimal,
    current: rust_decimal::Decimal,
) -> rust_decimal::Decimal {
    if previous.is_zero() {
        return rust_decimal::Decimal::ZERO;
    }
    let mut percent = kernel::money::round(
        (current - previous) / previous * rust_decimal::Decimal::from(100),
        1,
    );
    percent.rescale(1);
    percent
}

impl SummaryMetrics {
    pub async fn load(
        statement: &IncomeStatement,
        period: &Period,
        previous: Option<&Period>,
        tags: Option<&[Uuid]>,
        budget_percent: Option<rust_decimal::Decimal>,
    ) -> sqlx::Result<Self> {
        let current = statement.totals_for(period, None, tags).await?;
        let income = current.income_money.amount();
        let expenses = current.expense_money.amount();
        let (income_change, expense_change) = if let Some(previous) = previous {
            let previous = statement.totals_for(previous, None, tags).await?;
            (
                Some(percentage_change(previous.income_money.amount(), income)),
                Some(percentage_change(previous.expense_money.amount(), expenses)),
            )
        } else {
            (None, None)
        };
        Ok(Self {
            income,
            expenses,
            net_savings: income - expenses,
            income_change,
            expense_change,
            budget_percent,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn zero_previous_has_no_percentage_change() {
        assert_eq!(
            percentage_change(Decimal::ZERO, Decimal::from(100)),
            Decimal::ZERO
        );
    }

    #[test]
    fn equal_prior_keeps_tenths_while_missing_prior_does_not() {
        let amount = Decimal::from(100);
        assert_eq!(percentage_change(amount, amount).scale(), 1);
        assert_eq!(percentage_change(Decimal::ZERO, amount).scale(), 0);
    }

    #[test]
    fn percentage_change_rounds_halves_away_from_zero() {
        assert_eq!(
            percentage_change(Decimal::from(2000), Decimal::from(2025)),
            Decimal::new(13, 1)
        );
        assert_eq!(
            percentage_change(Decimal::from(2000), Decimal::from(1975)),
            Decimal::new(-13, 1)
        );
    }

    #[test]
    fn percentage_change_rounds_to_one_decimal() {
        assert_eq!(
            percentage_change(Decimal::from(3), Decimal::from(4)),
            Decimal::new(333, 1)
        );
    }
}
