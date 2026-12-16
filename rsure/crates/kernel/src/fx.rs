//! Exchange-rate lookup and conversion from stored rates, with Sure's fallback rules and no fetching.

mod pair;
pub mod usd_cross;

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use sqlx::{Executor, PgConnection, Postgres};

use crate::db::Db;
use crate::models::ExchangeRate;
use crate::money::{ExchangeError, Money};

pub use usd_cross::Rate;

/// Days before a date within which a stored rate still counts as that day's.
pub const NEAREST_RATE_LOOKBACK_DAYS: i64 = 5;

/// Part of the cache key of every figure converted into the family currency; bump it when the
/// conversion rule changes.
pub const CONVERSION_CACHE_VERSION: &str = "fx2";

/// A rate multiplies an amount into another currency, so only a positive one is usable.
/// (`Decimal` has no NaN or infinity; the table's CHECK excludes those for stored rates.)
pub fn valid_rate(rate: Decimal) -> bool {
    rate > Decimal::ZERO
}

/// The stored rate that converts `from` into `to` on `date`: the day's or the nearest earlier one
/// within [`NEAREST_RATE_LOOKBACK_DAYS`]. Rates of zero or below are skipped.
pub async fn find_rate(
    db: &Db,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<ExchangeRate>> {
    find_rate_on(db, from, to, date).await
}

/// [`find_rate`] on the caller's connection, so a caller inside a transaction reads through it and
/// takes no second connection from the pool.
pub async fn find_rate_in(
    conn: &mut PgConnection,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<ExchangeRate>> {
    find_rate_on(conn, from, to, date).await
}

async fn find_rate_on<'e, E>(
    executor: E,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<ExchangeRate>>
where
    E: Executor<'e, Database = Postgres>,
{
    sqlx::query_as(
        "SELECT * FROM exchange_rates
         WHERE from_currency = $1 AND to_currency = $2 AND rate > 0
           AND date BETWEEN $3 AND $4
         ORDER BY date DESC LIMIT 1",
    )
    .bind(from)
    .bind(to)
    .bind(date - Duration::days(NEAREST_RATE_LOOKBACK_DAYS))
    .bind(date)
    .fetch_optional(executor)
    .await
}

/// [`find_rate`]'s rate; this is the seam conversions use.
pub async fn rate(db: &Db, from: &str, to: &str, date: NaiveDate) -> sqlx::Result<Option<Decimal>> {
    Ok(find_rate(db, from, to, date).await?.map(|row| row.rate))
}

/// [`rate`] on the caller's connection; see [`find_rate_in`].
pub async fn rate_in(
    conn: &mut PgConnection,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Decimal>> {
    Ok(find_rate_in(conn, from, to, date)
        .await?
        .map(|row| row.rate))
}

/// Converts `money` into `to` on `date` at the stored rate; see [`Money::exchange_to`].
pub async fn convert(
    db: &Db,
    money: Money,
    to: &str,
    date: NaiveDate,
) -> Result<Money, ExchangeError> {
    money.exchange_to(db, to, date, None).await
}

/// The latest stored rate on or before `date`, however old, else the earliest one after it.
pub async fn find_stored_rate(
    db: &Db,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<ExchangeRate>> {
    Ok(any_stored_rates(db, &[from], to, date).await?.remove(from))
}

/// Rate per source currency: the day's, then a recent one, then the latest stored however old,
/// then the earliest stored after the day. A currency with no stored rate is left out rather than
/// given 1: "no rate" and "parity" are different facts. `to` itself converts at 1.
pub async fn rates_for(
    db: &Db,
    currencies: &[&str],
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<HashMap<String, Decimal>> {
    let mut result = HashMap::new();
    if currencies.contains(&to) {
        result.insert(to.to_string(), Decimal::ONE);
    }
    let mut others: Vec<&str> = currencies.iter().copied().filter(|c| *c != to).collect();
    others.sort_unstable();
    others.dedup();
    if others.is_empty() {
        return Ok(result);
    }
    for (currency, row) in any_stored_rates(db, &others, to, date).await? {
        result.insert(currency, row.rate);
    }
    Ok(result)
}

/// SQL for the rate that converts `from` into `to` on `on`: 1 for the same currency, else the
/// latest stored rate on or before the day, else the earliest after it, else NULL. Amounts
/// multiplied by a NULL rate drop out of a SUM: an amount with no rate is left out, never counted
/// at parity. The arguments are SQL expressions (column names or binds), not values.
pub fn rate_sql(from: &str, to: &str, on: &str) -> String {
    format!(
        "CASE WHEN {from} = {to} THEN 1 ELSE COALESCE(
          (SELECT fx.rate FROM exchange_rates fx
            WHERE fx.from_currency = {from} AND fx.to_currency = {to} AND fx.date <= {on} AND fx.rate > 0
            ORDER BY fx.date DESC LIMIT 1),
          (SELECT fx.rate FROM exchange_rates fx
            WHERE fx.from_currency = {from} AND fx.to_currency = {to} AND fx.date > {on} AND fx.rate > 0
            ORDER BY fx.date ASC LIMIT 1)
        ) END"
    )
}

/// Of `currencies`, those with no stored rate into `to` on any date.
pub async fn currencies_without_rate(
    db: &Db,
    currencies: &[Option<&str>],
    to: &str,
) -> sqlx::Result<Vec<String>> {
    let mut candidates: Vec<String> = Vec::new();
    for currency in currencies.iter().flatten() {
        if *currency != to && !candidates.iter().any(|c| c == currency) {
            candidates.push((*currency).to_string());
        }
    }
    if candidates.is_empty() {
        return Ok(candidates);
    }
    let with_rate: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT from_currency FROM exchange_rates
         WHERE from_currency = ANY($1) AND to_currency = $2 AND rate > 0",
    )
    .bind(&candidates)
    .bind(to)
    .fetch_all(db)
    .await?;
    candidates.retain(|c| !with_rate.contains(c));
    Ok(candidates)
}

/// Of `currencies`, those whose newest stored rate into `to` on or before `as_of` is older than
/// the lookback, with that rate's date. Today's figures in them convert at that older rate. A
/// currency with no rate at all is not here; see [`currencies_without_rate`].
pub async fn stale_rate_dates(
    db: &Db,
    currencies: &[&str],
    to: &str,
    as_of: NaiveDate,
) -> sqlx::Result<HashMap<String, NaiveDate>> {
    let candidates: Vec<&str> = currencies.iter().copied().filter(|c| *c != to).collect();
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let newest: Vec<(String, NaiveDate)> = sqlx::query_as(
        "SELECT from_currency, MAX(date) FROM exchange_rates
         WHERE from_currency = ANY($1) AND to_currency = $2 AND rate > 0 AND date <= $3
         GROUP BY from_currency",
    )
    .bind(&candidates)
    .bind(to)
    .bind(as_of)
    .fetch_all(db)
    .await?;
    let cutoff = as_of - Duration::days(NEAREST_RATE_LOOKBACK_DAYS);
    Ok(newest
        .into_iter()
        .filter(|(_, date)| *date < cutoff)
        .collect())
}

/// Part of the cache key of figures that depend on which rates are stored: the newest `updated_at`
/// as Unix seconds with fractions, so a rate stored in the same second as the previous one still
/// changes it. `to` limits it to the rates into that currency.
pub async fn updated_at_version(db: &Db, to: Option<&str>) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM MAX(updated_at))::float8 FROM exchange_rates
         WHERE $1::varchar IS NULL OR to_currency = $1",
    )
    .bind(to)
    .fetch_one(db)
    .await
}

