//! Port of `app/models/portfolio/income.rb` and `income_by_security.rb`: dividend and interest income
//! over a period, by the month it was paid, and the fees charged against the same scope.
//!
//! This is a regrouping of rows that already exist, not a new measurement. The daily rows carry
//! `income` and `fees` already classified by the flow classifier and converted at the day each was
//! paid; [`crate::portfolio::drivers::Drivers`] sums the same fields over the whole period and this
//! groups them by calendar month, so the two agree by construction.
//!
//! What it does not do is attribute income to a security: the daily rows are scope-wide. The
//! per-security amounts come from [`crate::portfolio::daily_returns::DailyReturns::income_by_security`],
//! and [`IncomeBySecurity`] keeps what it cannot name as a remainder.

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, NaiveDate};
use kernel::db::Db;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::portfolio::daily_returns::Row;

/// One calendar month in which income was paid. A month that paid nothing is absent rather than
/// present as a zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bucket {
    /// ISO 8601 date of the first of the month, a string so it reads the same from every cache.
    pub month: String,
    pub amount: Decimal,
}

/// The plain values a cached performance keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomeValues {
    pub buckets: Vec<Bucket>,
    pub total: Decimal,
    pub fees: Decimal,
    pub average_value: Decimal,
    pub fee_ratio: Option<Decimal>,
    pub by_security: HashMap<String, Decimal>,
}

/// Income over the rows of a daily series.
#[derive(Debug, Clone)]
pub struct Income<'a> {
    rows: &'a [Row],
    by_security: HashMap<String, Decimal>,
}

impl<'a> Income<'a> {
    pub fn new(rows: &'a [Row], by_security: HashMap<String, Decimal>) -> Self {
        Self { rows, by_security }
    }

    /// Months with income, oldest first. A month with activity is kept even when it nets to zero or
    /// negative; a month in which no income row is non-zero is a month that paid nothing.
    ///
    /// Activity is read from the daily rows, which already net each day's income, so a payout and
    /// its reversal on the same day leave that day at zero and a month whose only income was such a
    /// pair is absent. The buckets still sum to the total.
    pub fn buckets(&self) -> Vec<(NaiveDate, Decimal)> {
        let mut months: BTreeMap<NaiveDate, Vec<Decimal>> = BTreeMap::new();
        for row in self.rows {
            let month = row.date.with_day(1).unwrap_or(row.date);
            months.entry(month).or_default().push(row.income);
        }
        months
            .into_iter()
            .filter(|(_, incomes)| incomes.iter().any(|income| !income.is_zero()))
            .map(|(month, incomes)| (month, incomes.into_iter().sum()))
            .collect()
    }

    pub fn total(&self) -> Decimal {
        self.rows.iter().map(|row| row.income).sum()
    }

    /// Charges are positive; a "Fee" rebate is a fee with a negative amount. A fee is not negative
    /// income: folding it into a bar would hide what a payout cost inside the payout.
    pub fn fees(&self) -> Decimal {
        self.rows.iter().map(|row| row.fees).sum()
    }

    /// Whether the period paid any income. Fees alone do not count: this gates the income chart.
    pub fn any(&self) -> bool {
        !self.buckets().is_empty()
    }

    /// The mean of the period's daily closing values: the denominator of [`Income::fee_ratio`], and
    /// the mean rather than either end because the ratio asks what holding this cost relative to
    /// what was held.
    ///
    /// Limitation: a day before the portfolio's first balance row has a value of zero, so a period
    /// that opens before the portfolio existed averages those zeros in, which lowers the
    /// denominator and inflates the ratio.
    pub fn average_value(&self) -> Decimal {
        if self.rows.is_empty() {
            return Decimal::ZERO;
        }
        let sum: Decimal = self.rows.iter().map(|row| row.value_close).sum();
        sum / Decimal::from(self.rows.len())
    }

