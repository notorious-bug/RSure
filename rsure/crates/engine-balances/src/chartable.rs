//! `Account::Chartable`: an account's own chart series and the version its sparkline is cached by.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::{Period, Series};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::chart::{ChartError, ChartSeriesBuilder};
use crate::normalizer::{self, View};

/// `Account::Chartable::SPARKLINE_CACHE_VERSION`.
pub const SPARKLINE_CACHE_VERSION: &str = "v4";

/// `Account#favorable_direction`: a rise is good for an asset, a fall for a liability.
pub fn favorable_direction(classification: &str) -> &'static str {
    if classification == "asset" {
        "up"
    } else {
        "down"
    }
}

/// The chart series of one account over `period`, in the account's own currency, for `view`;
/// a linked investment account's history is trimmed to what its provider supports.
pub async fn balance_series(
    db: &Db,
    account_id: Uuid,
    period: &Period,
    view: View,
    interval: Option<&str>,
) -> Result<Series<Money>, ChartError> {
    let (currency, classification, date_format): (String, String, Option<String>) = sqlx::query_as(
        "SELECT a.currency, a.classification::text, f.date_format FROM accounts a \
             JOIN families f ON f.id = a.family_id WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_one(db)
    .await?;
    let mut builder = ChartSeriesBuilder::new(vec![account_id], &currency, period)
        .favorable_direction(favorable_direction(&classification))
        .date_format(date_format);
    if let Some(interval) = interval {
        builder = builder.interval(interval);
    }
    let series = match view {
        View::Balance => builder.balance_series(db).await?,
        View::CashBalance => builder.cash_balance_series(db).await?,
        View::HoldingsBalance => builder.holdings_balance_series(db).await?,
        View::Gains => builder.gains_series(db).await?,
    };
    Ok(normalizer::normalize(db, account_id, series, view).await?)
}

/// Ruby's `Time#to_f`: seconds since the epoch with the fraction.
fn seconds(time: NaiveDateTime) -> f64 {
    time.and_utc().timestamp() as f64 + f64::from(time.and_utc().timestamp_subsec_micros()) / 1e6
}

fn rows_version(count: i64, max_updated_at: Option<NaiveDateTime>) -> String {
    let max = max_updated_at.map_or(String::new(), |t| seconds(t).to_string());
    format!("{count}-{max}")
}

struct Facts {
    id: Uuid,
    updated_at: NaiveDateTime,
    investment: bool,
    family_synced_at: Option<NaiveDateTime>,
    balances: String,
    providers: String,
    last_synced_at: Option<NaiveDateTime>,
}

fn version_of(facts: &Facts, today: NaiveDate, locale: &str) -> String {
    let key = [
        "account_sparkline".to_string(),
        SPARKLINE_CACHE_VERSION.to_string(),
        facts.id.to_string(),
        seconds(facts.updated_at).to_string(),
        facts
            .last_synced_at
            .map_or(String::new(), |t| seconds(t).to_string()),
        facts.balances.clone(),
        facts.providers.clone(),
        today.to_string(),
        if facts.investment {
            facts
                .family_synced_at
                .map_or(String::new(), |t| seconds(t).to_string())
        } else {
            String::new()
        },
    ]
    .join("_");
    let digest = Sha256::digest(format!("{key}_{locale}").as_bytes());
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

type AccountRow = (Uuid, NaiveDateTime, bool, Option<NaiveDateTime>);

const ACCOUNT_SQL: &str = "SELECT a.id, a.updated_at, a.accountable_type IN ('Investment', 'Crypto'), \
       f.latest_sync_completed_at FROM accounts a JOIN families f ON f.id = a.family_id \
     WHERE a.id = ANY($1)";

/// `Account#sparkline_version`, read with a few queries per account: changes whenever the
/// sparkline's cached series would.
pub async fn sparkline_version(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    locale: &str,
) -> sqlx::Result<String> {
    let (id, updated_at, investment, family_synced_at): AccountRow = sqlx::query_as(ACCOUNT_SQL)
        .bind([account_id])
        .fetch_one(db)
        .await?;
    let (count, max): (i64, Option<NaiveDateTime>) =
        sqlx::query_as("SELECT count(*), max(updated_at) FROM balances WHERE account_id = $1")
            .bind(id)
            .fetch_one(db)
            .await?;
    let (pcount, pmax): (i64, Option<NaiveDateTime>) = sqlx::query_as(
        "SELECT count(*), max(updated_at) FROM account_providers WHERE account_id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let last_synced_at: Option<NaiveDateTime> = sqlx::query_scalar(
        "SELECT completed_at FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1 \
           AND status = 'completed' ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .flatten();
    let facts = Facts {
        id,
        updated_at,
        investment,
        family_synced_at,
        balances: rows_version(count, max),
        providers: rows_version(pcount, pmax),
        last_synced_at,
    };
    Ok(version_of(&facts, today, locale))
}

/// `Account.sparkline_versions`: the versions of many accounts from three grouped queries.
pub async fn sparkline_versions(
    db: &Db,
    account_ids: &[Uuid],
    today: NaiveDate,
    locale: &str,
) -> sqlx::Result<HashMap<Uuid, String>> {
    let accounts: Vec<AccountRow> = sqlx::query_as(ACCOUNT_SQL)
        .bind(account_ids)
        .fetch_all(db)
        .await?;
    let grouped = |table: &'static str| async move {
        let rows: Vec<(Uuid, i64, Option<NaiveDateTime>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT account_id, count(*), max(updated_at) FROM {table} \
                 WHERE account_id = ANY($1) GROUP BY account_id"
            )))
            .bind(account_ids)
            .fetch_all(db)
            .await?;
        Ok::<_, sqlx::Error>(
            rows.into_iter()
                .map(|(id, count, max)| (id, rows_version(count, max)))
                .collect::<HashMap<_, _>>(),
        )
    };
    let balances = grouped("balances").await?;
    let providers = grouped("account_providers").await?;
    let synced: Vec<(Uuid, Option<NaiveDateTime>)> = sqlx::query_as(
        "SELECT DISTINCT ON (syncable_id) syncable_id, completed_at FROM syncs \
         WHERE syncable_type = 'Account' AND syncable_id = ANY($1) AND status = 'completed' \
         ORDER BY syncable_id, created_at DESC, id DESC",
    )
    .bind(account_ids)
    .fetch_all(db)
    .await?;
    let synced: HashMap<Uuid, Option<NaiveDateTime>> = synced.into_iter().collect();

    Ok(accounts
        .into_iter()
        .map(|(id, updated_at, investment, family_synced_at)| {
            let facts = Facts {
                id,
                updated_at,
                investment,
                family_synced_at,
                balances: balances
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| rows_version(0, None)),
                providers: providers
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| rows_version(0, None)),
                last_synced_at: synced.get(&id).copied().flatten(),
            };
            (id, version_of(&facts, today, locale))
        })
        .collect())
}
