//! Port of `app/models/portfolio/performance.rb`: the performance metric surface for a set of
//! accounts over a period.
//!
//! A value object: constructed with its boundaries by [`Performance::compute`], which reads the
//! daily series once and answers every question from it. Sure caches the figures under a key that
//! folds in the family's sync times, rate versions and balance rows; the Rust port keeps no such
//! cache (every request computes), so the cache key and its version are not ported.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::period::Period;
use rust_decimal::{Decimal, RoundingStrategy};
use uuid::Uuid;

use crate::portfolio::daily_returns::{DailyReturns, DailyReturnsError, Row, Series};
use crate::portfolio::drivers::{DriverValues, Drivers};
use crate::portfolio::income::{Income, IncomeValues};
use crate::portfolio::return_scope::ReturnScope;
use crate::portfolio::xirr::{Flow, Xirr};

/// The balance rows are calendar daily, so the series includes weekends and holidays as structural
/// zeros. Annualising that by the trading-day convention (252) would overstate the result; the
/// calendar year is the honest divisor for a calendar-daily series.
pub const TRADING_PERIODS_PER_YEAR: f64 = 365.0;

/// Calendar days per year, for turning a day count into a year fraction. The same number as
/// [`TRADING_PERIODS_PER_YEAR`] today and deliberately a separate constant: that one counts return
/// observations, this one counts days.
pub const DAYS_PER_YEAR: f64 = 365.0;

/// Annualising anything shorter produces a number nobody should be shown.
pub const MIN_DAYS_FOR_ANNUALISATION: i64 = 365;

/// Significant digits a chained level keeps. A daily return is a quotient with dozens of digits, so
/// an unrounded level would grow by that much each day. Twenty is more than a float carries.
pub const CHAIN_PRECISION: u32 = 20;

