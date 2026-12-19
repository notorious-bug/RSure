//! `MarketDataImporter`, `Account::MarketDataImporter` and `Family::MarketDataRefresher`: work out
//! which exchange rates and security prices the instance, one account or one family needs, and
//! import them through the providers.
//!
//! The windows and pairs each importer requests are public, so a test can check what would be asked
//! of a provider without running one.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::bail;
use chrono::{Duration, NaiveDate, Utc};
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::money::parse_currency;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::exchange_rates::import_provider_rates;
use crate::prices::import_windows::{self, Window};
use crate::prices::{import_provider_details, import_provider_prices};
use crate::provider::{Providers, SecurityProvider};

/// `MarketDataImporter::SNAPSHOT_DAYS`: the graphs show one month by default, so a snapshot fetches
/// that month and one day more.
pub const SNAPSHOT_DAYS: i64 = 31;

/// `MarketDataImporter`'s `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every date the accounts need, back to their first entries.
    Full,
    /// Only the last [`SNAPSHOT_DAYS`] days.
    Snapshot,
}

impl Mode {
    /// `MarketDataImporter#set_mode!`: `"full"` or `"snapshot"`.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        match text {
            "full" => Ok(Self::Full),
            "snapshot" => Ok(Self::Snapshot),
            other => bail!(
                "Invalid mode for MarketDataImporter, can only be :full or :snapshot, but was {other}"
            ),
        }
    }
}

/// One row of the entry-currency query: the entry currency, the account currency, the family
/// currency and the earliest entry date.
type EntryGroup = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<NaiveDate>,
);

/// A currency pair that needs rates, from the earliest date a rate is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatePair {
    pub source: String,
    pub target: String,
    pub start_date: NaiveDate,
}

/// `MarketDataImporter`: the instance-wide import the daily job and the reset run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketDataImporter {
    mode: Mode,
    clear_cache: bool,
}

impl MarketDataImporter {
    pub fn new(mode: Mode, clear_cache: bool) -> Self {
        Self { mode, clear_cache }
    }

    /// `MarketDataImporter#import_all`: prices first, then the rates.
    pub async fn import_all(&self, db: &Db, providers: &Providers) -> anyhow::Result<()> {
        self.import_security_prices(db, providers).await?;
        self.import_exchange_rates(db, providers).await
    }

    /// `MarketDataImporter#import_security_prices`: the prices of each online security the accounts
    /// need, then the details of every online security.
    pub async fn import_security_prices(
        &self,
        db: &Db,
        providers: &Providers,
    ) -> anyhow::Result<()> {
        if providers.securities.is_empty() {
            tracing::warn!(
                "No provider configured for MarketDataImporter.import_security_prices, skipping sync"
            );
            return Ok(());
        }

        // A snapshot leaves out a security whose last required day is before the snapshot range,
        // and starts the others at the range's first day.
        let windows = self.required_security_price_windows(db).await?;
        let snapshot_start = default_start_date();
        let windowed: Vec<Uuid> = windows.keys().copied().collect();
        for security_id in online_security_ids(db, Some(&windowed)).await? {
            let window = windows[&security_id];
            if self.is_snapshot() && window.end_date < snapshot_start {
                continue;
            }
            let start_date = if self.is_snapshot() {
                window.start_date.max(snapshot_start)
            } else {
                window.start_date
            };
            import_provider_prices(
                db,
                providers,
                security_id,
                start_date,
                window.end_date,
                self.clear_cache,
            )
            .await?;
        }

        for security_id in online_security_ids(db, None).await? {
            import_provider_details(db, providers, security_id, self.clear_cache).await?;
        }
        Ok(())
    }

    /// `MarketDataImporter#import_exchange_rates`: every pair from [`Self::required_exchange_rate_pairs`].
    pub async fn import_exchange_rates(
        &self,
        db: &Db,
        providers: &Providers,
    ) -> anyhow::Result<()> {
        if providers.exchange_rates.is_none() {
            tracing::warn!(
                "No provider configured for MarketDataImporter.import_exchange_rates, skipping sync"
            );
            return Ok(());
        }

        let end_date = end_date();
        for pair in self.required_exchange_rate_pairs(db).await? {
            let start_date = if self.is_snapshot() {
                default_start_date()
            } else {
                pair.start_date
            };
            import_provider_rates(
                db,
                providers,
                &pair.source,
                &pair.target,
                start_date,
                end_date,
                self.clear_cache,
            )
            .await?;
        }
        Ok(())
    }

