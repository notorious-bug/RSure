//! What `Portfolio::SectionRegistry` reads off the statement for the portfolio page: the six KPI
//! figures, the six return figures and the index chart's series. The views only format them.

use analytics::investment_statement::InvestmentStatement;
use analytics::portfolio::performance::Performance;
use chrono::Duration;
use kernel::money::Money;
use kernel::period::{Period, Series, Trend};
use rust_decimal::Decimal;

/// `kpis`: the figures of the KPI row. A figure built from converted balances is None when no
/// investment account converts into the family currency: it would be a zero that reads as a real
/// one, so the card shows "not enough data" instead.
#[derive(Debug, Clone)]
pub struct Kpis {
    pub value: Option<Money>,
    pub value_unconvertible: usize,
    pub day_change: Option<Trend<Money>>,
    pub day_change_coverage: (usize, usize),
    pub unrealized: Option<Trend<Money>>,
    pub unrealized_missing_cost_basis: usize,
    pub unrealized_unconvertible: usize,
    pub period_return: Option<Trend<Money>>,
    pub period_return_unconvertible: usize,
    pub period_return_unpriced: usize,
    pub net_contributions: Option<Money>,
    pub income: Option<Money>,
}

impl Kpis {
    pub async fn read(statement: &InvestmentStatement, period: &Period) -> anyhow::Result<Self> {
        let accounts = statement.investment_accounts().await?;
        let value_unconvertible = statement.portfolio_value_unconvertible_count().await?;
        let unavailable = value_unconvertible == accounts.len();
        Ok(Self {
            value: if unavailable {
                None
            } else {
                Some(statement.portfolio_value_money().await?)
            },
            value_unconvertible,
            day_change: if unavailable {
                None
            } else {
                statement.day_change().await?
            },
            day_change_coverage: statement.day_change_coverage().await?,
            unrealized: if unavailable {
                None
            } else {
                statement.unrealized_gains_trend().await?
            },
            unrealized_missing_cost_basis: statement.unrealized_missing_cost_basis_count().await?,
            unrealized_unconvertible: statement.unrealized_unconvertible_count().await?,
            period_return: statement.period_return_trend(period).await?,
            period_return_unconvertible: statement
                .period_return_unconvertible_count(period)
                .await?,
            period_return_unpriced: statement.period_return_unpriced_count(period).await?,
            net_contributions: if unavailable {
                None
            } else {
                Some(statement.net_contributions(period).await?)
            },
            income: if unavailable {
                None
            } else {
                Some(statement.totals(period).await?.total_income())
            },
        })
    }
}

/// `returns`: the six return figures read off one `Performance`. Each may be None: a zero return
/// and no return are different statements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Returns {
    pub twr: Option<Decimal>,
    pub annualized_twr: Option<Decimal>,
    pub mwr: Option<Decimal>,
    pub annualized_mwr: Option<Decimal>,
    pub volatility: Option<Decimal>,
    pub max_drawdown: Option<Decimal>,
}

impl Returns {
    pub fn of(performance: &Performance) -> Self {
        Self {
            twr: performance.time_weighted_return(),
            annualized_twr: performance.annualized_time_weighted_return(),
            mwr: performance.money_weighted_return(),
            annualized_mwr: performance.annualized_money_weighted_return(),
            volatility: performance.volatility(),
            max_drawdown: performance.max_drawdown(),
        }
    }
}

/// `index_chart_series`: the flow-adjusted index as a series a chart can draw, or None when the
/// period has fewer than two points to join.
///
/// The levels are rebased on 100, so the values are plain decimals rather than money. They are
/// rounded to two places here, because nothing downstream will: a chained level is a long
/// division result and the chart's hover would read every digit. The levels start after the first
/// day's return, so the base of 100 is drawn the day before, where the first day's move starts
/// from. Nothing precedes the base, so it reads as no change.
pub fn index_chart_series(
    performance: &Performance,
    date_format: Option<&str>,
    interval: &str,
) -> Option<Series<Decimal>> {
    let levels = performance.index_series();
    if levels.len() < 2 {
        return None;
    }
    let base = (levels[0].0 - Duration::days(1), Decimal::ONE_HUNDRED);
    let points: Vec<_> = std::iter::once(base)
        .chain(
            levels
                .iter()
                .map(|(date, level)| (*date, level.round_dp(2))),
        )
        .collect();
    let mut series = Series::from_raw_values(points, interval, date_format).ok()?;
    series.flatten_first_trend();
    Some(series)
}
