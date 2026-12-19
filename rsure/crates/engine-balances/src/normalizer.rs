//! `Balance::LinkedInvestmentSeriesNormalizer`: trims a linked investment account's chart series
//! to the history a provider actually supports, and aligns its inception point.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::{Series, SeriesValue, Trend};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::chart::{ChartError, ChartSeriesBuilder};

/// Which series of the account is being normalized; it decides the inception value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Balance,
    CashBalance,
    HoldingsBalance,
    Gains,
}

impl View {
    /// `Account::Chartable#balance_series` accepts exactly these views.
    pub fn parse(name: &str) -> Option<View> {
        match name {
            "balance" => Some(View::Balance),
            "cash_balance" => Some(View::CashBalance),
            "holdings_balance" => Some(View::HoldingsBalance),
            "gains" => Some(View::Gains),
            _ => None,
        }
    }
}

/// `(date, security ids)` of the provider holding snapshots, newest first.
type Snapshots = Vec<(NaiveDate, Vec<Uuid>)>;

/// The earliest date the provider's holding snapshots are stable from: the run of newest
/// snapshots that all hold the same securities.
fn stable_start(snapshots: &[(NaiveDate, Vec<Uuid>)]) -> Option<NaiveDate> {
    let (latest_date, latest_ids) = snapshots.first()?;
    if latest_ids.is_empty() {
        return Some(*latest_date);
    }
    snapshots
        .iter()
        .take_while(|(_, ids)| ids == latest_ids)
        .map(|(date, _)| *date)
        .last()
        .or(Some(*latest_date))
}

async fn provider_snapshots(
    db: &Db,
    account_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, Snapshots>> {
    let rows: Vec<(Uuid, NaiveDate, Vec<Uuid>)> = sqlx::query_as(
        "SELECT account_id, date, array_agg(security_id ORDER BY security_id) FROM holdings \
         WHERE account_id = ANY($1) AND account_provider_id IS NOT NULL \
         GROUP BY account_id, date ORDER BY account_id, date DESC",
    )
    .bind(account_ids)
    .fetch_all(db)
    .await?;
    let mut by_account: HashMap<Uuid, Snapshots> = HashMap::new();
    for (account_id, date, ids) in rows {
        by_account.entry(account_id).or_default().push((date, ids));
    }
    Ok(by_account)
}

/// The first posted provider activity of each account: entries other than valuations that a
/// provider imported, pending ones left out.
async fn activity_dates(db: &Db, account_ids: &[Uuid]) -> sqlx::Result<BTreeMap<Uuid, NaiveDate>> {
    let rows: Vec<(Uuid, NaiveDate)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT account_id, min(date) FROM entries \
         WHERE account_id = ANY($1) AND {} AND source IS NOT NULL \
           AND entryable_type != 'Valuation' GROUP BY account_id",
        crate::sql::excluding_pending("entries")
    )))
    .bind(account_ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Every account's own supported-history start: where its provider history begins. An account
/// with none is left out.
async fn supported_history_start_by_account(
    db: &Db,
    account_ids: &[Uuid],
) -> sqlx::Result<BTreeMap<Uuid, NaiveDate>> {
    if account_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let activity = activity_dates(db, account_ids).await?;
    let snapshots = provider_snapshots(db, account_ids).await?;
    Ok(account_ids
        .iter()
        .filter_map(|id| {
            let stable = snapshots.get(id).and_then(|s| stable_start(s));
            let start = [activity.get(id).copied(), stable]
                .into_iter()
                .flatten()
                .min()?;
            Some((*id, start))
        })
        .collect())
}

/// The latest of the accounts' own supported-history start dates, or `None` when no account has
/// any provider history.
pub async fn common_supported_history_start_date(
    db: &Db,
    account_ids: &[Uuid],
) -> sqlx::Result<Option<NaiveDate>> {
    Ok(supported_history_start_by_account(db, account_ids)
        .await?
        .values()
        .max()
        .copied())
}

/// Every account's own start: where its provider history begins, or, for an account with none (a
/// manual one, or one whose provider sends only valuations), its first balance. Its balances are
/// then its own history, not zeros before a broker's first snapshot, and trimming to a linked
/// broker's start must not cut them out of a mixed series.
pub async fn earliest_history_start_date(
    db: &Db,
    account_ids: &[Uuid],
) -> sqlx::Result<Option<NaiveDate>> {
    let supported = supported_history_start_by_account(db, account_ids).await?;
    let own_history_ids: Vec<Uuid> = account_ids
        .iter()
        .filter(|id| !supported.contains_key(id))
        .copied()
        .collect();
    let own_starts: Vec<NaiveDate> = if own_history_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            "SELECT MIN(date) FROM balances WHERE account_id = ANY($1) GROUP BY account_id",
        )
        .bind(&own_history_ids)
        .fetch_all(db)
        .await?
    };
    Ok(supported.values().copied().chain(own_starts).min())
}