    /// `MarketDataImporter#required_security_price_windows`: each security the accounts hold or
    /// traded, over the widest window any account needs. Accounts whose status is closed still
    /// count, because a retained holding keeps its prices.
    pub async fn required_security_price_windows(
        &self,
        db: &Db,
    ) -> anyhow::Result<BTreeMap<Uuid, Window>> {
        let account_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM accounts \
             WHERE id IN (SELECT account_id FROM holdings) \
                OR id IN (SELECT account_id FROM entries WHERE entryable_type = 'Trade') \
             ORDER BY id",
        )
        .fetch_all(db)
        .await?;

        let mut windows: BTreeMap<Uuid, Window> = BTreeMap::new();
        for account_id in account_ids {
            for (security_id, window) in
                import_windows::for_account(db, account_id, end_date()).await?
            {
                let merged = window.merge(windows.get(&security_id).copied());
                windows.insert(security_id, merged);
            }
        }
        Ok(windows)
    }

    /// `MarketDataImporter#required_exchange_rate_pairs`: each currency pair the accounts convert
    /// through, with the earliest date a rate is needed. Ordered by pair.
    pub async fn required_exchange_rate_pairs(&self, db: &Db) -> anyhow::Result<Vec<RatePair>> {
        let mut pair_dates: BTreeMap<(String, String), NaiveDate> = BTreeMap::new();

        // Entries in a currency other than their account's are converted to the account currency,
        // and also to the family currency: transfer matching derives cross rates through it.
        let entry_rows: Vec<EntryGroup> = sqlx::query_as(
            "SELECT e.currency, a.currency, f.currency, MIN(e.date) \
                 FROM entries e \
                 JOIN accounts a ON a.id = e.account_id \
                 JOIN families f ON f.id = a.family_id \
                 WHERE NOT (e.currency = a.currency) \
                 GROUP BY e.currency, a.currency, f.currency",
        )
        .fetch_all(db)
        .await?;
        for (source, account_currency, family_currency, first_date) in entry_rows {
            let (Some(source), Some(account_currency), Some(date)) =
                (source, account_currency, first_date)
            else {
                continue;
            };
            let family_target = primary_currency_code(family_currency.as_deref());
            let mut targets = vec![account_currency];
            if !targets.contains(&family_target) {
                targets.push(family_target);
            }
            for target in targets {
                if target != source {
                    record_earliest(&mut pair_dates, &source, &target, date);
                }
            }
        }

        // Each account's own currency is converted to the family currency, from the account's
        // first entry or the snapshot range, whichever is earlier.
        let account_rows: Vec<(Option<String>, Option<String>, Option<NaiveDate>)> =
            sqlx::query_as(
                "SELECT a.currency, f.currency, first_entries.first_date \
             FROM accounts a \
             JOIN families f ON f.id = a.family_id \
             LEFT JOIN ( \
               SELECT account_id, MIN(date) AS first_date FROM entries GROUP BY account_id \
             ) first_entries ON first_entries.account_id = a.id \
             WHERE f.currency IS DISTINCT FROM a.currency \
             ORDER BY a.id",
            )
            .fetch_all(db)
            .await?;
        for (source, family_currency, first_date) in account_rows {
            let Some(source) = source else { continue };
            let target = primary_currency_code(family_currency.as_deref());
            if target == source {
                continue;
            }
            let start_date =
                first_date.map_or_else(default_start_date, |date| date.min(default_start_date()));
            record_earliest(&mut pair_dates, &source, &target, start_date);
        }

        Ok(pair_dates
            .into_iter()
            .map(|((source, target), start_date)| RatePair {
                source,
                target,
                start_date,
            })
            .collect())
    }

    fn is_snapshot(&self) -> bool {
        self.mode == Mode::Snapshot
    }
}

