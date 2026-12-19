//! `Balance::ChartSeriesBuilder`: the daily balance of one or more accounts over a period,
//! converted to a currency, as the series the charts draw.
//!
//! The queries are Sure's own (see [`crate::chart_sql`]): for each date, every account's latest
//! balance on or before it, times the account's flows factor and the rate to the target currency.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::Period;
use kernel::period::{Series, SeriesValue, Trend};
use rust_decimal::Decimal;
use sqlx::FromRow;
use uuid::Uuid;

use crate::chart_sql::{BALANCE_SQL, GAINS_SQL};

#[derive(Debug, thiserror::Error)]
pub enum ChartError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    /// Strict conversion found an account with no usable rate on a date.
    #[error("no exchange rate from {from_currency} to {to_currency} on {date}")]
    MissingRate {
        from_currency: String,
        to_currency: String,
        date: NaiveDate,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Balance,
    Cash,
    Holdings,
}

#[derive(Debug, FromRow)]
struct BalanceRow {
    date: NaiveDate,
    has_valued_balance: bool,
    missing_currencies: Option<Vec<String>>,
    end_balance: Decimal,
    end_cash_balance: Decimal,
    end_holdings_balance: Decimal,
    start_balance: Decimal,
    start_cash_balance: Decimal,
    start_holdings_balance: Decimal,
}

#[derive(Debug, FromRow)]
struct GainsRow {
    date: NaiveDate,
    end_gains: Decimal,
    start_gains: Decimal,
}

#[derive(Debug, Clone)]
pub struct ChartSeriesBuilder {
    account_ids: Vec<Uuid>,
    currency: String,
    start_date: NaiveDate,
    end_date: NaiveDate,
    interval: String,
    favorable_direction: String,
    account_active_until_dates: BTreeMap<Uuid, NaiveDate>,
    strict_currency_conversion: bool,
    date_format: Option<String>,
}

impl ChartSeriesBuilder {
    pub fn new(account_ids: Vec<Uuid>, currency: &str, period: &Period) -> Self {
        Self {
            account_ids,
            currency: currency.to_string(),
            start_date: period.start_date(),
            end_date: period.end_date(),
            interval: period.interval().to_string(),
            favorable_direction: "up".to_string(),
            account_active_until_dates: BTreeMap::new(),
            strict_currency_conversion: false,
            date_format: None,
        }
    }

    pub fn interval(mut self, interval: &str) -> Self {
        self.interval = interval.to_string();
        self
    }

    /// `"down"` for liabilities: a decrease is good, and the values are shown positive.
    pub fn favorable_direction(mut self, direction: &str) -> Self {
        self.favorable_direction = direction.to_string();
        self
    }

    /// Accounts that stop counting after a date (disabled or closed accounts).
    pub fn account_active_until_dates(mut self, dates: BTreeMap<Uuid, NaiveDate>) -> Self {
        self.account_active_until_dates = dates;
        self
    }

    /// Fail on a missing exchange rate instead of leaving the account out of the day's sum.
    pub fn strict_currency_conversion(mut self, strict: bool) -> Self {
        self.strict_currency_conversion = strict;
        self
    }

    /// The family's `date_format`, for the formatted dates.
    pub fn date_format(mut self, format: Option<String>) -> Self {
        self.date_format = format;
        self
    }

    pub async fn balance_series(&self, db: &Db) -> Result<Series<Money>, ChartError> {
        self.build(db, Column::Balance, false).await
    }

    /// The balance series, empty unless some day has a balance the rates could value: a day on
    /// which every account is left out of the sum would otherwise chart as a run of zeros.
    pub async fn balance_series_requiring_valued_balance(
        &self,
        db: &Db,
    ) -> Result<Series<Money>, ChartError> {
        self.build(db, Column::Balance, true).await
    }

