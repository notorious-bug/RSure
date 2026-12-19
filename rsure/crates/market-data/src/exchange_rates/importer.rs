//! `ExchangeRate::Importer` and `ExchangeRate.import_provider_rates`: fills one pair's rates over a
//! date range from a provider, with per-pair locking, gap filling and inverse rates.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, TimeDelta, Utc};
use kernel::db::Db;
use kernel::fx::valid_rate;
use kernel::models::ExchangeRatePair;
use kernel::money::round;
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder};

use super::balance_refresh::{self, StoredRate};
use super::usd_cross::UsdCross;
use crate::cache;
use crate::provider::{ExchangeRateProvider, Providers, Rate, provider_class_name};

/// Calendar days before the requested start that are fetched, so a provider's provisional rates
/// for the days just before the window are replaced (`ExchangeRate::Importer::PROVISIONAL_LOOKBACK_DAYS`).
const PROVISIONAL_LOOKBACK_DAYS: i64 = 5;

/// Rows per `INSERT ... ON CONFLICT` statement (`upsert_rows`).
const BATCH_SIZE: usize = 200;

/// Lock lifetime: covers the worst-case throttle and rate-limit waits of a provider.
const LOCK_TTL: Duration = Duration::from_secs(5 * 60);

/// The pair and dates of one import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequest {
    pub from: String,
    pub to: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Replaces the stored rates the provider covers instead of filling only the gaps.
    pub clear_cache: bool,
}

/// What one import stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    /// Rows written, forward, inverse and backfilled rates alike.
    pub count: usize,
    /// Rates stored where there was none before: the rates a balance may have had to do without
    /// (`ExchangeRate::Importer#inserted_rates`). Updated rows are left out.
    pub inserted: Vec<StoredRate>,
}

/// `ExchangeRate.import_provider_rates`: imports `from`→`to` rates for the dates, with Sure's
/// per-pair lock, gap filling and inverse backfill. Returns the number of rows written (0 when no
/// provider is configured or another import of the same pair and start date is running).
pub async fn import_provider_rates(
    db: &Db,
    providers: &Providers,
    from: &str,
    to: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    clear_cache: bool,
) -> anyhow::Result<usize> {
    let Some(provider) = providers.exchange_rates.clone() else {
        tracing::warn!("No provider configured for ExchangeRate.import_provider_rates");
        return Ok(0);
    };
    let provider_name = providers.exchange_rate_provider_name().to_string();

    // Prevent concurrent syncs from fetching the same currency pair for overlapping date ranges.
    // The lock is scoped to (pair + start_date), so a broader range (the daily job needing older
    // history) is not blocked by a narrower account sync.
    //
    // The lock value is an owner token, so the release only deletes a lock this call still holds,
    // not one another worker took after the TTL expired.
    let lock_key = format!("exchange_rate_import:{from}:{to}:{start_date}");
    let lock_token = Value::String(uuid::Uuid::new_v4().to_string());
    if !cache::write_unless_exist(&lock_key, lock_token.clone(), LOCK_TTL) {
        tracing::info!(
            "Skipping exchange rate import for {from}/{to} from {start_date} — already in progress"
        );
        return Ok(0);
    }

    let request = ImportRequest {
        from: from.to_string(),
        to: to.to_string(),
        start_date,
        end_date,
        clear_cache,
    };
    let result = Importer::new(db, provider, &provider_name, request)
        .import_provider_rates()
        .await;
    cache::delete_if(&lock_key, &lock_token);
    Ok(result?.count)
}

/// `ExchangeRate::Importer`: one import of one pair. Build it with [`Importer::new`] and run
/// [`Importer::import_provider_rates`] once.
pub struct Importer {
    db: Db,
    provider: Arc<dyn ExchangeRateProvider>,
    provider_name: String,
    request: ImportRequest,
    upserted: usize,
    inserted: Vec<StoredRate>,
}

/// A row to store: one rate of one pair on one date.
#[derive(Debug, Clone, PartialEq)]
struct RateRow {
    from: String,
    to: String,
    date: NaiveDate,
    rate: Decimal,
}