/// Where [`trim_to_supported_history`] starts a series of several accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryStart {
    /// Where every linked account has history.
    Common,
    /// Where any linked account does, so a broker's history survives a later broker being linked:
    /// for a series whose accounts did not all exist at once, such as one that keeps disabled
    /// accounts up to their cut-off.
    Earliest,
}

/// `trim_to_supported_history`: drops the points before linked accounts in `account_ids` have real
/// history, so a series built from balances alone does not chart flat zeros before a broker's
/// first snapshot. A series the caller built itself (with cut-off dates, or from holdings or
/// gains) gets the same trim as [`aggregate_account_ids`] applies to its own.
pub async fn trim_to_supported_history(
    db: &Db,
    series: Series<Money>,
    account_ids: &[Uuid],
    history_start: HistoryStart,
) -> sqlx::Result<Series<Money>> {
    let start = match history_start {
        HistoryStart::Common => common_supported_history_start_date(db, account_ids).await?,
        HistoryStart::Earliest => earliest_history_start_date(db, account_ids).await?,
    };
    let Some(start) = start else {
        return Ok(series);
    };
    let trimmed: Vec<SeriesValue<Money>> = series
        .values()
        .iter()
        .filter(|v| v.date >= start)
        .cloned()
        .collect();
    if trimmed.is_empty() || trimmed.len() == series.values().len() {
        return Ok(series);
    }
    let direction = series.favorable_direction().to_string();
    Ok(Series::new(
        trimmed[0].date,
        series.end_date(),
        series.interval(),
        flatten_first_trend(trimmed, &direction),
        &direction,
    ))
}

/// The first point of a series has nothing before it to compare against; the builders already
/// emit it flat. After a trim the new first point still carries the change against the point that
/// was just removed, so a tooltip would report a move out of history the chart no longer draws.
fn flatten_first_trend(
    mut values: Vec<SeriesValue<Money>>,
    favorable_direction: &str,
) -> Vec<SeriesValue<Money>> {
    if let Some(first) = values.first_mut() {
        first.trend = Trend::new(first.value, Some(first.value), Some(favorable_direction));
    }
    values
}

/// `LinkedInvestmentSeriesNormalizer.aggregate_account_ids`: the combined balance series, trimmed
/// to the date every account has supported history from.
pub async fn aggregate_account_ids(
    db: &Db,
    account_ids: &[Uuid],
    currency: &str,
    period: &kernel::period::Period,
    favorable_direction: &str,
    interval: &str,
) -> Result<Series<Money>, ChartError> {
    let series = ChartSeriesBuilder::new(account_ids.to_vec(), currency, period)
        .favorable_direction(favorable_direction)
        .interval(interval)
        .balance_series(db)
        .await?;
    Ok(trim_to_supported_history(db, series, account_ids, HistoryStart::Common).await?)
}

struct AccountFacts {
    id: Uuid,
    investment: bool,
    linked: bool,
    date_format: Option<String>,
}

async fn account_facts(db: &Db, account_id: Uuid) -> sqlx::Result<AccountFacts> {
    let (investment, linked, date_format): (bool, bool, Option<String>) = sqlx::query_as(
        "SELECT a.accountable_type IN ('Investment', 'Crypto'), \
           (EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
              OR EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
              OR EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id)), \
           f.date_format \
         FROM accounts a JOIN families f ON f.id = a.family_id WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_one(db)
    .await?;
    Ok(AccountFacts {
        id: account_id,
        investment,
        linked,
        date_format,
    })
}

/// The first supported history date of one account: the earlier of its first provider activity
/// and the start of its stable provider holdings.
pub async fn supported_history_start_date(
    db: &Db,
    account_id: Uuid,
) -> sqlx::Result<Option<NaiveDate>> {
    Ok(first_activity_and_stable(db, account_id).await?.0)
}