    /// Currencies the balance series leaves out of at least one of its days: an account holds a
    /// balance then and there is no usable rate to convert it.
    pub async fn missing_currencies(&self, db: &Db) -> Result<Vec<String>, ChartError> {
        let mut currencies: Vec<String> = self
            .balance_rows(db)
            .await?
            .into_iter()
            .flat_map(|row| row.missing_currencies.unwrap_or_default())
            .collect();
        currencies.sort();
        currencies.dedup();
        Ok(currencies)
    }

    pub async fn cash_balance_series(&self, db: &Db) -> Result<Series<Money>, ChartError> {
        self.build(db, Column::Cash, false).await
    }

    pub async fn holdings_balance_series(&self, db: &Db) -> Result<Series<Money>, ChartError> {
        self.build(db, Column::Holdings, false).await
    }

    /// Unrealized gains: market value minus cost basis over the latest holding per security.
    pub async fn gains_series(&self, db: &Db) -> Result<Series<Money>, ChartError> {
        let rows: Vec<GainsRow> = sqlx::query_as(GAINS_SQL)
            .bind(self.start_date)
            .bind(self.end_date)
            .bind(&self.interval)
            .bind(&self.currency)
            .bind(self.active_until_json())
            .bind(&self.account_ids)
            .fetch_all(db)
            .await?;
        let values = rows
            .into_iter()
            .map(|row| self.point(row.date, row.end_gains, row.start_gains))
            .collect();
        Ok(self.series(values))
    }

    fn active_until_json(&self) -> String {
        let map: serde_json::Map<String, serde_json::Value> = self
            .account_active_until_dates
            .iter()
            .map(|(id, date)| (id.to_string(), serde_json::Value::String(date.to_string())))
            .collect();
        serde_json::Value::Object(map).to_string()
    }

    fn sign_multiplier(&self) -> i32 {
        if self.favorable_direction == "down" {
            -1
        } else {
            1
        }
    }

    fn money(&self, amount: Decimal) -> Money {
        Money::new(amount, &self.currency)
    }

    fn point(&self, date: NaiveDate, current: Decimal, previous: Decimal) -> SeriesValue<Money> {
        SeriesValue {
            date,
            date_formatted: Series::<Money>::format_date(date, self.date_format.as_deref()),
            value: self.money(current),
            trend: Trend::new(
                self.money(current),
                Some(self.money(previous)),
                Some(&self.favorable_direction),
            ),
        }
    }

    fn series(&self, values: Vec<SeriesValue<Money>>) -> Series<Money> {
        Series::new(
            self.start_date,
            self.end_date,
            &self.interval,
            values,
            &self.favorable_direction,
        )
    }

    async fn balance_rows(&self, db: &Db) -> Result<Vec<BalanceRow>, ChartError> {
        Ok(sqlx::query_as(BALANCE_SQL)
            .bind(self.start_date)
            .bind(self.end_date)
            .bind(&self.interval)
            .bind(&self.currency)
            .bind(self.sign_multiplier())
            .bind(self.active_until_json())
            .bind(&self.account_ids)
            .fetch_all(db)
            .await?)
    }

    async fn build(
        &self,
        db: &Db,
        column: Column,
        require_valued_balance: bool,
    ) -> Result<Series<Money>, ChartError> {
        let mut rows = self.balance_rows(db).await?;
        if require_valued_balance && rows.iter().all(|row| !row.has_valued_balance) {
            rows.clear();
        }
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            if self.strict_currency_conversion
                && let Some(from_currency) = row
                    .missing_currencies
                    .as_ref()
                    .and_then(|currencies| currencies.iter().min().cloned())
            {
                return Err(ChartError::MissingRate {
                    from_currency,
                    to_currency: self.currency.clone(),
                    date: row.date,
                });
            }
            let (current, previous) = match column {
                Column::Balance => (row.end_balance, row.start_balance),
                Column::Cash => (row.end_cash_balance, row.start_cash_balance),
                Column::Holdings => (row.end_holdings_balance, row.start_holdings_balance),
            };
            values.push(self.point(row.date, current, previous));
        }
        Ok(self.series(values))
    }
}
