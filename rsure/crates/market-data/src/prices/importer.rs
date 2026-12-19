//! `Security::Price::Importer`: fetches a security's daily closes from its provider over a date
//! range, fills the days the provider has no close for by carrying the last price forward, and
//! upserts the result into `security_prices`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{Duration, NaiveDate, Utc};
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::models::{Security, SecurityPrice};
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

use crate::provider::{Price, SecurityProvider, provider_class_name};

/// `Security::Price::Importer::PROVISIONAL_LOOKBACK_DAYS`: gap-filled prices this recent are
/// provisional, and are asked for again.
pub const PROVISIONAL_LOOKBACK_DAYS: i64 = 7;

/// `Security::Price::Importer::CARRIED_FORWARD_REFETCH_DAYS`: how far back the carried-forward tail
/// is asked for again. It bounds a security the provider has stopped quoting, whose tail grows
/// every day. PROVISIONAL_LOOKBACK_DAYS would not do: every tail row that recent is already
/// provisional.
pub const CARRIED_FORWARD_REFETCH_DAYS: i64 = 30;

/// `Security::Price::Importer`.
pub struct PriceImporter {
    pub security: Security,
    pub provider: Arc<dyn SecurityProvider>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub clear_cache: bool,
    /// `provider_error`: the provider's error message when its fetch failed.
    pub provider_error: Option<String>,
    /// Sure's `Date.current`, the day the import runs on.
    today: NaiveDate,
    /// `securities.first_provider_price_source`. The kernel's `Security` row does not carry it, so
    /// it is read when the import starts.
    first_provider_price_source: Option<String>,
}

/// The provider's answer, keyed by date. A later row for a date replaces an earlier one, as
/// Sure's `index_by(&:date)` does.
#[derive(Default)]
struct ProviderPrices {
    by_date: BTreeMap<NaiveDate, Price>,
    /// The currency of the first row the provider returned (`provider_prices.values.first`).
    first_currency: Option<String>,
}

/// A `security_prices` row the import writes.
struct GapFilledPrice {
    date: NaiveDate,
    price: Decimal,
    currency: String,
    provisional: bool,
    carried_forward: bool,
}

impl PriceImporter {
    pub fn new(
        security: Security,
        provider: Arc<dyn SecurityProvider>,
        start_date: NaiveDate,
        end_date: NaiveDate,
        clear_cache: bool,
    ) -> Self {
        Self::with_today(
            security,
            provider,
            start_date,
            end_date,
            clear_cache,
            Utc::now().date_naive(),
        )
    }

    /// Like [`PriceImporter::new`], with the day the import runs on given, as Sure's tests do
    /// with `travel_to`. Production uses [`PriceImporter::new`], which takes today from the clock.
    pub fn with_today(
        security: Security,
        provider: Arc<dyn SecurityProvider>,
        start_date: NaiveDate,
        end_date: NaiveDate,
        clear_cache: bool,
        today: NaiveDate,
    ) -> Self {
        Self {
            security,
            provider,
            start_date,
            end_date: end_date.min(today),
            clear_cache,
            provider_error: None,
            today,
            first_provider_price_source: None,
        }
    }