/// `MarketDataImporter#end_date`. Sure converts `Date.current` to the New York zone, and a date
/// keeps its day in that conversion, so this is today's date (UTC), not New York's.
pub fn end_date() -> NaiveDate {
    today()
}

/// `Date.current`: today in UTC, the app's zone.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `SNAPSHOT_DAYS.days.ago.to_date`: the first day of the snapshot range.
pub fn default_start_date() -> NaiveDate {
    today() - Duration::days(SNAPSHOT_DAYS)
}

/// `Family.normalize_currency_code(code) || "USD"`: `Family#primary_currency_code`.
pub fn primary_currency_code(code: Option<&str>) -> String {
    parse_currency(code).unwrap_or_else(|| "USD".to_string())
}

/// Keeps the earlier of the stored date and `date` for the pair (`[existing, date].compact.min`).
fn record_earliest(
    pair_dates: &mut BTreeMap<(String, String), NaiveDate>,
    source: &str,
    target: &str,
    date: NaiveDate,
) {
    pair_dates
        .entry((source.to_string(), target.to_string()))
        .and_modify(|existing| *existing = (*existing).min(date))
        .or_insert(date);
}

/// The ids of the online securities (`Security.online`), limited to `ids` when given.
async fn online_security_ids(db: &Db, ids: Option<&[Uuid]>) -> sqlx::Result<Vec<Uuid>> {
    match ids {
        Some(ids) => {
            sqlx::query_scalar(
                "SELECT id FROM securities WHERE NOT offline AND id = ANY($1) ORDER BY id",
            )
            .bind(ids)
            .fetch_all(db)
            .await
        }
        None => {
            sqlx::query_scalar("SELECT id FROM securities WHERE NOT offline ORDER BY id")
                .fetch_all(db)
                .await
        }
    }
}

/// The columns [`price_data_provider`] reads from a security.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PriceSource {
    pub id: Uuid,
    pub ticker: String,
    pub exchange_operating_mic: Option<String>,
    pub price_provider: Option<String>,
}

/// The online securities among `ids` (`Security.online.where(id: ids)`), with the columns their
/// provider is picked from.
pub async fn price_sources(db: &Db, ids: &[Uuid]) -> sqlx::Result<Vec<PriceSource>> {
    sqlx::query_as(
        "SELECT id, ticker, exchange_operating_mic, price_provider FROM securities \
         WHERE NOT offline AND id = ANY($1) ORDER BY id",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// `Security#price_data_provider`: the provider the security's prices come from, or `None` when
/// the provider it is assigned is unavailable. Without an assignment, the first configured
/// provider serves it; when that is Yahoo standing in for a provider with no key, Yahoo serves only
/// the venues it supports. (Crypto prices belong to a provider RSure does not port.)
pub fn price_data_provider(
    providers: &Providers,
    source: &PriceSource,
) -> Option<Arc<dyn SecurityProvider>> {
    if let Some(name) = source
        .price_provider
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return providers.security_provider_for(name).cloned();
    }
    let default = providers.security_provider()?;
    if !providers.keyless_substitute(default.as_ref()) {
        return Some(default.clone());
    }
    default
        .venue_supported(source.exchange_operating_mic.as_deref(), &source.ticker)
        .then(|| default.clone())
}

/// `Account::MarketDataImporter`: the prices and rates one account needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountMarketDataImporter {
    account_id: Uuid,
    /// `accounts.currency`.
    currency: String,
    /// `Family#primary_currency_code`.
    family_currency: String,
}

