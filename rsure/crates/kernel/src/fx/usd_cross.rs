//! A pair a provider does not quote derived from its two USD legs: X→Y = X→USD × USD→Y.
//!
//! This is the derivation only. Asking a provider for the legs, the miss cache and the debug log
//! belong to the importer (WS-12); a caller passes the legs it fetched and checks
//! `ExchangeRatePair::quoted_directly` first.

use std::collections::HashMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use super::valid_rate;
use crate::money::round;

/// One observed rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rate {
    pub date: NaiveDate,
    pub from: String,
    pub to: String,
    pub rate: Decimal,
}

/// Rates of `from`→`to` for the dates both legs were observed, in date order. `to_usd` is the
/// `from`→USD leg and `from_usd` the USD→`to` leg, in any order.
///
/// Empty when `from` equals `to`, when either side is USD, when a leg is empty, or when no date
/// has both legs. Products that round to zero at 12 decimals are skipped.
pub fn rates(from: &str, to: &str, to_usd: &[Rate], from_usd: &[Rate]) -> Vec<Rate> {
    if from == to || from == "USD" || to == "USD" {
        return Vec::new();
    }
    let from_usd_by_date: HashMap<NaiveDate, &Rate> =
        from_usd.iter().map(|rate| (rate.date, rate)).collect();
    let mut first_legs: Vec<&Rate> = to_usd.iter().collect();
    first_legs.sort_by_key(|rate| rate.date);

    first_legs
        .into_iter()
        .filter_map(|first| {
            let second = from_usd_by_date.get(&first.date)?;
            let rate = round(first.rate.checked_mul(second.rate)?, 12);
            valid_rate(rate).then(|| Rate {
                date: first.date,
                from: from.to_string(),
                to: to.to_string(),
                rate,
            })
        })
        .collect()
}
