//! The IncomeStatement methods that read the family and category stats and the daily expense
//! series: median and average expense, median income, the daily series narrowed by category,
//! and the categories it offers.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::IncomeStatement;
use super::category_stats::{CategoryStatRow, CategoryStats};
use super::daily_expense_totals::{CategoryDailyTotal, DailyExpenseTotals, DailyTotal};
use super::expense_category_filter::CategoryFilter;
use super::family_stats::{FamilyStats, Interval, StatRow};
use crate::category::Category;
use crate::scope::TransactionScope;

impl IncomeStatement {
    /// The median of the expense totals per `interval`, across the family, or within `category`
    /// (which covers its subcategories' spending too). Sure's 0 when there is nothing to measure.
    pub async fn median_expense(
        &self,
        interval: Interval,
        category: Option<Uuid>,
    ) -> sqlx::Result<Decimal> {
        let value = match category {
            Some(id) => self
                .category_stats(interval)
                .await?
                .into_iter()
                .find(|stat| stat.classification == "expense" && stat.category_id == Some(id))
                .and_then(|stat| stat.median),
            None => self
                .family_stats(interval)
                .await?
                .into_iter()
                .find(|stat| stat.classification == "expense")
                .and_then(|stat| stat.median),
        };
        Ok(value.unwrap_or_default())
    }

    /// The average expense per `interval`; see `median_expense`.
    pub async fn avg_expense(
        &self,
        interval: Interval,
        category: Option<Uuid>,
    ) -> sqlx::Result<Decimal> {
        let value = match category {
            Some(id) => self
                .category_stats(interval)
                .await?
                .into_iter()
                .find(|stat| stat.classification == "expense" && stat.category_id == Some(id))
                .and_then(|stat| stat.avg),
            None => self
                .family_stats(interval)
                .await?
                .into_iter()
                .find(|stat| stat.classification == "expense")
                .and_then(|stat| stat.avg),
        };
        Ok(value.unwrap_or_default())
    }

    /// The median income per `interval`, across the family.
    pub async fn median_income(&self, interval: Interval) -> sqlx::Result<Decimal> {
        Ok(self
            .family_stats(interval)
            .await?
            .into_iter()
            .find(|stat| stat.classification == "income")
            .and_then(|stat| stat.median)
            .unwrap_or_default())
    }

    /// Expense per day over `period`, in the family currency. `category_ids: None` is every
    /// category. Otherwise the selection holds category ids and/or `CategoryFilter::Uncategorized`,
    /// and a selected parent also covers its subcategories.
    pub async fn daily_expense_series(
        &self,
        period: &Period,
        category_ids: Option<&[CategoryFilter]>,
    ) -> sqlx::Result<Vec<DailyTotal>> {
        let Some(selected) = category_ids else {
            return self.daily_expense_totals(period).call(self.db()).await;
        };
        let matches = self.expense_category_matcher(selected).await?;
        let mut by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        for row in self.daily_expense_by_category(period).await? {
            if matches.contains(&CategoryFilter::from_category_id(row.category_id)) {
                *by_date.entry(row.date).or_default() += row.total;
            }
        }
        Ok(by_date
            .into_iter()
            .map(|(date, total)| DailyTotal { date, total })
            .collect())
    }

    /// The categories with spending in `period`'s daily series, in the order they are found;
    /// `None` stands for uncategorized spending.
    pub async fn daily_expense_category_ids(
        &self,
        period: &Period,
    ) -> sqlx::Result<Vec<Option<Uuid>>> {
        let mut ids: Vec<Option<Uuid>> = Vec::new();
        for row in self.daily_expense_by_category(period).await? {
            if !ids.contains(&row.category_id) {
                ids.push(row.category_id);
            }
        }
        Ok(ids)
    }

    async fn family_stats(&self, interval: Interval) -> sqlx::Result<Vec<StatRow>> {
        FamilyStats::new(self.family(), interval, self.included_account_ids())
            .call(self.db())
            .await
    }

    async fn category_stats(&self, interval: Interval) -> sqlx::Result<Vec<CategoryStatRow>> {
        CategoryStats::new(self.family(), interval, self.included_account_ids())
            .call(self.db())
            .await
    }

    async fn daily_expense_by_category(
        &self,
        period: &Period,
    ) -> sqlx::Result<Vec<CategoryDailyTotal>> {
        self.daily_expense_totals(period)
            .call_by_category(self.db())
            .await
    }

    /// The selected values, plus every subcategory of a selected parent. Categories nest one level
    /// deep, so the expansion is one step from the selection as given.
    async fn expense_category_matcher(
        &self,
        selected: &[CategoryFilter],
    ) -> sqlx::Result<HashSet<CategoryFilter>> {
        let categories = Category::for_family(self.db(), self.family().id).await?;
        let mut matches: HashSet<CategoryFilter> = selected.iter().copied().collect();
        matches.extend(
            categories
                .iter()
                .filter(|category| {
                    category
                        .parent_id
                        .is_some_and(|parent| selected.contains(&CategoryFilter::Category(parent)))
                })
                .filter_map(|category| category.id)
                .map(CategoryFilter::Category),
        );
        Ok(matches)
    }

    fn daily_expense_totals(&self, period: &Period) -> DailyExpenseTotals<'_> {
        DailyExpenseTotals::new(
            self.family(),
            self.period_transactions(period),
            self.included_account_ids(),
        )
    }

    /// The reportable transactions in `period`: visible, posted and not scheduled, as Sure's
    /// `period_transactions`.
    fn period_transactions(&self, period: &Period) -> TransactionScope {
        TransactionScope::reportable(self.family().id, self.family().today)
            .in_period(period.start_date(), period.end_date())
    }
}
