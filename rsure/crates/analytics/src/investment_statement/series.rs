//! The statement's series and returns over the *historical* account scope
//! (`InvestmentStatement#value_series`, `#holdings_value_series`, `#gains_series`, `#performance`,
//! `#return_scopes`).
//!
//! The Rails statement caches every series under a key that moves with the data; here each call
//! reads the database.

use std::collections::HashMap;

use engine_balances::chart::{ChartError, ChartSeriesBuilder};
use engine_balances::normalizer::{
    HistoryStart, earliest_history_start_date, trim_to_supported_history,
};
use kernel::money::Money;
use kernel::period::{Period, Series};
use uuid::Uuid;

use super::InvestmentStatement;
use crate::portfolio::performance::{Performance, PerformanceError};
use crate::portfolio::return_scope::ReturnScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeriesKind {
    Value,
    ValuedBalance,
    HoldingsValue,
    Gains,
}

impl InvestmentStatement {
    /// `value_series`: portfolio value (cash and holdings) over the period, in the family currency.
    ///
    /// Charted from the historical account scope, so a disabled broker keeps its history up to its
    /// cut-off date. The last point therefore diverges from `portfolio_value` (visible accounts
    /// only) whenever a disabled account still carries a balance. With `require_valued_balance`
    /// the series is empty unless some day has a balance the rates could value.
    pub async fn value_series(
        &self,
        period: &Period,
        require_valued_balance: bool,
    ) -> Result<Series<Money>, ChartError> {
        let kind = if require_valued_balance {
            SeriesKind::ValuedBalance
        } else {
            SeriesKind::Value
        };
        self.series_of(kind, period).await
    }

    /// `holdings_value_series`: portfolio value minus cash over the period.
    pub async fn holdings_value_series(
        &self,
        period: &Period,
    ) -> Result<Series<Money>, ChartError> {
        self.series_of(SeriesKind::HoldingsValue, period).await
    }

    /// `gains_series`: unrealized gains (market value minus cost basis) over the period.
    pub async fn gains_series(&self, period: &Period) -> Result<Series<Money>, ChartError> {
        self.series_of(SeriesKind::Gains, period).await
    }

    /// Every series is trimmed to the first date any linked account in the scope has history for:
    /// the balance rows before a broker's first snapshot are zeros, and charting them shows a
    /// portfolio that appears from nothing on the day the connection was made. The earliest
    /// start, not the common one, so linking a new broker does not erase the history of an older
    /// one. A period that ends before that start has nothing to chart, and its series is empty.
    async fn series_of(
        &self,
        kind: SeriesKind,
        period: &Period,
    ) -> Result<Series<Money>, ChartError> {
        let scope = self.historical_scope().await?;
        let date_format: Option<String> =
            sqlx::query_scalar("SELECT date_format FROM families WHERE id = $1")
                .bind(self.family.id)
                .fetch_one(&self.db)
                .await?;
        let builder =
            ChartSeriesBuilder::new(scope.account_ids().to_vec(), &self.family.currency, period)
                .account_active_until_dates(scope.active_until_dates().clone())
                .favorable_direction("up")
                .date_format(date_format);
        let series = match kind {
            SeriesKind::Value => builder.balance_series(&self.db).await?,
            SeriesKind::ValuedBalance => {
                builder
                    .balance_series_requiring_valued_balance(&self.db)
                    .await?
            }
            SeriesKind::HoldingsValue => builder.holdings_balance_series(&self.db).await?,
            SeriesKind::Gains => builder.gains_series(&self.db).await?,
        };

        // The trim hands a series back untrimmed when none of its points reach the supported
        // start, as well as when it starts on or after it.
        if let Some(last) = series.values().last()
            && let Some(start) = earliest_history_start_date(&self.db, scope.account_ids()).await?
            && last.date < start
        {
            return Ok(Series::new(
                series.start_date(),
                series.end_date(),
                series.interval(),
                Vec::new(),
                series.favorable_direction(),
            ));
        }
        Ok(trim_to_supported_history(
            &self.db,
            series,
            scope.account_ids(),
            HistoryStart::Earliest,
        )
        .await?)
    }

    /// `performance(period:)`: time- and money-weighted returns, volatility, drawdown and the
    /// drivers breakdown for the investment accounts over `period`.
    ///
    /// The account scope is the historical one, matching `value_series`: a closed or disabled
    /// account keeps its history up to its cut-off date instead of vanishing from the return.
    pub async fn performance(&self, period: Period) -> Result<Performance, PerformanceError> {
        let scope = self.historical_scope().await?;
        Performance::compute(
            &self.db,
            self.family.id,
            &self.family.currency,
            scope.account_ids(),
            period,
            scope.active_until_dates().clone(),
            self.family.today,
        )
        .await
    }

    /// `return_scopes(period:)`: what return method each account's data can support, keyed by
    /// account id. The same historical scope as `performance`, so the per-account breakdown never
    /// omits a contributor to the total it sits beside.
    pub async fn return_scopes(&self, period: &Period) -> sqlx::Result<HashMap<Uuid, ReturnScope>> {
        let scope = self.historical_scope().await?;
        ReturnScope::resolve_all(
            &self.db,
            scope.account_ids(),
            period,
            scope.active_until_dates(),
            self.family.today,
        )
        .await
    }

    /// `family_balance`: an account's balance in the family currency at today's rate, as the
    /// sidebar's balance order reads it; 0 when the currency has no rate.
    pub async fn family_balance(&self, account_id: Uuid) -> sqlx::Result<rust_decimal::Decimal> {
        let rates = self.rates().await?;
        let accounts = self.investment_accounts().await?;
        Ok(accounts
            .iter()
            .find(|account| account.id == account_id)
            .map_or(rust_decimal::Decimal::ZERO, |account| {
                rates.convert(account.balance, &account.currency)
            }))
    }
}