async fn any_stored_rates(
    db: &Db,
    currencies: &[&str],
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<HashMap<String, ExchangeRate>> {
    let mut found: HashMap<String, ExchangeRate> = sqlx::query_as::<_, ExchangeRate>(
        "SELECT DISTINCT ON (from_currency) * FROM exchange_rates
         WHERE from_currency = ANY($1) AND to_currency = $2 AND rate > 0 AND date <= $3
         ORDER BY from_currency, date DESC",
    )
    .bind(currencies)
    .bind(to)
    .bind(date)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| (row.from_currency.clone(), row))
    .collect();
    let rest: Vec<&str> = currencies
        .iter()
        .copied()
        .filter(|c| !found.contains_key(*c))
        .collect();
    if rest.is_empty() {
        return Ok(found);
    }
    let after = sqlx::query_as::<_, ExchangeRate>(
        "SELECT DISTINCT ON (from_currency) * FROM exchange_rates
         WHERE from_currency = ANY($1) AND to_currency = $2 AND rate > 0 AND date > $3
         ORDER BY from_currency, date",
    )
    .bind(&rest)
    .bind(to)
    .bind(date)
    .fetch_all(db)
    .await?;
    found.extend(
        after
            .into_iter()
            .map(|row| (row.from_currency.clone(), row)),
    );
    Ok(found)
}
