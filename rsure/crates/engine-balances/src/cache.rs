//! `Balance::SyncCache`: the account's entries and holdings values, loaded once per calculation
//! and converted into the account currency, so the calculators never query per day.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::fx;
use kernel::hooks::HoldingsValues;
use kernel::models::ValuationKind;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::diagnostics::{self, DebugLog};
use crate::facts::AccountFacts;
use crate::sql;

/// What an entry is, as far as the balance calculation cares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EntryKind {
    Transaction,
    Trade { qty: Decimal },
    Valuation(ValuationKind),
    Other,
}

/// An entry with its amount converted into the account currency.
#[derive(Debug, Clone)]
pub struct CachedEntry {
    pub id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub kind: EntryKind,
}

impl CachedEntry {
    pub fn is_transaction(&self) -> bool {
        self.kind == EntryKind::Transaction
    }

    pub fn is_trade(&self) -> bool {
        matches!(self.kind, EntryKind::Trade { .. })
    }
}

/// Where holdings values come from.
#[derive(Debug, Clone, Default)]
pub enum HoldingsSource {
    /// Read the account's `holdings` rows and convert them into the account currency.
    #[default]
    Table,
    /// Values already in the account currency, from the registered holdings materializer.
    Provided(HoldingsValues),
}

#[derive(Debug, Clone)]
pub struct SyncCacheOptions {
    /// Skips entries before this date; only safe when the caller seeds from a persisted prior day.
    pub start_date: Option<NaiveDate>,
    /// Off for read paths: a page render must not write diagnostics.
    pub report_missing_rates: bool,
    pub holdings: HoldingsSource,
}

impl Default for SyncCacheOptions {
    fn default() -> Self {
        Self {
            start_date: None,
            report_missing_rates: true,
            holdings: HoldingsSource::Table,
        }
    }
}

#[derive(Debug, Default)]
pub struct SyncCache {
    entries: Vec<CachedEntry>,
    by_date: HashMap<NaiveDate, Vec<usize>>,
    holdings_by_date: HashMap<NaiveDate, Decimal>,
    /// The dates whose holdings value counted a holding at 1:1.
    parity_dates: HashSet<NaiveDate>,
    /// Entries left out because no exchange rate converts them into the account currency.
    pub unconvertible_entry_count: usize,
    /// Holdings counted at 1:1 for the same reason.
    pub unconvertible_holding_count: usize,
    /// Holdings the holdings calculator priced at 1:1, stored in the account's currency and marked.
    pub priced_at_parity_holding_count: usize,
    pub newest_holding_date: Option<NaiveDate>,
    /// Warnings the load found, not yet written: [`SyncCache::load`] writes them at once, and
    /// [`SyncCache::load_deferred`] leaves them for a caller that holds an account lock.
    pub diagnostics: Vec<DebugLog>,
}

type RateCache = HashMap<(String, NaiveDate), Option<Decimal>>;

#[derive(Debug, sqlx::FromRow)]
struct EntryRow {
    id: Uuid,
    name: String,
    date: NaiveDate,
    amount: Decimal,
    currency: Option<String>,
    entryable_type: Option<String>,
    valuation_kind: Option<String>,
    trade_qty: Option<Decimal>,
    custom_rate: Option<Value>,
}

/// `custom_rate.present?` then `to_d`: `None` when absent, `Some(0)` for a value that isn't a number.
fn custom_rate(value: &Option<Value>) -> Option<Decimal> {
    match value.as_ref()? {
        Value::Null | Value::Bool(false) => None,
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) => Some(
            text.trim()
                .parse::<Decimal>()
                .or_else(|_| Decimal::from_scientific(text.trim()))
                .unwrap_or_default(),
        ),
        Value::Number(number) => Some(
            number
                .to_string()
                .parse::<Decimal>()
                .or_else(|_| Decimal::from_scientific(&number.to_string()))
                .unwrap_or_default(),
        ),
        _ => Some(Decimal::ZERO),
    }
}