/// Why the figures could not be computed.
#[derive(Debug, thiserror::Error)]
pub enum PerformanceError {
    #[error(transparent)]
    Series(#[from] DailyReturnsError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// A money-weighted solve: the rate and whether it may be one of several.
#[derive(Debug, Clone, Copy)]
struct MoneyWeighted {
    rate: Decimal,
    ambiguous: bool,
}

/// The figures for a set of accounts over a period.
#[derive(Debug, Clone)]
pub struct Performance {
    period: Period,
    currency: String,
    account_ids: Vec<Uuid>,
    daily_returns: DailyReturns,
    series: Series,
    twr: Option<Decimal>,
    annualized_twr: Option<Decimal>,
    mwr: Option<Decimal>,
    annualized_mwr: Option<Decimal>,
    mwr_ambiguous: bool,
    volatility: Option<Decimal>,
    max_drawdown: Option<Decimal>,
    index_series: Vec<(NaiveDate, Decimal)>,
    drivers: DriverValues,
    flows_known: bool,
    rate_missing: bool,
    suppressed_dates: Vec<NaiveDate>,
    day_count: usize,
}

impl Performance {
    /// The requested ids that belong to the family, and only those: neither the daily series nor
    /// the flow classifier filters by family, so this is where the scoping happens.
    pub async fn compute(
        db: &Db,
        family_id: Uuid,
        currency: &str,
        requested_account_ids: &[Uuid],
        period: Period,
        active_until_dates: BTreeMap<Uuid, NaiveDate>,
        today: NaiveDate,
    ) -> Result<Self, PerformanceError> {
        let account_ids: Vec<Uuid> = if requested_account_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 AND id = ANY($2)")
                .bind(family_id)
                .bind(requested_account_ids)
                .fetch_all(db)
                .await?
        };

        let daily_returns = DailyReturns::new(
            account_ids.iter().copied(),
            currency,
            period.clone(),
            active_until_dates,
            today,
        );
        let series = daily_returns.series(db).await?;
        let scopes = ReturnScope::resolve_all(
            db,
            &account_ids,
            &period,
            daily_returns.active_until_dates(),
            today,
        )
        .await?;

        let rows = &series.rows;
        let returns = series.returns();
        let rate_missing = series.rate_missing();
        let drivers = Drivers::new(rows, currency).values();

        // A missing rate makes every ratio unsafe, so the figures are withheld. The drivers are
        // still reported: they are money. Eligibility applies to the whole scope: some account has
        // to hold a balance on two days, or the scope as a whole held nothing and its calendar rows
        // of zeros would chain into a 0% return.
        let time_weighted_supported = scopes.values().any(|scope| scope.balance_days() >= 2);
        let flows_known = scopes
            .values()
            .all(|scope| scope.balance_days() == 0 || scope.supports_money_weighted_return());
        let withhold_time_weighted = rate_missing || !time_weighted_supported;

        let chained = if withhold_time_weighted {
            None
        } else {
            chain(&returns)
        };
        let money_weighted = if rate_missing || !money_weighted_supported(rows, flows_known) {
            None
        } else {
            money_weighted(rows)
        };

        Ok(Self {
            twr: chained,
            annualized_twr: annualize(&period, chained),
            mwr: money_weighted.map(|solve| solve.rate),
            annualized_mwr: annualize(&period, money_weighted.map(|solve| solve.rate)),
            mwr_ambiguous: money_weighted.is_some_and(|solve| solve.ambiguous),
            volatility: if withhold_time_weighted {
                None
            } else {
                annualized_volatility(&returns)
            },
            max_drawdown: if withhold_time_weighted {
                None
            } else {
                drawdown(&returns)
            },
            index_series: if withhold_time_weighted {
                Vec::new()
            } else {
                rebased_index(&returns)
            },
            drivers,
            flows_known,
            rate_missing,
            suppressed_dates: rows
                .iter()
                .filter(|row| row.suppressed)
                .map(|row| row.date)
                .collect(),
            day_count: rows.len(),
            period,
            currency: currency.to_string(),
            account_ids,
            daily_returns,
            series,
        })
    }

    pub fn period(&self) -> &Period {
        &self.period
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    pub fn account_ids(&self) -> &[Uuid] {
        &self.account_ids
    }

    /// Chained daily returns, as a fraction (0.21 == 21%). `None` when there is nothing to report
    /// or a rate is missing.
    pub fn time_weighted_return(&self) -> Option<Decimal> {
        self.twr
    }

    /// `None` below [`MIN_DAYS_FOR_ANNUALISATION`].
    pub fn annualized_time_weighted_return(&self) -> Option<Decimal> {
        self.annualized_twr
    }

    /// The money-weighted return over the period, as a fraction. `None` when the scope cannot
    /// support it, or XIRR could not solve.
    pub fn money_weighted_return(&self) -> Option<Decimal> {
        self.mwr
    }

    /// The annualised money-weighted return, `None` below [`MIN_DAYS_FOR_ANNUALISATION`], exactly as
    /// the annualised time-weighted figure is.
    pub fn annualized_money_weighted_return(&self) -> Option<Decimal> {
        self.annualized_mwr
    }

    /// True when the money-weighted return's flows change sign more than once, so more than one rate
    /// may solve them. The figure is still reported. False whenever the rate is withheld.
    pub fn money_weighted_return_ambiguous(&self) -> bool {
        self.mwr_ambiguous
    }

    /// Annualised standard deviation of daily returns.
    pub fn volatility(&self) -> Option<Decimal> {
        self.volatility
    }

    /// Largest peak-to-trough fall of the chained index, as a positive fraction.
    pub fn max_drawdown(&self) -> Option<Decimal> {
        self.max_drawdown
    }

    /// `[(date, index)]` rebased on a base of 100, where the first point is the level after the
    /// first return (100 * (1 + r1)), not the base itself.
    pub fn index_series(&self) -> &[(NaiveDate, Decimal)] {
        &self.index_series
    }

    pub fn drivers(&self) -> &DriverValues {
        &self.drivers
    }

    /// True when every account holding a balance in the period is trade tracked, so every external
    /// flow is on record and the chained figures remove them: a time-weighted return. False when
    /// any account's flows are unknown, so the same figures are a change in value, and the UI must
    /// not call them time-weighted.
    pub fn flows_known(&self) -> bool {
        self.flows_known
    }

    /// True when a currency pair had no rate anywhere in the period, in which case every return
    /// figure is withheld and the UI must say why rather than showing a parity-converted number.
    pub fn rate_missing(&self) -> bool {
        self.rate_missing
    }

    /// Days that contribute no return: a zero or negative denominator, or a journal the series could
    /// not value.
    pub fn suppressed_dates(&self) -> &[NaiveDate] {
        &self.suppressed_dates
    }

    pub fn any(&self) -> bool {
        !self.account_ids.is_empty() && self.day_count > 0
    }

    /// The raw series, for callers that want it.
    pub fn series(&self) -> &Series {
        &self.series
    }

    pub fn daily_returns(&self) -> &DailyReturns {
        &self.daily_returns
    }

    /// Dividend and interest income by calendar month, by security, and the fees over the same rows.
    /// Read from the series this instance holds, with `by_security` from a query of its own. The
    /// fee ratio is a percentage, so it is withheld on the same terms as the returns: with a rate
    /// missing, fees and value cover only the currencies that converted.
    pub async fn income(&self, db: &Db) -> Result<IncomeValues, PerformanceError> {
        let by_security = self.daily_returns.income_by_security(db).await?;
        let mut values = Income::new(&self.series.rows, by_security).values();
        if self.series.rate_missing() {
            values.fee_ratio = None;
        }
        Ok(values)
    }
}

/// One day's growth applied to a level, rounded to [`CHAIN_PRECISION`] significant digits. Every
/// chained figure goes through here, so they agree on the level they read, and none grows without
/// bound.
fn compound(level: Decimal, r: Decimal) -> Decimal {
    let next = level * (Decimal::ONE + r);
    next.round_sf_with_strategy(CHAIN_PRECISION, RoundingStrategy::MidpointAwayFromZero)
        .unwrap_or(next)
}

fn chain(returns: &[(NaiveDate, Decimal)]) -> Option<Decimal> {
    if returns.is_empty() {
        return None;
    }
    let level = returns
        .iter()
        .fold(Decimal::ONE, |level, (_, r)| compound(level, *r));
    Some(level - Decimal::ONE)
}

fn decimal_from_float(value: f64) -> Option<Decimal> {
    Decimal::from_scientific(&format!("{value:e}"))
        .ok()
        .or_else(|| format!("{value:.28}").parse().ok())
}

/// Float for the fractional root: a decimal has no non-integer power. The figure is shown to
/// 0.01%, far inside a float's precision.
fn annualize(period: &Period, chained: Option<Decimal>) -> Option<Decimal> {
    let chained = chained?;
    if period.days() < MIN_DAYS_FOR_ANNUALISATION {
        return None;
    }
    let years = period.days() as f64 / DAYS_PER_YEAR;
    let growth: f64 = (Decimal::ONE + chained).try_into().ok()?;
    // A total loss (growth 0) annualises to -1. Losing more than everything has no real root.
    if growth < 0.0 {
        return None;
    }
    decimal_from_float(growth.powf(1.0 / years) - 1.0)
}

/// A money-weighted return over several accounts is only as good as the flows of every account in
/// it. A day suppressed for a journal the series could not value withholds it too: that journal's
/// flow is missing from the sum while its value moved the close.
fn money_weighted_supported(rows: &[Row], flows_known: bool) -> bool {
    rows.len() >= 2 && !rows.iter().any(|row| row.unvalued_journal) && flows_known
}

/// The opening value is the investor's first outlay; every flow follows, external flows and the
/// value an account brought into or carried out of the scope; the closing value is what they could
/// walk away with. Solved over the period, not the year, so the figure is the return over the period.
///
/// The closing value is dated at the end of the last row's day, which is the start of the next: N
/// rows are N days of exposure.
fn money_weighted(rows: &[Row]) -> Option<MoneyWeighted> {
    let (first, last) = (rows.first()?, rows.last()?);
    let closing_date = last.date + chrono::Duration::days(1);
    let span_in_days = (closing_date - first.date).num_days();
    if span_in_days <= 0 {
        return None;
    }

    let to_float = |value: Decimal| -> f64 { value.try_into().unwrap_or(0.0) };
    let mut flows = Vec::new();
    if !first.value_open.is_zero() {
        flows.push(Flow {
            date: first.date,
            amount: -to_float(first.value_open),
        });
    }
    for row in rows {
        let flow = row.external_flow + row.composition_flow;
        if flow.is_zero() {
            continue;
        }
        flows.push(Flow {
            date: row.date,
            amount: -to_float(flow),
        });
    }
    if !last.value_close.is_zero() {
        flows.push(Flow {
            date: closing_date,
            amount: to_float(last.value_close),
        });
    }

    let xirr = Xirr::new(flows, span_in_days as f64).ok()?;
    let rate = xirr.rate().ok()?;
    Some(MoneyWeighted {
        rate,
        ambiguous: xirr.ambiguous(),
    })
}

/// Float for the square root, as annualising is for its fractional root.
fn annualized_volatility(returns: &[(NaiveDate, Decimal)]) -> Option<Decimal> {
    let values: Vec<f64> = returns
        .iter()
        .map(|(_, r)| f64::try_from(*r).unwrap_or(0.0))
        .collect();
    if values.len() < 2 {
        return None;
    }
    let count = values.len() as f64;
    let mean = values.iter().sum::<f64>() / count;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (count - 1.0);
    if variance < 0.0 {
        return None;
    }
    decimal_from_float(variance.sqrt() * TRADING_PERIODS_PER_YEAR.sqrt())
}

fn drawdown(returns: &[(NaiveDate, Decimal)]) -> Option<Decimal> {
    if returns.is_empty() {
        return None;
    }
    let mut peak = Decimal::ONE;
    let mut level = Decimal::ONE;
    let mut worst = Decimal::ZERO;
    for (_, r) in returns {
        level = compound(level, *r);
        if level > peak {
            peak = level;
        }
        if !(peak.is_sign_positive() && !peak.is_zero()) {
            continue;
        }
        let fall = (peak - level) / peak;
        if fall > worst {
            worst = fall;
        }
    }
    Some(worst)
}

fn rebased_index(returns: &[(NaiveDate, Decimal)]) -> Vec<(NaiveDate, Decimal)> {
    let mut level = Decimal::ONE_HUNDRED;
    returns
        .iter()
        .map(|(date, r)| {
            level = compound(level, *r);
            (*date, level)
        })
        .collect()
}