impl AccountMarketDataImporter {
    /// The importer of an account, or `None` when the account does not exist or has no currency
    /// (a blank currency has no pairs to fetch).
    pub async fn load(db: &Db, account_id: Uuid) -> anyhow::Result<Option<Self>> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT a.currency, f.currency FROM accounts a \
             JOIN families f ON f.id = a.family_id WHERE a.id = $1",
        )
        .bind(account_id)
        .fetch_optional(db)
        .await?;
        Ok(row.and_then(|(currency, family_currency)| {
            Some(Self {
                account_id,
                currency: currency?,
                family_currency: primary_currency_code(family_currency.as_deref()),
            })
        }))
    }

    pub fn account_id(&self) -> Uuid {
        self.account_id
    }

    /// `Account::MarketDataImporter#import_all`: prices first, so their currencies are known when
    /// the rates are chosen.
    pub async fn import_all(&self, db: &Db, providers: &Providers) -> anyhow::Result<()> {
        self.import_security_prices(db, providers).await?;
        self.import_exchange_rates(db, providers).await
    }

    /// `Account::MarketDataImporter#import_exchange_rates`.
    pub async fn import_exchange_rates(
        &self,
        db: &Db,
        providers: &Providers,
    ) -> anyhow::Result<()> {
        if !self.needs_exchange_rates(db).await? {
            return Ok(());
        }
        if providers.exchange_rates.is_none() {
            return Ok(());
        }
        for ((source, target), start_date) in self.exchange_rate_pair_dates(db).await? {
            import_provider_rates(db, providers, &source, &target, start_date, today(), false)
                .await?;
        }
        Ok(())
    }

    /// `Account::MarketDataImporter#import_security_prices`: the prices of the online securities the
    /// account needs, then their details.
    pub async fn import_security_prices(
        &self,
        db: &Db,
        providers: &Providers,
    ) -> anyhow::Result<()> {
        if providers.securities.is_empty() {
            return Ok(());
        }
        let windows = self.price_windows(db).await?;
        if windows.is_empty() {
            return Ok(());
        }
        let windowed: Vec<Uuid> = windows.keys().copied().collect();
        for security_id in online_security_ids(db, Some(&windowed)).await? {
            let window = windows[&security_id];
            import_provider_prices(
                db,
                providers,
                security_id,
                window.start_date,
                window.end_date,
                false,
            )
            .await?;
            import_provider_details(db, providers, security_id, false).await?;
        }
        Ok(())
    }

    /// `Account::MarketDataImporter#price_windows`: the windows of the securities the account
    /// holds or traded.
    pub async fn price_windows(&self, db: &Db) -> anyhow::Result<BTreeMap<Uuid, Window>> {
        import_windows::for_account(db, self.account_id, today()).await
    }

    /// `Account::MarketDataImporter#exchange_rate_pair_dates`: each pair the account converts
    /// through, with the earliest date a rate is needed.
    pub async fn exchange_rate_pair_dates(
        &self,
        db: &Db,
    ) -> anyhow::Result<BTreeMap<(String, String), NaiveDate>> {
        let windows = self.price_windows(db).await?;
        let mut pair_dates: BTreeMap<(String, String), NaiveDate> = BTreeMap::new();

        // Entries in another currency: converted to the account currency and to the family currency.
        let entry_dates: Vec<(Option<String>, Option<NaiveDate>)> = sqlx::query_as(
            "SELECT currency, MIN(date) FROM entries \
             WHERE account_id = $1 AND currency <> $2 GROUP BY currency",
        )
        .bind(self.account_id)
        .bind(&self.currency)
        .fetch_all(db)
        .await?;
        for (source, first_date) in entry_dates {
            let (Some(source), Some(date)) = (source, first_date) else {
                continue;
            };
            let mut targets = vec![self.currency.clone()];
            if !targets.contains(&self.family_currency) {
                targets.push(self.family_currency.clone());
            }
            for target in targets {
                if target != source {
                    record_earliest(&mut pair_dates, &source, &target, date);
                }
            }
        }

        // The account currency converted to the family currency, from the account's start date.
        if self.is_foreign() {
            let start_date = self.start_date(db).await?;
            record_earliest(
                &mut pair_dates,
                &self.currency,
                &self.family_currency,
                start_date,
            );
        }

        // Foreign security prices: holdings convert each price to the account currency.
        for (source, date) in self.currency_start_dates(db, &windows).await? {
            record_earliest(&mut pair_dates, &source, &self.currency, date);
        }

        Ok(pair_dates)
    }

    /// `Account::MarketDataImporter#security_price_currency_start_dates`: the earliest required date
    /// per currency of the security prices that differ from the account currency. A currency whose
    /// prices all predate the security's required window is left out.
    pub async fn security_price_currency_start_dates(
        &self,
        db: &Db,
    ) -> anyhow::Result<BTreeMap<String, NaiveDate>> {
        let windows = self.price_windows(db).await?;
        self.currency_start_dates(db, &windows).await
    }

    /// `Account::MarketDataImporter#needs_exchange_rates?`.
    pub async fn needs_exchange_rates(&self, db: &Db) -> anyhow::Result<bool> {
        let windows = self.price_windows(db).await?;
        if self.has_multi_currency_entries(db).await? || self.is_foreign() {
            return Ok(true);
        }
        Ok(!self.currency_start_dates(db, &windows).await?.is_empty())
    }

    /// `Account.start_date`: the day before the account's first entry, or before today when it has
    /// none.
    pub async fn start_date(&self, db: &Db) -> anyhow::Result<NaiveDate> {
        let first_entry: Option<NaiveDate> =
            sqlx::query_scalar("SELECT MIN(date) FROM entries WHERE account_id = $1")
                .bind(self.account_id)
                .fetch_one(db)
                .await?;
        Ok(first_entry.unwrap_or_else(today) - Duration::days(1))
    }

    async fn currency_start_dates(
        &self,
        db: &Db,
        windows: &BTreeMap<Uuid, Window>,
    ) -> anyhow::Result<BTreeMap<String, NaiveDate>> {
        if windows.is_empty() {
            return Ok(BTreeMap::new());
        }
        let security_ids: Vec<Uuid> = windows.keys().copied().collect();
        let latest: Vec<(Option<Uuid>, String, Option<NaiveDate>)> = sqlx::query_as(
            "SELECT security_id, currency, MAX(date) FROM security_prices \
             WHERE security_id = ANY($1) AND currency <> $2 \
             GROUP BY security_id, currency",
        )
        .bind(&security_ids)
        .bind(&self.currency)
        .fetch_all(db)
        .await?;

        let mut dates: BTreeMap<String, NaiveDate> = BTreeMap::new();
        for (security_id, currency, latest_date) in latest {
            let (Some(security_id), Some(latest_date)) = (security_id, latest_date) else {
                continue;
            };
            let Some(window) = windows.get(&security_id) else {
                continue;
            };
            if latest_date < window.start_date {
                continue;
            }
            dates
                .entry(currency)
                .and_modify(|existing| *existing = (*existing).min(window.start_date))
                .or_insert(window.start_date);
        }
        Ok(dates)
    }

    async fn has_multi_currency_entries(&self, db: &Db) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE account_id = $1 AND currency <> $2)",
        )
        .bind(self.account_id)
        .bind(&self.currency)
        .fetch_one(db)
        .await?)
    }

    /// `Account::MarketDataImporter#foreign_account?`.
    fn is_foreign(&self) -> bool {
        self.currency != self.family_currency
    }
}

