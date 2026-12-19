//! Port of `app/models/portfolio/realized_gains.rb`: realised profit and loss over time, by month.
//!
//! This is not a return figure: a return answers "how did the money perform", this answers "what was
//! realised, and when". Four rules:
//!
//! 1. A transfer out is not a sale. Both carry a negative quantity, so the internal movement labels
//!    (deliberately narrower than a transaction's: an "Exchange" can dispose of an appreciated
//!    asset) are left out in SQL.
//! 2. A realised gain is fixed on the day of the sale, so it converts into the target currency at
//!    that day's rate, never today's.
//! 3. A missing rate is not a rate of 1, nor a rate from any date. The sale's rate is the one stored
//!    for its date, else the nearest earlier one inside the lookback window; a disposal with none is
//!    reported in [`RealizedGains::excluded_trades`].
//! 4. A disposal with no measurable gain is not a zero gain. Those are excluded and counted.

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Duration, NaiveDate};
use kernel::db::Db;
use kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::trade_helpers::INTERNAL_MOVEMENT_LABELS;
use crate::trade::{TradeRecord, preload_basis_holdings, preload_exchange_rates};

/// One calendar month of realised activity. `losses` is a positive magnitude; `net` carries the
/// sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    pub month: NaiveDate,
    pub gains: Decimal,
    pub losses: Decimal,
    pub trade_count: usize,
}

impl Bucket {
    pub fn net(&self) -> Decimal {
        self.gains - self.losses
    }
}

/// Why a disposal could not be measured, in a stable order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Exclusion {
    /// `Trade#realized_gain_loss` returned nothing: no cost basis at or before the sale, or no rate
    /// to convert the proceeds into the basis.
    GainUnknown,
    /// The gain is known, but there is no rate on or shortly before the sale date to convert it
    /// into the target currency.
    MissingExchangeRate,
}

impl Exclusion {
    pub const ALL: [Exclusion; 2] = [Exclusion::GainUnknown, Exclusion::MissingExchangeRate];

    pub fn key(self) -> &'static str {
        match self {
            Exclusion::GainUnknown => "gain_unknown",
            Exclusion::MissingExchangeRate => "missing_exchange_rate",
        }
    }
}

/// The measured result for a set of accounts over a period.
#[derive(Debug, Clone, Default)]
pub struct RealizedGains {
    buckets: Vec<Bucket>,
    exclusions: Vec<Exclusion>,
}

impl RealizedGains {
    /// Measure the disposals of `account_ids` in `period`, converting each gain into `currency`.
    /// `active_until_dates` is `{ account_id => last active date }` for disabled accounts: a disposal
    /// after that date does not count.
    pub async fn measure(
        db: &Db,
        account_ids: &[Uuid],
        period: &Period,
        currency: &str,
        active_until_dates: &BTreeMap<Uuid, NaiveDate>,
    ) -> sqlx::Result<Self> {
        let trades = sell_trades(db, account_ids, period, active_until_dates).await?;

        let mut gains = Vec::with_capacity(trades.len());
        for trade in &trades {
            gains.push(trade.realized_gain_loss(db).await?);
        }
        let rates = target_rates(db, &trades, &gains, currency).await?;

        let mut rows: Vec<(NaiveDate, Decimal)> = Vec::new();
        let mut exclusions = Vec::new();
        for (trade, gain) in trades.iter().zip(gains) {
            // Rule 4: not a zero gain.
            let Some(gain) = gain else {
                exclusions.push(Exclusion::GainUnknown);
                continue;
            };
            let value = gain.value();
            let date = trade.entry.date.unwrap_or_default();
            // Rules 2 and 3: the sale date's rate, and nothing, never 1, when there is none.
            let from = value.currency().iso_code.as_str();
            let amount = if from == currency {
                Some(value.amount())
            } else {
                rates
                    .get(&(from.to_string(), date))
                    .map(|rate| value.amount() * rate)
            };
            match amount {
                Some(amount) => rows.push((date, amount)),
                None => exclusions.push(Exclusion::MissingExchangeRate),
            }
        }

        let mut by_month: BTreeMap<NaiveDate, Vec<Decimal>> = BTreeMap::new();
        for (date, amount) in rows {
            let month = date.with_day(1).unwrap_or(date);
            by_month.entry(month).or_default().push(amount);
        }
        let buckets = by_month
            .into_iter()
            .map(|(month, amounts)| Bucket {
                month,
                gains: amounts
                    .iter()
                    .filter(|a| a.is_sign_positive() && !a.is_zero())
                    .sum(),
                losses: amounts
                    .iter()
                    .filter(|a| a.is_sign_negative() && !a.is_zero())
                    .map(|a| -*a)
                    .sum(),
                trade_count: amounts.len(),
            })
            .collect();

        Ok(Self {
            buckets,
            exclusions,
        })
    }

    /// Months with realised activity, oldest first. A month with no disposals is absent rather than
    /// a zero: an empty month and a break-even month are different facts.
    pub fn buckets(&self) -> &[Bucket] {
        &self.buckets
    }