/// `resets_point_on?`: true when a point the balance query sampled on `date` is replaced by the
/// balance before that day's activity: the date is where supported history starts and is the
/// first provider activity date. The replacement can equal the day's close, so its value cannot
/// tell it apart.
pub async fn resets_point_on(db: &Db, account_id: Uuid, date: NaiveDate) -> sqlx::Result<bool> {
    let (supported, activity) = first_activity_and_stable(db, account_id).await?;
    Ok(supported == Some(date) && activity == Some(date))
}

/// `(supported start, first provider activity date)`.
async fn first_activity_and_stable(
    db: &Db,
    account_id: Uuid,
) -> sqlx::Result<(Option<NaiveDate>, Option<NaiveDate>)> {
    let ids = [account_id];
    let activity = activity_dates(db, &ids).await?.get(&account_id).copied();
    let snapshots = provider_snapshots(db, &ids).await?;
    let stable = snapshots.get(&account_id).and_then(|s| stable_start(s));
    Ok(([activity, stable].into_iter().flatten().min(), activity))
}

/// `(date, amount)` of the account's opening anchor valuation.
async fn opening_anchor(db: &Db, account_id: Uuid) -> sqlx::Result<Option<(NaiveDate, Decimal)>> {
    sqlx::query_as(
        "SELECT e.date, e.amount FROM entries e JOIN valuations v \
           ON e.entryable_type = 'Valuation' AND v.id = e.entryable_id \
         WHERE e.account_id = $1 AND v.kind = 'opening_anchor' \
         ORDER BY e.date LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await
}

fn opening_point(
    date: NaiveDate,
    date_formatted: Option<String>,
    value: Money,
    favorable_direction: &str,
    date_format: Option<&str>,
) -> SeriesValue<Money> {
    SeriesValue {
        date,
        date_formatted: date_formatted
            .unwrap_or_else(|| Series::<Money>::format_date(date, date_format)),
        value,
        trend: Trend::new(value, None, Some(favorable_direction)),
    }
}

/// Normalizes the chart series of a linked investment account by trimming unsupported history
/// and aligning the inception boundary; any other series is returned as it is.
///
/// A deposit on the opening day then reads as a change in value rather than as the starting
/// value.
pub async fn normalize(
    db: &Db,
    account_id: Uuid,
    series: Series<Money>,
    view: View,
) -> sqlx::Result<Series<Money>> {
    let facts = account_facts(db, account_id).await?;
    if !(facts.linked && facts.investment) {
        return Ok(series);
    }
    let (first_supported, first_activity) = first_activity_and_stable(db, facts.id).await?;
    let Some(first_supported) = first_supported else {
        return Ok(series);
    };
    let mut active: Vec<SeriesValue<Money>> = series
        .values()
        .iter()
        .filter(|v| v.date >= first_supported)
        .cloned()
        .collect();
    let Some(first) = active.first() else {
        return Ok(series);
    };
    let anchor = opening_anchor(db, facts.id).await?;
    let amount = match view {
        View::Gains | View::HoldingsBalance => Decimal::ZERO,
        View::CashBalance | View::Balance => match anchor {
            Some((date, balance)) if date == first_supported => balance,
            _ => Decimal::ZERO,
        },
    };
    let opening_money = Money::new(amount, &first.value.currency().iso_code);
    let direction = series.favorable_direction();
    let date_format = facts.date_format.as_deref();

    if first_supported >= series.start_date() && first.date > first_supported {
        // Periodic sampling missed the exact opening date: prepend a point on it with the
        // initial balance, only when the inception falls inside the requested range.
        active.insert(
            0,
            opening_point(first_supported, None, opening_money, direction, date_format),
        );
    } else if first.date == first_supported && first_activity == Some(first_supported) {
        // Sampling landed exactly on the first provider activity: the first point carries the
        // day's closing balance, which already includes it. Reset it to the balance before.
        let formatted = first.date_formatted.clone();
        let date = first.date;
        active[0] = opening_point(date, Some(formatted), opening_money, direction, date_format);
    }

    let unchanged = active.first().map(|v| v.date) == series.values().first().map(|v| v.date)
        && active.len() == series.values().len()
        && active.first().map(|v| v.value) == series.values().first().map(|v| v.value);
    if unchanged {
        return Ok(series);
    }
    Ok(Series::new(
        active[0].date,
        series.end_date(),
        series.interval(),
        active,
        direction,
    ))
}
