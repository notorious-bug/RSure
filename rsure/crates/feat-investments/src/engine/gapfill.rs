//! `Holding::Gapfillable`: fills the days between a security's holdings up to today, carrying
//! each holding forward. A day with a split going ex restates the carried holding in post-split
//! terms: the count scales, the per-share price and cost move by the inverse, and the value is
//! unchanged.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::db::Db;
use uuid::Uuid;

use super::holding_data::{HoldingData, Ratio, scale, unscale};

/// Split ratios by security and ex-date.
pub type SplitRatios = HashMap<(Uuid, NaiveDate), Ratio>;

/// `splits_for`: the splits these holdings could be filled across, one query for the whole set.
pub async fn load_split_ratios(
    db: &Db,
    holdings: &[HoldingData],
    today: NaiveDate,
) -> sqlx::Result<SplitRatios> {
    let Some(first) = holdings.iter().map(|h| h.date).min() else {
        return Ok(HashMap::new());
    };
    let mut ids: Vec<Uuid> = holdings.iter().map(|h| h.security_id).collect();
    ids.sort();
    ids.dedup();
    let rows: Vec<(Uuid, NaiveDate, i32, i32)> = sqlx::query_as(
        "SELECT security_id, ex_date, numerator, denominator FROM security_splits \
         WHERE security_id = ANY($1) AND ex_date BETWEEN $2 AND $3",
    )
    .bind(&ids)
    .bind(first)
    .bind(today)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(security_id, ex_date, numerator, denominator)| {
            (
                (security_id, ex_date),
                Ratio::new(i64::from(numerator), i64::from(denominator))
                    .expect("security_splits terms are positive"),
            )
        })
        .collect())
}

/// `Holding.gapfill`: every day from each security's first holding through `today`, with the
/// holding itself where there is one and the carried one where there is not.
pub fn gapfill(
    holdings: &[HoldingData],
    splits: &SplitRatios,
    today: NaiveDate,
) -> Vec<HoldingData> {
    let mut order: Vec<Uuid> = Vec::new();
    let mut groups: HashMap<Uuid, Vec<&HoldingData>> = HashMap::new();
    for holding in holdings {
        if !groups.contains_key(&holding.security_id) {
            order.push(holding.security_id);
        }
        groups.entry(holding.security_id).or_default().push(holding);
    }

    let mut filled = Vec::new();
    for security_id in order {
        let group = &groups[&security_id];
        let mut sorted: Vec<&HoldingData> = group.clone();
        sorted.sort_by_key(|h| h.date);
        // Later holdings of a day replace earlier ones, as `index_by` does.
        let mut by_date: HashMap<NaiveDate, &HoldingData> = HashMap::new();
        for holding in group {
            by_date.insert(holding.date, holding);
        }
        let Some(first) = sorted.first() else {
            continue;
        };
        let mut previous: HoldingData = (*first).clone();
        let mut date = first.date;
        while date <= today {
            if let Some(holding) = by_date.get(&date) {
                filled.push((*holding).clone());
                previous = (*holding).clone();
            } else {
                if let Some(ratio) = splits.get(&(security_id, date)) {
                    previous = carry_through_split(&previous, *ratio);
                }
                filled.push(HoldingData {
                    account_id: previous.account_id,
                    security_id: previous.security_id,
                    date,
                    qty: previous.qty,
                    price: previous.price,
                    currency: previous.currency.clone(),
                    amount: previous.amount,
                    cost_basis: previous.cost_basis,
                    cost_basis_unknown: previous.cost_basis_unknown,
                    price_at_parity: previous.price_at_parity,
                });
            }
            match date.succ_opt() {
                Some(next) => date = next,
                None => break,
            }
        }
    }
    filled
}

/// The holding restated in post-split terms. `amount` is recomputed from the scaled count and the
/// inverse-scaled price, so the two cannot drift apart at the stored scale's rounding.
fn carry_through_split(holding: &HoldingData, ratio: Ratio) -> HoldingData {
    let qty = scale(holding.qty, ratio);
    let price = unscale(holding.price, ratio);
    HoldingData {
        account_id: holding.account_id,
        security_id: holding.security_id,
        date: holding.date,
        qty,
        price,
        currency: holding.currency.clone(),
        amount: qty * price,
        cost_basis: holding.cost_basis.map(|cost| unscale(cost, ratio)),
        cost_basis_unknown: holding.cost_basis_unknown,
        price_at_parity: holding.price_at_parity,
    }
}