impl Importer {
    /// The end date is capped at today, so no rate is requested for a day that has not ended
    /// (`normalize_end_date`).
    pub fn new(
        db: &Db,
        provider: Arc<dyn ExchangeRateProvider>,
        provider_name: &str,
        mut request: ImportRequest,
    ) -> Self {
        request.end_date = request.end_date.min(today());
        Self {
            db: db.clone(),
            provider,
            provider_name: provider_name.to_string(),
            request,
            upserted: 0,
            inserted: Vec::new(),
        }
    }

    /// `ExchangeRate::Importer#import_provider_rates`. The balance refresh is queued on every way
    /// out, after the rows that were written, so an error does not lose the rates already stored.
    pub async fn import_provider_rates(mut self) -> anyhow::Result<Imported> {
        let result = self.run().await;
        self.refresh_balances().await;
        result?;
        Ok(Imported {
            count: self.upserted,
            inserted: self.inserted,
        })
    }

    async fn run(&mut self) -> anyhow::Result<()> {
        let from = self.request.from.clone();
        let to = self.request.to.clone();
        let start_date = self.request.start_date;
        let end_date = self.request.end_date;
        let clear_cache = self.request.clear_cache;

        // Read once, before the provider is asked, so the window is the one the pair had when the
        // import began (Sure computes it on first use, before the provider's answer is recorded).
        let pair = ExchangeRatePair::for_pair(&self.db, &from, &to, &self.provider_name).await?;
        let clamped_start_date = match pair.first_provider_rate_on {
            Some(listed) if listed > start_date => listed,
            _ => start_date,
        };
        let db_rates = self.load_db_rates().await?;

        // `all_rates_exist?`: every date of the clamped window is stored.
        let expected_count = expected_count(clamped_start_date, end_date);
        let db_count = db_rates.range(clamped_start_date..=end_date).count();
        if !clear_cache && db_count == expected_count {
            tracing::info!(
                "No new rates to sync for {from} to {to} between {start_date} and {end_date}, skipping"
            );
            self.backfill_inverse_rates(&db_rates, clamped_start_date, expected_count)
                .await?;
            return Ok(());
        }

        let effective_start_date = effective_start_date(
            clear_cache,
            start_date,
            clamped_start_date,
            end_date,
            &db_rates,
        );
        let provider_fetch_start_date = self.provider_fetch_start_date(effective_start_date);
        let fill_start_date = provider_fetch_start_date.max(effective_start_date);

        let provider_rates = self
            .provider_rates(provider_fetch_start_date, effective_start_date)
            .await?;
        if provider_rates.is_empty() {
            tracing::warn!(
                "Could not fetch rates for {from} to {to} between {start_date} and {end_date} because provider returned no rates"
            );
            return Ok(());
        }

        // Always find the earliest valid provider rate for pair metadata tracking.
        // `record_first_provider_rate_on`'s atomic guard prevents moving the date forward.
        let earliest_valid_provider_date = provider_rates
            .values()
            .filter(|rate| valid_rate(rate.rate))
            .map(|rate| rate.date)
            .min();

        let mut prev_rate = self
            .start_rate(fill_start_date, &provider_rates, &db_rates)
            .await?;

        // With no anchor rate, the gapfill starts at the earliest provider rate.
        let mut loop_start_date = fill_start_date;
        if prev_rate.is_none()
            && let Some(earliest) = earliest_valid_provider_date
        {
            tracing::info!(
                "{from}->{to}: no provider rate on or before {start_date}; advancing gapfill start to earliest valid provider date {earliest}"
            );
            prev_rate = provider_rates.get(&earliest).map(|rate| rate.rate);
            loop_start_date = earliest;
        }

        let Some(mut prev_rate) = prev_rate else {
            tracing::error!(
                "Could not find a start rate for {from} to {to} between {start_date} and {end_date}"
            );
            return Ok(());
        };

        // Gapfill with LOCF (last observation carried forward): when the provider returns nothing
        // for weekends and holidays, the previous rate is carried.
        let mut gapfilled_rates = Vec::new();
        let mut date = loop_start_date;
        while date <= end_date {
            let db_rate = db_rates.get(&date).copied();
            let provider_rate = provider_rates.get(&date).map(|rate| rate.rate);

            // A cache clear replaces the stored rates the provider covers, so the dates it skips
            // carry its last rate forward rather than keep the old value. Stored history before
            // the provider's first rate is kept.
            let replace_db_rate =
                clear_cache && earliest_valid_provider_date.is_some_and(|first| date >= first);

            let chosen_rate = match (provider_rate, db_rate) {
                (Some(rate), _) if valid_rate(rate) => rate,
                (_, Some(rate)) if !replace_db_rate && valid_rate(rate) => rate,
                _ => prev_rate,
            };
            prev_rate = chosen_rate;
            gapfilled_rates.push(RateRow {
                from: from.clone(),
                to: to.clone(),
                date,
                rate: chosen_rate,
            });

            match date.succ_opt() {
                Some(next) => date = next,
                None => break,
            }
        }

        self.upsert_rows(&gapfilled_rates).await?;

        // Inverse rates (EUR→USD from USD→EUR) are stored too, so the reverse direction needs no
        // separate provider call.
        let inverse_rates: Vec<RateRow> = gapfilled_rates
            .iter()
            .filter(|row| valid_rate(row.rate))
            .filter_map(|row| {
                Some(RateRow {
                    from: row.to.clone(),
                    to: row.from.clone(),
                    date: row.date,
                    rate: inverse_rate(row.rate)?,
                })
            })
            .collect();
        self.upsert_rows(&inverse_rates).await?;

        // Forward rates stored before the loop range get their inverses too.
        self.backfill_inverse_rates(&db_rates, clamped_start_date, expected_count)
            .await?;

        if let Some(date) = earliest_valid_provider_date {
            ExchangeRatePair::record_first_provider_rate_on(
                &self.db,
                &from,
                &to,
                Some(date),
                &self.provider_name,
            )
            .await?;
        }
        Ok(())
    }