/// `Family::MarketDataRefresher`: downloads again the prices and rates a family's accounts use,
/// overwriting the stored values. Prices and rates are shared by every family, so each security and
/// pair is fetched once, over the widest window any account needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamilyMarketDataRefresher {
    family_id: Uuid,
}

impl FamilyMarketDataRefresher {
    pub fn new(family_id: Uuid) -> Self {
        Self { family_id }
    }

    /// `Family::MarketDataRefresher#refresh`. Prices come first: their currencies decide which rates
    /// are needed. A provider failure is written to the debug log, and the rest carries on.
    pub async fn refresh(&self, db: &Db, providers: &Providers) -> anyhow::Result<()> {
        self.refresh_security_prices(db, providers).await?;
        self.refresh_exchange_rates(db, providers).await
    }

    /// The price windows of the family's accounts, merged per security.
    pub async fn price_windows(&self, db: &Db) -> anyhow::Result<BTreeMap<Uuid, Window>> {
        let mut merged: BTreeMap<Uuid, Window> = BTreeMap::new();
        for importer in self.importers(db).await? {
            for (security_id, window) in importer.price_windows(db).await? {
                let combined = window.merge(merged.get(&security_id).copied());
                merged.insert(security_id, combined);
            }
        }
        Ok(merged)
    }