async fn rate(
    db: &Db,
    rates: &mut RateCache,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Decimal>> {
    let key = (from.to_string(), date);
    if let Some(found) = rates.get(&key) {
        return Ok(*found);
    }
    let found = fx::rate(db, from, to, date).await?;
    rates.insert(key, found);
    Ok(found)
}

impl SyncCache {
    /// Loads the cache and writes its diagnostics (when the options ask for them).
    pub async fn load(
        db: &Db,
        account: &AccountFacts,
        today: NaiveDate,
        options: SyncCacheOptions,
    ) -> sqlx::Result<Self> {
        let mut cache = Self::load_deferred(db, account, today, options).await?;
        diagnostics::capture_all(db, std::mem::take(&mut cache.diagnostics)).await;
        Ok(cache)
    }

    /// Like [`SyncCache::load`], but returns the diagnostics in `cache.diagnostics` instead of
    /// writing them, for a caller that holds the account row lock and writes them after commit.
    pub async fn load_deferred(
        db: &Db,
        account: &AccountFacts,
        today: NaiveDate,
        options: SyncCacheOptions,
    ) -> sqlx::Result<Self> {
        let mut cache = SyncCache::default();
        let mut missing_entry_pairs: BTreeSet<String> = BTreeSet::new();
        let mut missing_holding_pairs: BTreeSet<String> = BTreeSet::new();
        let mut rates = RateCache::new();

        // Settled entries without split parents, not dated after today: scheduled (future-dated)
        // entries must not affect the balance until their date arrives.
        let rows: Vec<EntryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT entries.id, entries.name, entries.date, entries.amount, entries.currency, \
                    entries.entryable_type, v.kind AS valuation_kind, tr.qty AS trade_qty, \
                    COALESCE(tr.extra, tx.extra) -> 'exchange_rate' AS custom_rate \
             FROM entries \
             LEFT JOIN valuations v ON entries.entryable_type = 'Valuation' AND v.id = entries.entryable_id \
             LEFT JOIN trades tr ON entries.entryable_type = 'Trade' AND tr.id = entries.entryable_id \
             LEFT JOIN transactions tx ON entries.entryable_type = 'Transaction' AND tx.id = entries.entryable_id \
             WHERE entries.account_id = $1 AND {} AND {} AND entries.date <= $2 \
               AND ($3::date IS NULL OR entries.date >= $3) \
             ORDER BY entries.date, entries.created_at, entries.id",
            sql::excluding_pending("entries"),
            sql::excluding_split_parents("entries"),
        )))
        .bind(account.id)
        .bind(today)
        .bind(options.start_date)
        .fetch_all(db)
        .await?;

        for row in rows {
            let currency = row
                .currency
                .clone()
                .unwrap_or_else(|| account.currency.clone());
            let amount = if currency == account.currency {
                row.amount
            } else {
                let rate = match custom_rate(&row.custom_rate) {
                    Some(custom) => Some(custom),
                    None => rate(db, &mut rates, &currency, &account.currency, row.date).await?,
                };
                match rate {
                    Some(rate) if rate > Decimal::ZERO => row.amount * rate,
                    _ => {
                        // Dropped, not converted at a made-up rate: a 1:1 fallback would misstate
                        // the balance by the FX gap, and failing would abandon the whole account.
                        cache.unconvertible_entry_count += 1;
                        missing_entry_pairs.insert(format!("{currency}->{}", account.currency));
                        continue;
                    }
                }
            };
            let kind = match row.entryable_type.as_deref() {
                Some("Transaction") => EntryKind::Transaction,
                Some("Trade") => EntryKind::Trade {
                    qty: row.trade_qty.unwrap_or_default(),
                },
                Some("Valuation") => EntryKind::Valuation(
                    row.valuation_kind
                        .as_deref()
                        .and_then(ValuationKind::parse)
                        .unwrap_or(ValuationKind::Reconciliation),
                ),
                _ => EntryKind::Other,
            };
            let index = cache.entries.len();
            cache.by_date.entry(row.date).or_default().push(index);
            cache.entries.push(CachedEntry {
                id: row.id,
                name: row.name,
                date: row.date,
                amount,
                kind,
            });
        }

        match options.holdings {
            HoldingsSource::Provided(values) => {
                cache.newest_holding_date = values.totals.keys().next_back().copied();
                cache.holdings_by_date = values.totals.into_iter().collect();
                cache.parity_dates = values.parity_dates.into_iter().collect();
            }
            HoldingsSource::Table => {
                let holdings: Vec<(NaiveDate, Decimal, String, bool)> = sqlx::query_as(
                    "SELECT date, amount, currency, price_at_parity FROM holdings WHERE account_id = $1",
                )
                .bind(account.id)
                .fetch_all(db)
                .await?;
                for (date, amount, currency, price_at_parity) in holdings {
                    cache.newest_holding_date = cache.newest_holding_date.max(Some(date));
                    let converted = if currency == account.currency {
                        amount
                    } else {
                        match rate(db, &mut rates, &currency, &account.currency, date).await? {
                            Some(rate) if rate > Decimal::ZERO => amount * rate,
                            _ => {
                                // 1:1 misstates the holding by the FX gap, but dropping it would be
                                // worse: cash is derived as total minus holdings, so a dropped
                                // holding would reappear as phantom cash.
                                cache.unconvertible_holding_count += 1;
                                if !amount.is_zero() {
                                    cache.parity_dates.insert(date);
                                }
                                missing_holding_pairs
                                    .insert(format!("{currency}->{}", account.currency));
                                amount
                            }
                        }
                    };
                    if price_at_parity {
                        cache.priced_at_parity_holding_count += 1;
                        if !amount.is_zero() {
                            cache.parity_dates.insert(date);
                        }
                    }
                    *cache.holdings_by_date.entry(date).or_default() += converted;
                }
            }
        }

        if options.report_missing_rates {
            if cache.unconvertible_entry_count > 0 {
                let count = cache.unconvertible_entry_count;
                cache.diagnostics.push(report(
                    account,
                    format!(
                        "Excluded {count} {} from balance calculation: no exchange rate available",
                        pluralize("entry", "entries", count)
                    ),
                    json!({ "unconvertible_entry_count": count }),
                    &missing_entry_pairs,
                ));
            }
            // A row the holdings calculator priced at 1:1 is already in the account's currency,
            // so its pair is not known here; it is counted beside the rest.
            let at_parity =
                cache.unconvertible_holding_count + cache.priced_at_parity_holding_count;
            if at_parity > 0 {
                cache.diagnostics.push(report(
                    account,
                    format!(
                        "Valued {at_parity} {} at a 1:1 rate: no exchange rate available",
                        pluralize("holding", "holdings", at_parity)
                    ),
                    json!({
                        "unconvertible_holding_count": cache.unconvertible_holding_count,
                        "priced_at_parity_holding_count": cache.priced_at_parity_holding_count,
                    }),
                    &missing_holding_pairs,
                ));
            }
        }

        Ok(cache)
    }

    /// Every entry the calculation uses, in date order.
    pub fn entries(&self) -> &[CachedEntry] {
        &self.entries
    }

    /// The valuation dated `date`, if any.
    pub fn valuation(&self, date: NaiveDate) -> Option<&CachedEntry> {
        self.on(date)
            .find(|entry| matches!(entry.kind, EntryKind::Valuation(_)))
    }

    /// The transactions and trades dated `date`.
    pub fn flow_entries(&self, date: NaiveDate) -> Vec<&CachedEntry> {
        self.on(date)
            .filter(|entry| entry.is_transaction() || entry.is_trade())
            .collect()
    }

    /// True when `date`'s holdings value counted a holding at 1:1, so the balance built from it is
    /// wrong by the FX gap.
    pub fn holdings_valued_at_parity(&self, date: NaiveDate) -> bool {
        self.parity_dates.contains(&date)
    }

    /// The holdings' value on `date`, 0 when there are none.
    pub fn holdings_value(&self, date: NaiveDate) -> Decimal {
        self.holdings_by_date
            .get(&date)
            .copied()
            .unwrap_or_default()
    }

    fn on(&self, date: NaiveDate) -> impl Iterator<Item = &CachedEntry> {
        self.by_date
            .get(&date)
            .into_iter()
            .flatten()
            .map(|index| &self.entries[*index])
    }
}

fn pluralize(singular: &'static str, plural: &'static str, count: usize) -> &'static str {
    if count == 1 { singular } else { plural }
}

fn report(
    account: &AccountFacts,
    message: String,
    counts: Value,
    pairs: &BTreeSet<String>,
) -> DebugLog {
    let mut metadata = json!({
        "account_currency": account.currency,
        "missing_rate_pairs": pairs.iter().collect::<Vec<_>>(),
    });
    if let (Some(target), Some(extra)) = (metadata.as_object_mut(), counts.as_object()) {
        target.extend(extra.clone());
    }
    DebugLog {
        category: "sync",
        level: "warn",
        source: "Balance::SyncCache",
        message,
        account_id: Some(account.id),
        family_id: Some(account.family_id),
        provider_key: None,
        metadata,
    }
}
