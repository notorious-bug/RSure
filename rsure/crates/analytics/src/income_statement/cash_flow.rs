//! Port of Sure's `IncomeStatement::CashFlow`: a bounded monthly projection of the reporting
//! calculations. The month's cumulative spending is compared with the previous month's, on the
//! same day when the month is still in progress.

use chrono::{Datelike, Months, NaiveDate};
use kernel::period::{Period, PeriodRangeError};
use rust_decimal::Decimal;
use serde::Serialize;

use super::IncomeStatement;
use super::sankey::{self, PeriodDates, Sankey, plain_decimal};

#[derive(Debug, thiserror::Error)]
pub enum CashFlowError {
    #[error("month must be a non-future first day")]
    InvalidMonth,
    #[error("date out of range")]
    DateOutOfRange,
    #[error("comparison series is empty")]
    EmptySeries,
    #[error(transparent)]
    Period(#[from] PeriodRangeError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `IncomeStatement::CashFlow`, validated on construction like Sure's `initialize`.
pub struct CashFlow<'a> {
    statement: &'a IncomeStatement,
    month: NaiveDate,
    as_of: NaiveDate,
    time_zone: String,
    include_sankey: bool,
}

impl<'a> CashFlow<'a> {
    pub fn new(
        statement: &'a IncomeStatement,
        month: NaiveDate,
        as_of: NaiveDate,
        time_zone: &str,
        include_sankey: bool,
    ) -> Result<Self, CashFlowError> {
        if month.day() != 1 || month > as_of {
            return Err(CashFlowError::InvalidMonth);
        }
        Ok(Self {
            statement,
            month,
            as_of,
            time_zone: time_zone.to_string(),
            include_sankey,
        })
    }

    pub async fn build(&self) -> Result<CashFlowSummary, CashFlowError> {
        let current_end = end_of_month(self.month)?.min(self.as_of);
        let current_period = Period::custom(self.month, current_end)?;
        let previous_month = self
            .month
            .checked_sub_months(Months::new(1))
            .ok_or(CashFlowError::DateOutOfRange)?;
        let previous_period = Period::custom(previous_month, end_of_month(previous_month)?)?;

        let totals = self
            .statement
            .totals_for(&current_period, None, None)
            .await?;
        let income = totals.income_money.amount();
        let spending = totals.expense_money.amount();
        let current = self.cumulative_series(&current_period).await?;
        let previous = self.cumulative_series(&previous_period).await?;

        // In the month the statement is in, compare with the same day of the previous month.
        let comparison_day = if self.as_of.with_day(1) == Some(self.month) {
            (self.as_of.day() as usize).min(previous.len())
        } else {
            previous.len()
        };
        let comparison = previous
            .get(comparison_day.wrapping_sub(1))
            .ok_or(CashFlowError::EmptySeries)?;
        let current_total = current
            .last()
            .map(|point| point.amount)
            .ok_or(CashFlowError::EmptySeries)?;
        let previous_total = comparison.amount;
        let comparison_end_date = comparison.date;

        let savings_rate =
            (income > Decimal::ZERO).then(|| (income - spending) / income * Decimal::from(100));
        let sankey = if self.include_sankey {
            Some(sankey::build(self.statement, &current_period).await?)
        } else {
            None
        };

        Ok(CashFlowSummary {
            month: self.month,
            as_of: self.as_of,
            time_zone: self.time_zone.clone(),
            currency: self.statement.family().currency.clone(),
            period: PeriodDates::of(&current_period),
            income,
            spending,
            net_savings: income - spending,
            savings_rate,
            spending_comparison: ComparisonSummary {
                previous_period: PeriodDates::of(&previous_period),
                current_total,
                comparison_total: previous_total,
                comparison_end_date,
                delta: current_total - previous_total,
                current,
                previous,
            },
            sankey,
        })
    }

    /// One point per day of the period: spending so far, summed from the first day.
    async fn cumulative_series(&self, period: &Period) -> Result<Vec<SeriesPoint>, CashFlowError> {
        let daily = self.statement.daily_expense_series(period, None).await?;
        let by_date: std::collections::HashMap<NaiveDate, Decimal> =
            daily.into_iter().map(|day| (day.date, day.total)).collect();
        let mut cumulative = Decimal::ZERO;
        Ok(period
            .start_date()
            .iter_days()
            .take_while(|day| *day <= period.end_date())
            .map(|date| {
                cumulative += by_date.get(&date).copied().unwrap_or_default();
                SeriesPoint {
                    date,
                    amount: cumulative,
                }
            })
            .collect())
    }
}

/// The last day of the month that `date` falls in.
fn end_of_month(date: NaiveDate) -> Result<NaiveDate, CashFlowError> {
    date.with_day(1)
        .and_then(|first| first.checked_add_months(Months::new(1)))
        .and_then(|next| next.pred_opt())
        .ok_or(CashFlowError::DateOutOfRange)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CashFlowSummary {
    pub month: NaiveDate,
    pub as_of: NaiveDate,
    pub time_zone: String,
    pub currency: String,
    pub period: PeriodDates,
    #[serde(with = "plain_decimal")]
    pub income: Decimal,
    #[serde(with = "plain_decimal")]
    pub spending: Decimal,
    #[serde(with = "plain_decimal")]
    pub net_savings: Decimal,
    /// `nil` without income, so the rate is undefined.
    #[serde(with = "plain_decimal::option")]
    pub savings_rate: Option<Decimal>,
    pub spending_comparison: ComparisonSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sankey: Option<Sankey>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComparisonSummary {
    pub previous_period: PeriodDates,
    #[serde(with = "plain_decimal")]
    pub current_total: Decimal,
    #[serde(with = "plain_decimal")]
    pub comparison_total: Decimal,
    pub comparison_end_date: NaiveDate,
    #[serde(with = "plain_decimal")]
    pub delta: Decimal,
    pub current: Vec<SeriesPoint>,
    pub previous: Vec<SeriesPoint>,
}

/// One day of a cumulative series.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeriesPoint {
    pub date: NaiveDate,
    #[serde(with = "plain_decimal")]
    pub amount: Decimal,
}