    /// The rate pairs of the family's accounts, each with its earliest date.
    pub async fn exchange_rate_pair_dates(
        &self,
        db: &Db,
    ) -> anyhow::Result<BTreeMap<(String, String), NaiveDate>> {
        let mut merged: BTreeMap<(String, String), NaiveDate> = BTreeMap::new();
        for importer in self.importers(db).await? {
            for (pair, start_date) in importer.exchange_rate_pair_dates(db).await? {
                merged
                    .entry(pair)
                    .and_modify(|existing| *existing = (*existing).min(start_date))
                    .or_insert(start_date);
            }
        }
        Ok(merged)
    }

    async fn importers(&self, db: &Db) -> anyhow::Result<Vec<AccountMarketDataImporter>> {
        let account_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 ORDER BY id")
                .bind(self.family_id)
                .fetch_all(db)
                .await?;
        let mut importers = Vec::with_capacity(account_ids.len());
        for account_id in account_ids {
            if let Some(importer) = AccountMarketDataImporter::load(db, account_id).await? {
                importers.push(importer);
            }
        }
        Ok(importers)
    }

    async fn refresh_security_prices(&self, db: &Db, providers: &Providers) -> anyhow::Result<()> {
        if providers.securities.is_empty() {
            return Ok(());
        }
        let windows = self.price_windows(db).await?;
        if windows.is_empty() {
            return Ok(());
        }

        let windowed: Vec<Uuid> = windows.keys().copied().collect();
        for source in price_sources(db, &windowed).await? {
            let window = windows[&source.id];
            let provider = price_data_provider(providers, &source);
            let provider_key = provider.as_ref().map(|p| p.name());
            let metadata = json!({ "security_id": source.id });

            // The price import reports a provider error as a message; the details are still asked.
            match import_provider_prices(
                db,
                providers,
                source.id,
                window.start_date,
                window.end_date,
                true,
            )
            .await
            {
                Ok((_, None)) => {}
                Ok((_, Some(message))) => {
                    self.report_provider_error(db, &message, provider_key, metadata.clone())
                        .await;
                }
                Err(error) => {
                    self.report_failure(db, &error, provider_key, metadata.clone())
                        .await;
                }
            }
            if let Err(error) = import_provider_details(db, providers, source.id, false).await {
                self.report_failure(db, &error, provider_key, metadata)
                    .await;
            }
        }
        Ok(())
    }

    async fn refresh_exchange_rates(&self, db: &Db, providers: &Providers) -> anyhow::Result<()> {
        if providers.exchange_rates.is_none() {
            return Ok(());
        }
        let provider = providers.configured_exchange_rate_provider.as_str();
        let end_date = end_date();
        for ((from, to), start_date) in self.exchange_rate_pair_dates(db).await? {
            if let Err(error) =
                import_provider_rates(db, providers, &from, &to, start_date, end_date, true).await
            {
                self.report_failure(
                    db,
                    &error,
                    Some(provider),
                    json!({ "from_currency": from, "to_currency": to }),
                )
                .await;
            }
        }
        Ok(())
    }

    async fn report_failure(
        &self,
        db: &Db,
        error: &anyhow::Error,
        provider: Option<&str>,
        metadata: Value,
    ) {
        tracing::error!(
            "Could not refresh market data for family {}: {error:#}",
            self.family_id
        );
        self.report_provider_error(db, &format!("{error:#}"), provider, metadata)
            .await;
    }

    async fn report_provider_error(
        &self,
        db: &Db,
        message: &str,
        provider: Option<&str>,
        metadata: Value,
    ) {
        let mut entry = DebugLog::new(
            "provider_sync_error",
            Level::Error,
            format!("Could not refresh market data: {message}"),
            "Family::MarketDataRefresher",
        )
        .with_family_id(self.family_id)
        .with_metadata(metadata);
        if let Some(provider) = provider {
            entry = entry.with_provider_key(provider);
        }
        capture(db, entry).await;
    }
}