    /// `Security::Price::Importer#import_provider_prices`: constructs a daily series of prices for
    /// one security over the date range. Returns the number of rows upserted.
    pub async fn import_provider_prices(&mut self, db: &Db) -> anyhow::Result<usize> {
        self.first_provider_price_source = self.load_first_provider_price_source(db).await?;

        let refetchable = self.refetchable_dates(db).await?;
        if !self.clear_cache && self.all_prices_exist(db, &refetchable).await? {
            tracing::info!(
                "No new prices to sync for {} between {} and {}, skipping",
                self.security.ticker,
                self.start_date,
                self.end_date
            );
            return Ok(0);
        }

        let db_prices = self.db_prices(db).await?;
        let effective_start = self.effective_start_date(&db_prices, &refetchable);
        let fetch_start = self.provider_fetch_start_date(effective_start);
        let provider_prices = self.fetch_provider_prices(db, fetch_start).await?;

        if provider_prices.by_date.is_empty() {
            tracing::warn!(
                "Could not fetch prices for {} between {} and {} because provider returned no prices",
                self.security.ticker,
                self.start_date,
                self.end_date
            );
            return Ok(0);
        }

        let db_price_currency = db_prices.values().next().map(|p| p.currency.clone());
        let prev_price_currency = provider_prices.first_currency.clone();
        let currency_hint = prev_price_currency
            .clone()
            .or_else(|| db_price_currency.clone());

        let mut fill_start = fetch_start.max(effective_start);
        let mut prev_price = self
            .start_price_value(
                db,
                fill_start,
                &provider_prices,
                &db_prices,
                currency_hint.as_deref(),
            )
            .await?;
        let mut prev_currency = prev_price_currency
            .clone()
            .or(db_price_currency)
            .unwrap_or_else(|| "USD".to_string());

        // Filter for valid rows before picking the earliest, so a listing-day or halt-day row with
        // a zero price does not hide the valid prices after it.
        let earliest_provider_price = provider_prices
            .by_date
            .values()
            .find(|p| p.price > Decimal::ZERO)
            .cloned();

        // Pre-listing fallback (a trade before the provider's history, such as a 2018 BTCEUR trade
        // against a 2020 listing). The fill starts at the earliest provider date and anchors on its
        // price; days before it stay out of the database rather than being backfilled from the future.
        let mut advanced_first_price_on = None;
        if prev_price.is_none()
            && let Some(earliest) = &earliest_provider_price
        {
            tracing::info!(
                "{}: no provider price on or before {}; advancing gapfill start to earliest valid provider date {}",
                self.security.ticker,
                self.start_date,
                earliest.date
            );
            prev_price = Some(earliest.price);
            prev_currency = earliest.currency.clone();
            fill_start = earliest.date;
            advanced_first_price_on = Some(earliest.date);
        }

        let Some(mut prev_price) = prev_price else {
            // Sure also reports this to Sentry; RSure has no error tracker, so the log line is the report.
            tracing::error!(
                "Could not find a start price for {} on or before {}",
                self.security.ticker,
                fill_start
            );
            return Ok(0);
        };

        let mut gapfilled_prices = Vec::new();
        for date in fill_start.iter_days().take_while(|d| *d <= self.end_date) {
            let db_price = db_prices.get(&date);
            let provider_price = provider_prices.by_date.get(&date);
            let provider_price_value = provider_price.map(|p| p.price);
            let provider_currency = provider_price.map(|p| p.currency.clone());

            let has_provider_price = provider_price_value.is_some_and(|p| p > Decimal::ZERO);
            let has_db_price = db_price.is_some_and(|p| p.price > Decimal::ZERO);
            let existing_provisional = db_price.is_some_and(|p| p.provisional);

            // A cache clear replaces only the stored prices the provider covers; stored history
            // before its first price is kept.
            let replace_db_price = self.clear_cache
                && earliest_provider_price
                    .as_ref()
                    .is_some_and(|earliest| date >= earliest.date);

            // The price and its currency come from the same source.
            let (chosen_price, chosen_currency) = if replace_db_price
                || existing_provisional
                || db_price.is_some_and(|p| p.carried_forward)
            {
                // A carried-forward row is recomputed, so it follows a corrected price before it.
                (provider_price_value, provider_currency.clone())
            } else if has_db_price {
                // A real stored price is kept over the provider's (user edits).
                (
                    db_price.map(|p| p.price),
                    db_price.map(|p| p.currency.clone()),
                )
            } else {
                (provider_price_value, provider_currency.clone())
            };

            // LOCF: a missing or zero price repeats the previous one.
            let (price, currency, used_locf) = match (chosen_price, chosen_currency) {
                (Some(price), Some(currency)) if price > Decimal::ZERO => (price, currency, false),
                _ => (prev_price, prev_currency.clone(), true),
            };
            prev_price = price;
            prev_currency = currency.clone();

            let provisional = if has_provider_price {
                false
            } else if used_locf {
                // Weekend prices inherit uncertainty from Friday and are fixed by the cascade when
                // the next weekday sync fetches the correct Friday price.
                date >= self.today - Duration::days(PROVISIONAL_LOOKBACK_DAYS)
            } else {
                existing_provisional
            };

            gapfilled_prices.push(GapFilledPrice {
                date,
                price,
                currency,
                provisional,
                carried_forward: used_locf,
            });
        }

        let upserted = self.upsert_rows(db, &gapfilled_prices).await?;

        self.record_first_provider_price(db, advanced_first_price_on, fetch_start, fill_start)
            .await?;

        Ok(upserted)
    }