    /// The stored rates of the pair in the requested range, by date.
    async fn load_db_rates(&self) -> sqlx::Result<BTreeMap<NaiveDate, Decimal>> {
        let rows: Vec<(NaiveDate, Decimal)> = sqlx::query_as(
            "SELECT date, rate FROM exchange_rates
             WHERE from_currency = $1 AND to_currency = $2 AND date BETWEEN $3 AND $4",
        )
        .bind(&self.request.from)
        .bind(&self.request.to)
        .bind(self.request.start_date)
        .bind(self.request.end_date)
        .fetch_all(&self.db)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// `provider_rates`: the provider's rates by date. Asks for the pair itself first; when that
    /// gives nothing, derives it from the USD legs. An error with no derivation is logged and
    /// treated as no rates.
    async fn provider_rates(
        &self,
        fetch_start_date: NaiveDate,
        effective_start_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<NaiveDate, Rate>> {
        let from = &self.request.from;
        let to = &self.request.to;
        let end_date = self.request.end_date;
        let response = self
            .provider
            .fetch_exchange_rates(from, to, fetch_start_date, end_date)
            .await;

        match response {
            Ok(rates) if !rates.is_empty() => {
                ExchangeRatePair::record_direct_quote(&self.db, from, to, &self.provider_name)
                    .await?;
                tracing::debug!(
                    "Fetched {} rates from {} for {from}/{to} between {fetch_start_date} and {end_date}",
                    rates.len(),
                    provider_class_name(self.provider.name()),
                );
                Ok(index_by_date(rates))
            }
            Ok(_) => {
                let crossed = self.usd_cross(fetch_start_date, None).await;
                Ok(index_by_date(crossed))
            }
            Err(error) => {
                let crossed = self.usd_cross(fetch_start_date, Some(&error)).await;
                if !crossed.is_empty() {
                    return Ok(index_by_date(crossed));
                }
                tracing::warn!(
                    "{} could not fetch exchange rate pair from: {from} to: {to} between: {effective_start_date} and: {}.  Provider error: {}",
                    provider_class_name(self.provider.name()),
                    today(),
                    error.message,
                );
                Ok(BTreeMap::new())
            }
        }
    }

    /// `usd_cross_rates`: the pair derived from its USD legs, for the same window.
    async fn usd_cross(
        &self,
        fetch_start_date: NaiveDate,
        error: Option<&crate::provider::ProviderError>,
    ) -> Vec<Rate> {
        UsdCross::new(self.provider.clone(), self.db.clone())
            .rates(
                &self.request.from,
                &self.request.to,
                fetch_start_date,
                self.request.end_date,
                error,
            )
            .await
    }

    /// `start_rate_value`: the rate on or before the fill start, from the provider first, then the
    /// stored rates. A rate on the requested start day counts when the fill starts there.
    async fn start_rate(
        &self,
        fill_start_date: NaiveDate,
        provider_rates: &BTreeMap<NaiveDate, Rate>,
        db_rates: &BTreeMap<NaiveDate, Decimal>,
    ) -> sqlx::Result<Option<Decimal>> {
        let start_date = self.request.start_date;
        if fill_start_date == start_date {
            if let Some(rate) = latest_valid_provider_rate(provider_rates, start_date, true) {
                return Ok(Some(rate));
            }
            return Ok(db_rates
                .get(&start_date)
                .copied()
                .filter(|rate| valid_rate(*rate)));
        }

        if let Some(rate) = latest_valid_provider_rate(provider_rates, fill_start_date, false) {
            return Ok(Some(rate));
        }
        sqlx::query_scalar(
            "SELECT rate FROM exchange_rates
             WHERE from_currency = $1 AND to_currency = $2 AND date < $3 AND rate > 0
             ORDER BY date DESC LIMIT 1",
        )
        .bind(&self.request.from)
        .bind(&self.request.to)
        .bind(fill_start_date)
        .fetch_optional(&self.db)
        .await
    }

    /// `provider_fetch_start_date`: the start of the provider request, `PROVISIONAL_LOOKBACK_DAYS`
    /// before the effective start, clamped to the provider's history limit.
    fn provider_fetch_start_date(&self, effective_start_date: NaiveDate) -> NaiveDate {
        let end_date = self.request.end_date;
        let base = effective_start_date - TimeDelta::days(PROVISIONAL_LOOKBACK_DAYS);
        let Some(max_days) = self.provider.max_history_days() else {
            return base;
        };
        if (end_date - base).num_days() <= max_days {
            return base;
        }
        let clamped = end_date - TimeDelta::days(max_days);
        tracing::info!(
            "{} max history is {max_days} days; clamping {}->{} start_date from {base} to {clamped}",
            provider_class_name(self.provider.name()),
            self.request.from,
            self.request.to,
        );
        clamped
    }

    /// `backfill_inverse_rates_if_needed`: stores the inverse of each stored forward rate that has
    /// no inverse row in the clamped window.
    async fn backfill_inverse_rates(
        &mut self,
        db_rates: &BTreeMap<NaiveDate, Decimal>,
        clamped_start_date: NaiveDate,
        expected_count: usize,
    ) -> anyhow::Result<()> {
        let existing: HashSet<NaiveDate> = sqlx::query_scalar(
            "SELECT date FROM exchange_rates
             WHERE from_currency = $1 AND to_currency = $2 AND date BETWEEN $3 AND $4",
        )
        .bind(&self.request.to)
        .bind(&self.request.from)
        .bind(clamped_start_date)
        .bind(self.request.end_date)
        .fetch_all(&self.db)
        .await?
        .into_iter()
        .collect();
        if existing.len() >= expected_count {
            return Ok(());
        }

        let inverse_rows: Vec<RateRow> = db_rates
            .iter()
            .filter(|(date, rate)| !existing.contains(date) && valid_rate(**rate))
            .filter_map(|(date, rate)| {
                Some(RateRow {
                    from: self.request.to.clone(),
                    to: self.request.from.clone(),
                    date: *date,
                    rate: inverse_rate(*rate)?,
                })
            })
            .collect();
        if !inverse_rows.is_empty() {
            self.upsert_rows(&inverse_rows).await?;
        }
        Ok(())
    }

    /// `upsert_rows`: stores the rows in batches, and records the ones it inserted rather than
    /// updated (`xmax = 0` on a row the upsert wrote as new).
    async fn upsert_rows(&mut self, rows: &[RateRow]) -> sqlx::Result<()> {
        let now: NaiveDateTime = Utc::now().naive_utc();
        for batch in rows.chunks(BATCH_SIZE) {
            let mut query = QueryBuilder::<Postgres>::new(
                "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) ",
            );
            query.push_values(batch, |mut row, rate_row| {
                row.push_bind(rate_row.from.clone())
                    .push_bind(rate_row.to.clone())
                    .push_bind(rate_row.date)
                    .push_bind(rate_row.rate)
                    .push_bind(now)
                    .push_bind(now);
            });
            query.push(
                " ON CONFLICT (from_currency, to_currency, date)
                  DO UPDATE SET rate = EXCLUDED.rate, updated_at = EXCLUDED.updated_at
                  RETURNING from_currency, to_currency, date, created_at, (xmax = 0) AS inserted",
            );
            let upserted: Vec<(String, String, NaiveDate, NaiveDateTime, bool)> =
                query.build_query_as().fetch_all(&self.db).await?;

            self.upserted += upserted.len();
            for (from, to, date, created_at, inserted) in upserted {
                if inserted {
                    self.inserted.push(StoredRate {
                        from,
                        to,
                        date,
                        stored_at: Some(created_at),
                    });
                }
            }
        }
        Ok(())
    }

    /// `refresh_balances`: queues a balance refresh for the rates this import stored new.
    async fn refresh_balances(&self) {
        if self.inserted.is_empty() {
            return;
        }
        balance_refresh::enqueue(
            &self.db,
            &self.inserted,
            "ExchangeRate::Importer",
            Some(&self.provider_name),
        )
        .await;
    }
}

/// `ExchangeRate::Importer#effective_start_date`: the first date of the clamped window without a
/// stored rate, or the requested start when cleared. Falls back to the end date when every date
/// is stored.
fn effective_start_date(
    clear_cache: bool,
    start_date: NaiveDate,
    clamped_start_date: NaiveDate,
    end_date: NaiveDate,
    db_rates: &BTreeMap<NaiveDate, Decimal>,
) -> NaiveDate {
    if clear_cache {
        return start_date;
    }
    let mut date = clamped_start_date;
    while date <= end_date {
        if !db_rates.contains_key(&date) {
            return date;
        }
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }
    end_date
}

/// The number of dates in `start..=end`, 0 when the range is empty.
fn expected_count(start: NaiveDate, end: NaiveDate) -> usize {
    if start > end {
        return 0;
    }
    ((end - start).num_days() + 1) as usize
}

/// The latest provider rate on or before `cutoff` (or before it, when not `inclusive`) that is
/// positive. Rates of zero are skipped, not treated as the latest rate.
fn latest_valid_provider_rate(
    provider_rates: &BTreeMap<NaiveDate, Rate>,
    cutoff: NaiveDate,
    inclusive: bool,
) -> Option<Decimal> {
    let candidates = if inclusive {
        provider_rates.range(..=cutoff)
    } else {
        provider_rates.range(..cutoff)
    };
    candidates
        .rev()
        .find(|(_, rate)| valid_rate(rate.rate))
        .map(|(_, rate)| rate.rate)
}

/// The inverse of a rate, to 12 decimal places. Inverses are stored to 12 decimal places, so a
/// forward rate above 1e12 rounds its inverse to zero. That pair is skipped rather than stored as
/// the zero rate the table refuses.
fn inverse_rate(rate: Decimal) -> Option<Decimal> {
    let inverse = round(Decimal::ONE.checked_div(rate)?, 12);
    valid_rate(inverse).then_some(inverse)
}

/// Provider rates keyed by date. A later entry for the same date replaces an earlier one, as
/// `index_by` does.
fn index_by_date(rates: Vec<Rate>) -> BTreeMap<NaiveDate, Rate> {
    rates.into_iter().map(|rate| (rate.date, rate)).collect()
}

/// `ExchangeRate::Importer#normalize_end_date`'s today: `Date.current`, which is UTC in Sure.
fn today() -> NaiveDate {
    Utc::now().date_naive()
}