    /// Fees over the period's average value, as a fraction (0.01 == 1%), for the whole period, not
    /// annualised. `None` when the period held no value to divide by.
    pub fn fee_ratio(&self) -> Option<Decimal> {
        let average = self.average_value();
        (average.is_sign_positive() && !average.is_zero()).then(|| self.fees() / average)
    }

    pub fn values(&self) -> IncomeValues {
        IncomeValues {
            buckets: self
                .buckets()
                .into_iter()
                .map(|(month, amount)| Bucket {
                    month: month.to_string(),
                    amount,
                })
                .collect(),
            total: self.total(),
            fees: self.fees(),
            average_value: self.average_value(),
            fee_ratio: self.fee_ratio(),
            by_security: self.by_security.clone(),
        }
    }
}

/// One security that paid income.
#[derive(Debug, Clone, PartialEq)]
pub struct SecurityRow {
    pub security_id: Uuid,
    pub ticker: Option<String>,
    pub amount: Decimal,
}

/// Income by the security that paid it. A dividend names a security only when the provider recorded
/// one, so whatever cannot be named is kept as `unattributed` (total - attributed) and the table adds
/// up to `total`. Built from plain values, so it survives a cached performance.
#[derive(Debug, Clone)]
pub struct IncomeBySecurity {
    amounts: HashMap<Uuid, Decimal>,
    total: Decimal,
    rows: Vec<SecurityRow>,
}

impl IncomeBySecurity {
    /// Keyed by the id as the uuid type casts it, so two spellings of one id are summed. An id that
    /// is not a uuid has no key and stays in the unattributed remainder, as does one with no
    /// security row in this install.
    pub async fn load(
        db: &Db,
        amounts: &HashMap<String, Decimal>,
        total: Decimal,
    ) -> sqlx::Result<Self> {
        let mut keyed: HashMap<Uuid, Decimal> = HashMap::new();
        for (id, amount) in amounts {
            if let Some(key) = canonical_id(id) {
                *keyed.entry(key).or_default() += *amount;
            }
        }

        let mut rows = Vec::new();
        if !keyed.is_empty() {
            // Securities are global and the ids come from this family's own entries.
            let ids: Vec<Uuid> = keyed.keys().copied().collect();
            let securities: Vec<(Uuid, Option<String>)> =
                sqlx::query_as("SELECT id, ticker FROM securities WHERE id = ANY($1)")
                    .bind(&ids)
                    .fetch_all(db)
                    .await?;
            rows = securities
                .into_iter()
                .map(|(id, ticker)| SecurityRow {
                    security_id: id,
                    ticker,
                    amount: keyed[&id],
                })
                .collect();
            // Largest first, then by ticker and id for a stable order.
            rows.sort_by(|a, b| {
                b.amount
                    .cmp(&a.amount)
                    .then_with(|| a.ticker.cmp(&b.ticker))
                    .then_with(|| a.security_id.to_string().cmp(&b.security_id.to_string()))
            });
        }
        Ok(Self {
            amounts: keyed,
            total,
            rows,
        })
    }

    pub fn total(&self) -> Decimal {
        self.total
    }

    /// An id with no security is not a row; it is part of the unattributed remainder.
    pub fn rows(&self) -> &[SecurityRow] {
        &self.rows
    }

    /// Zero when nothing is attributed to the security.
    pub fn amount_for(&self, security_id: Uuid) -> Decimal {
        self.amounts.get(&security_id).copied().unwrap_or_default()
    }

    pub fn attributed(&self) -> Decimal {
        self.rows.iter().map(|row| row.amount).sum()
    }

    /// Income with no security recorded, or one this install does not have.
    pub fn unattributed(&self) -> Decimal {
        self.total - self.attributed()
    }

    pub fn any(&self) -> bool {
        !self.rows.is_empty() || !self.unattributed().is_zero()
    }
}

/// `Security.type_for_attribute(:id).cast`: a uuid in any spelling, or nothing.
fn canonical_id(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id.trim()).ok()
}