    /// The `securities.first_provider_price_source` column, which the kernel row does not carry.
    async fn load_first_provider_price_source(&self, db: &Db) -> anyhow::Result<Option<String>> {
        let source: Option<Option<String>> =
            sqlx::query_scalar("SELECT first_provider_price_source FROM securities WHERE id = $1")
                .bind(self.security.id)
                .fetch_optional(db)
                .await?;
        Ok(source.flatten())
    }

    /// The security's first provider price date, when this provider found it. A date with no source
    /// predates the column and is trusted as before.
    fn provider_first_price_on(&self) -> Option<NaiveDate> {
        let source = self.first_provider_price_source.as_deref();
        if source.is_none_or(|s| s.trim().is_empty()) || source == Some(self.provider.name()) {
            self.security.first_provider_price_on
        } else {
            None
        }
    }

    /// Whether another provider found the security's first price date.
    fn first_price_from_another_provider(&self) -> bool {
        self.security.first_provider_price_on.is_some()
            && self
                .first_provider_price_source
                .as_deref()
                .is_some_and(|s| !s.is_empty() && s != self.provider.name())
    }

    /// `Security::Price::Importer#clamped_start_date`: the start date, moved up to the provider's
    /// first price when that is later, so pre-listing gaps are not counted.
    fn clamped_start_date(&self) -> NaiveDate {
        match self.provider_first_price_on() {
            Some(listed) if listed > self.start_date => listed,
            _ => self.start_date,
        }
    }

    /// `Security::Price::Importer#refetchable_dates`: the stored dates the provider is asked for
    /// again. These are the provisional prices from the last PROVISIONAL_LOOKBACK_DAYS, and the
    /// carried-forward tail: the carried prices after the last real quote, from the last
    /// CARRIED_FORWARD_REFETCH_DAYS.
    async fn refetchable_dates(&self, db: &Db) -> anyhow::Result<HashSet<NaiveDate>> {
        let last_quote_on: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(date) FROM security_prices \
             WHERE security_id = $1 AND carried_forward = false AND price > 0",
        )
        .bind(self.security.id)
        .fetch_one(db)
        .await?;
        let refetch_window_start = self.today - Duration::days(CARRIED_FORWARD_REFETCH_DAYS);
        let tail_from = last_quote_on
            .map(|date| date + Duration::days(1))
            .map_or(refetch_window_start, |after_quote| {
                after_quote.max(refetch_window_start)
            });
        let lookback = self.today - Duration::days(PROVISIONAL_LOOKBACK_DAYS);