    pub fn total_gains(&self) -> Decimal {
        self.buckets.iter().map(|bucket| bucket.gains).sum()
    }

    pub fn total_losses(&self) -> Decimal {
        self.buckets.iter().map(|bucket| bucket.losses).sum()
    }

    pub fn net(&self) -> Decimal {
        self.total_gains() - self.total_losses()
    }

    pub fn trade_count(&self) -> usize {
        self.buckets.iter().map(|bucket| bucket.trade_count).sum()
    }

    /// The count per reason, omitting reasons with no trades, so a total that leaves disposals out
    /// can say so.
    pub fn excluded_trades(&self) -> Vec<(Exclusion, usize)> {
        Exclusion::ALL
            .into_iter()
            .filter_map(|reason| {
                let count = self.exclusions.iter().filter(|r| **r == reason).count();
                (count > 0).then_some((reason, count))
            })
            .collect()
    }

    pub fn excluded_trade_count(&self) -> usize {
        self.exclusions.len()
    }

    /// True when there is anything to report, excluded disposals included: a period whose every
    /// disposal was unmeasurable has no buckets, and that is the case a caller must not hide.
    pub fn any(&self) -> bool {
        !self.buckets.is_empty() || self.excluded_trade_count() > 0
    }
}

/// The sales in the period on live entries, internal movements left out, after each account's
/// cut-off.
async fn sell_trades(
    db: &Db,
    account_ids: &[Uuid],
    period: &Period,
    active_until_dates: &BTreeMap<Uuid, NaiveDate>,
) -> sqlx::Result<Vec<TradeRecord>> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT entries.id, entries.account_id, entries.date FROM trades \
         JOIN entries ON entries.entryable_type = 'Trade' AND entries.entryable_id = trades.id \
         WHERE entries.account_id = ANY($1) AND entries.date BETWEEN $2 AND $3 \
           AND entries.excluded = false AND trades.qty < 0 \
           AND (trades.investment_activity_label IS NULL \
                OR trades.investment_activity_label <> ALL($4)) \
         ORDER BY entries.date, entries.created_at, entries.id",
    )
    .bind(account_ids)
    .bind(period.start_date())
    .bind(period.end_date())
    .bind(
        INTERNAL_MOVEMENT_LABELS
            .iter()
            .map(|label| (*label).to_string())
            .collect::<Vec<_>>(),
    )
    .fetch_all(db)
    .await?;

    let mut trades = Vec::new();
    for (entry_id, account_id, date) in rows {
        // A disabled account stops contributing on its cut-off date.
        if active_until_dates
            .get(&account_id)
            .is_some_and(|cutoff| date > *cutoff)
        {
            continue;
        }
        trades.push(TradeRecord::find(db, entry_id).await?);
    }
    preload_basis_holdings(db, &mut trades).await?;
    preload_exchange_rates(db, &mut trades).await?;
    Ok(trades)
}

/// `{ (from_currency, date) => rate }` for every foreign gain, in one query: the rate on the sale
/// date, else the nearest earlier one inside the lookback window. A pair with none is absent.
async fn target_rates(
    db: &Db,
    trades: &[TradeRecord],
    gains: &[Option<crate::holding::Trend>],
    currency: &str,
) -> sqlx::Result<HashMap<(String, NaiveDate), Decimal>> {
    let mut wanted: Vec<(String, NaiveDate)> = Vec::new();
    for (trade, gain) in trades.iter().zip(gains) {
        let Some(gain) = gain else { continue };
        let from = gain.value().currency().iso_code.clone();
        if from != currency {
            let key = (from, trade.entry.date.unwrap_or_default());
            if !wanted.contains(&key) {
                wanted.push(key);
            }
        }
    }
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }

    let froms: Vec<String> = wanted.iter().map(|(from, _)| from.clone()).collect();
    let earliest = wanted
        .iter()
        .map(|(_, date)| *date)
        .min()
        .unwrap_or_default()
        - Duration::days(NEAREST_RATE_LOOKBACK_DAYS);
    let latest = wanted
        .iter()
        .map(|(_, date)| *date)
        .max()
        .unwrap_or_default();
    let stored: Vec<(String, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT from_currency, date, rate FROM exchange_rates \
         WHERE from_currency = ANY($1) AND to_currency = $2 AND date BETWEEN $3 AND $4 \
         ORDER BY date DESC",
    )
    .bind(&froms)
    .bind(currency)
    .bind(earliest)
    .bind(latest)
    .fetch_all(db)
    .await?;

    let mut rates = HashMap::new();
    for (from, date) in wanted {
        let lower = date - Duration::days(NEAREST_RATE_LOOKBACK_DAYS);
        let nearest = stored.iter().find(|(stored_from, stored_date, _)| {
            *stored_from == from && *stored_date <= date && *stored_date >= lower
        });
        if let Some((_, _, rate)) = nearest {
            rates.insert((from, date), *rate);
        }
    }
    Ok(rates)
}