        let dates: Vec<NaiveDate> = sqlx::query_scalar(
            "SELECT date FROM security_prices \
             WHERE security_id = $1 AND date BETWEEN $2 AND $3 \
               AND ((provisional AND date >= $4) OR (carried_forward AND date >= $5))",
        )
        .bind(self.security.id)
        .bind(self.start_date)
        .bind(self.end_date)
        .bind(lookback)
        .bind(tail_from)
        .fetch_all(db)
        .await?;
        Ok(dates.into_iter().collect())
    }

    /// `Security::Price::Importer#all_prices_exist?`: true when every day of the clamped range is
    /// stored and none needs asking for again. Distinct dates, because a day can hold a price in
    /// more than one currency.
    async fn all_prices_exist(
        &self,
        db: &Db,
        refetchable: &HashSet<NaiveDate>,
    ) -> anyhow::Result<bool> {
        if !refetchable.is_empty() {
            return Ok(false);
        }
        let clamped = self.clamped_start_date();
        let persisted: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT date) FROM security_prices \
             WHERE security_id = $1 AND date BETWEEN $2 AND $3",
        )
        .bind(self.security.id)
        .bind(clamped)
        .bind(self.end_date)
        .fetch_one(db)
        .await?;
        Ok(persisted == inclusive_day_count(clamped, self.end_date))
    }

    /// `Security::Price::Importer#db_prices`: the stored prices in the requested range, by date.
    async fn db_prices(&self, db: &Db) -> anyhow::Result<BTreeMap<NaiveDate, SecurityPrice>> {
        let rows: Vec<SecurityPrice> = sqlx::query_as(
            "SELECT * FROM security_prices \
             WHERE security_id = $1 AND date BETWEEN $2 AND $3 ORDER BY date",
        )
        .bind(self.security.id)
        .bind(self.start_date)
        .bind(self.end_date)
        .fetch_all(db)
        .await?;
        let mut by_date = BTreeMap::new();
        for row in rows {
            by_date.insert(row.date, row);
        }
        Ok(by_date)
    }

    /// `Security::Price::Importer#effective_start_date`: the first date that is missing or needs
    /// asking for again. A clear cache starts at the requested start.
    fn effective_start_date(
        &self,
        db_prices: &BTreeMap<NaiveDate, SecurityPrice>,
        refetchable: &HashSet<NaiveDate>,
    ) -> NaiveDate {
        if self.clear_cache {
            return self.start_date;
        }
        self.clamped_start_date()
            .iter_days()
            .take_while(|d| *d <= self.end_date)
            .find(|d| !db_prices.contains_key(d) || refetchable.contains(d))
            .unwrap_or(self.end_date)
    }

    /// `Security::Price::Importer#provider_fetch_start_date`: the start sent to the provider, a
    /// lookback before the effective start, clamped to the provider's history limit.
    fn provider_fetch_start_date(&self, effective_start: NaiveDate) -> NaiveDate {
        let base = effective_start - Duration::days(PROVISIONAL_LOOKBACK_DAYS);
        match self.provider.max_history_days() {
            Some(max_days) if (self.end_date - base).num_days() > max_days => {
                let clamped = self.end_date - Duration::days(max_days);
                tracing::info!(
                    "{} max history is {} days; clamping {} start_date from {} to {}",
                    provider_class_name(self.provider.name()),
                    max_days,
                    self.security.ticker,
                    base,
                    clamped
                );
                clamped
            }
            _ => base,
        }
    }

    /// `Security::Price::Importer#provider_prices`: one provider call. A failure is logged to the
    /// debug log and recorded in `provider_error`, and yields no prices.
    async fn fetch_provider_prices(
        &mut self,
        db: &Db,
        fetch_start: NaiveDate,
    ) -> anyhow::Result<ProviderPrices> {
        let response = self
            .provider
            .fetch_security_prices(
                &self.security.ticker,
                self.security.exchange_operating_mic.as_deref(),
                fetch_start,
                self.end_date,
            )
            .await;

        match response {
            Ok(prices) => {
                let first_date = prices.first().map(|p| p.date);
                let mut by_date = BTreeMap::new();
                for price in prices {
                    by_date.insert(price.date, price);
                }
                let first_currency = first_date
                    .and_then(|date| by_date.get(&date))
                    .map(|p| p.currency.clone());
                Ok(ProviderPrices {
                    by_date,
                    first_currency,
                })
            }
            Err(error) => {
                let message = error.message.clone();
                tracing::warn!(
                    "{} could not fetch prices for {} between {} and {}. Provider error: {}",
                    provider_class_name(self.provider.name()),
                    self.security.ticker,
                    fetch_start,
                    self.end_date,
                    message
                );
                capture(
                    db,
                    DebugLog::new(
                        "security_price_fetch",
                        Level::Warn,
                        "Could not fetch prices for ticker",
                        "Security::Price::Importer",
                    )
                    .with_provider_key(self.provider.name())
                    .with_metadata(json!({
                        "security_id": self.security.id,
                        "ticker": self.security.ticker,
                        "start_date": self.start_date.to_string(),
                        "end_date": self.end_date.to_string(),
                        "provider_error": message,
                    })),
                )
                .await;
                self.provider_error = Some(message);
                Ok(ProviderPrices::default())
            }
        }
    }

    /// `Security::Price::Importer#start_price_value`: the price the fill carries from its first day.
    async fn start_price_value(
        &self,
        db: &Db,
        fill_start: NaiveDate,
        provider_prices: &ProviderPrices,
        db_prices: &BTreeMap<NaiveDate, SecurityPrice>,
        currency: Option<&str>,
    ) -> anyhow::Result<Option<Decimal>> {
        if fill_start == self.start_date {
            // A full-range fill takes the latest provider price on or before the start.
            if let Some((provider_date, provider_price)) = provider_prices
                .by_date
                .range(..=self.start_date)
                .next_back()
                && provider_price.price > Decimal::ZERO
            {
                return Ok(Some(
                    self.stored_quote_anchor(
                        db,
                        self.start_date,
                        *provider_date,
                        db_prices,
                        currency,
                    )
                    .await?
                    .unwrap_or(provider_price.price),
                ));
            }
            let stored = db_prices
                .get(&self.start_date)
                .map(|p| p.price)
                .filter(|p| *p > Decimal::ZERO);
            return Ok(stored);
        }

        // A partial or clamped fill takes the latest price before its first day.
        if let Some((provider_date, provider_price)) =
            provider_prices.by_date.range(..fill_start).next_back()
            && provider_price.price > Decimal::ZERO
        {
            return Ok(Some(
                self.stored_quote_anchor(db, fill_start, *provider_date, db_prices, currency)
                    .await?
                    .unwrap_or(provider_price.price),
            ));
        }

        // Otherwise the latest stored price before the fill: a real quote over a carried one. Without
        // any, the caller would take the stored history for pre-listing.
        let fallback: Option<Decimal> = sqlx::query_scalar(
            "SELECT price FROM security_prices \
             WHERE security_id = $1 AND date < $2 AND price > 0 \
               AND ($3::text IS NULL OR currency = $3::text) \
             ORDER BY carried_forward ASC, date DESC LIMIT 1",
        )
        .bind(self.security.id)
        .bind(fill_start)
        .bind(currency)
        .fetch_optional(db)
        .await?
        .flatten();
        Ok(fallback)
    }

    /// `Security::Price::Importer#stored_quote_anchor`: when the stored price on `date` is carried
    /// forward, the real quote it repeats, if that quote is at least as recent as the provider's
    /// price on `provider_date`. A refetched tail then anchors on the stored quote, not on a
    /// contradicting provider close.
    async fn stored_quote_anchor(
        &self,
        db: &Db,
        date: NaiveDate,
        provider_date: NaiveDate,
        db_prices: &BTreeMap<NaiveDate, SecurityPrice>,
        currency: Option<&str>,
    ) -> anyhow::Result<Option<Decimal>> {
        if !db_prices.get(&date).is_some_and(|p| p.carried_forward) {
            return Ok(None);
        }
        let stored: Option<(NaiveDate, Decimal)> = sqlx::query_as(
            "SELECT date, price FROM security_prices \
             WHERE security_id = $1 AND carried_forward = false AND date < $2 AND price > 0 \
               AND ($3::text IS NULL OR currency = $3::text) \
             ORDER BY date DESC LIMIT 1",
        )
        .bind(self.security.id)
        .bind(date)
        .bind(currency)
        .fetch_optional(db)
        .await?;
        Ok(match stored {
            Some((stored_date, price)) if stored_date >= provider_date => Some(price),
            _ => None,
        })
    }

    /// `Security::Price::Importer#upsert_rows`: upserts in batches of 200, keyed by security, date
    /// and currency. Returns the number of rows written.
    async fn upsert_rows(&self, db: &Db, rows: &[GapFilledPrice]) -> anyhow::Result<usize> {
        const BATCH_SIZE: usize = 200;
        let now = Utc::now().naive_utc();
        let mut total = 0;
        for batch in rows.chunks(BATCH_SIZE) {
            let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(
                "INSERT INTO security_prices \
                   (security_id, date, price, currency, provisional, carried_forward, created_at, updated_at) ",
            );
            query.push_values(batch, |mut row_builder, row| {
                row_builder
                    .push_bind(self.security.id)
                    .push_bind(row.date)
                    .push_bind(row.price)
                    .push_bind(&row.currency)
                    .push_bind(row.provisional)
                    .push_bind(row.carried_forward)
                    .push_bind(now)
                    .push_bind(now);
            });
            query.push(
                " ON CONFLICT (security_id, date, currency) DO UPDATE SET \
                   price = EXCLUDED.price, \
                   provisional = EXCLUDED.provisional, \
                   carried_forward = EXCLUDED.carried_forward, \
                   updated_at = EXCLUDED.updated_at \
                 RETURNING id",
            );
            let ids: Vec<Uuid> = query.build_query_scalar().fetch_all(db).await?;
            total += ids.len();
        }
        Ok(total)
    }

    /// Keeps `securities.first_provider_price_on` in step with what this import found, as Sure's
    /// importer does at the end of `import_provider_prices`.
    async fn record_first_provider_price(
        &mut self,
        db: &Db,
        advanced_first_price_on: Option<NaiveDate>,
        fetch_start: NaiveDate,
        fill_start: NaiveDate,
    ) -> anyhow::Result<()> {
        let provider_key = self.provider.name();
        let current = self.provider_first_price_on();

        if let Some(advanced) = advanced_first_price_on
            && current.is_none_or(|on| advanced < on)
            && (!self.first_price_from_another_provider()
                || (fetch_start <= self.start_date
                    && self
                        .security
                        .first_provider_price_on
                        .is_some_and(|on| self.start_date <= on)))
        {
            self.update_first_provider_price(db, Some((advanced, provider_key)))
                .await?;
        } else if advanced_first_price_on.is_none()
            && fill_start <= self.start_date
            && self.first_price_from_another_provider()
            && self
                .security
                .first_provider_price_on
                .is_some_and(|on| self.start_date <= on)
        {
            // This provider anchored a price at the requested start, on or before the date another
            // provider found, so the history no longer starts there. A fill that starts later (a
            // capped history, an incremental sync, a refresh of recent prices) leaves that earlier
            // gap as it was, so the date still describes it.
            self.update_first_provider_price(db, None).await?;
        }
        Ok(())
    }

    /// `update_columns(first_provider_price_on:, first_provider_price_source:)`: writes both columns
    /// without touching `updated_at`.
    async fn update_first_provider_price(
        &mut self,
        db: &Db,
        value: Option<(NaiveDate, &'static str)>,
    ) -> anyhow::Result<()> {
        let (on, source) = match value {
            Some((on, source)) => (Some(on), Some(source.to_string())),
            None => (None, None),
        };
        sqlx::query(
            "UPDATE securities SET first_provider_price_on = $2, first_provider_price_source = $3 \
             WHERE id = $1",
        )
        .bind(self.security.id)
        .bind(on)
        .bind(&source)
        .execute(db)
        .await?;
        self.security.first_provider_price_on = on;
        self.first_provider_price_source = source;
        Ok(())
    }
}

/// `(from..to).count`: the days from `from` to `to`, both included; zero when `to` is earlier.
fn inclusive_day_count(from: NaiveDate, to: NaiveDate) -> i64 {
    ((to - from).num_days() + 1).max(0)
}
