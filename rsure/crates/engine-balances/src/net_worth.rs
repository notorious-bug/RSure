//! `BalanceSheet::NetWorthBreakdownSeriesBuilder` and `BalanceSheet::NetWorthVelocity`: the
//! monthly net worth series the reports page draws with its per-group breakdown, and how fast net
//! worth moves along it.
//!
//! Sure caches the breakdown per period; here it is recomputed on each call.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::{Amount, Period, Series, Trend};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::balance_sheet::{
    ACCOUNTABLE_TYPES, Historical, accountable_color, accountable_key, active_until_dates,
    historical_accounts,
};
use crate::chart::{ChartError, ChartSeriesBuilder};

/// Monthly interval whatever the period's length, so the chart shows one point per month.
pub const INTERVAL: &str = "1 month";

/// One account group's value at a point: its accounts' balances, liabilities as positive amounts.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupPoint {
    pub name: String,
    pub color: &'static str,
    pub classification: String,
    pub value: Money,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownPoint {
    pub date: NaiveDate,
    pub date_formatted: String,
    pub value: Money,
    /// The change from the previous point; the first point has no prior month and reads flat.
    pub trend: Trend<Money>,
    pub assets: Money,
    pub liabilities: Money,
    pub groups: Vec<GroupPoint>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Breakdown {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub interval: &'static str,
    pub trend: Option<Trend<Money>>,
    pub values: Vec<BreakdownPoint>,
}

impl Breakdown {
    /// The payload the reports chart reads.
    pub fn as_json(&self) -> Value {
        json!({
            "start_date": self.start_date.to_string(),
            "end_date": self.end_date.to_string(),
            "interval": self.interval,
            "trend": self.trend.as_ref().map(Trend::as_json),
            "values": self.values.iter().map(|p| json!({
                "date": p.date.to_string(),
                "date_formatted": p.date_formatted,
                "value": p.value.as_json(),
                "trend": p.trend.as_json(),
                "assets": p.assets.as_json(),
                "liabilities": p.liabilities.as_json(),
                "groups": p.groups.iter().map(|g| json!({
                    "name": g.name,
                    "color": g.color,
                    "classification": g.classification,
                    "value": g.value.as_json(),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
}

/// `Accountable.display_name`: the group's plural name.
pub fn group_name(accountable_type: &str) -> String {
    let default = match accountable_type {
        "Depository" => "Cash",
        "Investment" => "Investments",
        "Crypto" => "Crypto",
        "Property" => "Properties",
        "Vehicle" => "Vehicles",
        "OtherAsset" => "Other Assets",
        "CreditCard" => "Credit Cards",
        "Loan" => "Loans",
        "OtherLiability" => "Other Liabilities",
        other => other,
    };
    kernel::i18n::t_or(
        &format!(
            "accounts.types_plural.{}",
            accountable_key(accountable_type)
        ),
        default,
    )
}

struct Context<'a> {
    db: &'a Db,
    currency: String,
    date_format: Option<String>,
    period: &'a Period,
}

impl Context<'_> {
    async fn series(
        &self,
        accounts: &[&Historical],
        favorable_direction: &str,
    ) -> Result<Series<Money>, ChartError> {
        ChartSeriesBuilder::new(
            accounts.iter().map(|a| a.id).collect(),
            &self.currency,
            self.period,
        )
        .interval(INTERVAL)
        .favorable_direction(favorable_direction)
        .account_active_until_dates(active_until_dates(accounts))
        .date_format(self.date_format.clone())
        .balance_series(self.db)
        .await
    }
}

struct Group {
    name: String,
    color: &'static str,
    classification: String,
    values_by_date: HashMap<NaiveDate, Money>,
}

/// A monthly net worth series for the viewer's historical accounts, each point carrying the
/// per-group breakdown (assets and liabilities, grouped by accountable type) for the tooltips.
pub async fn breakdown_series(
    db: &Db,
    family_id: Uuid,
    user_id: Option<Uuid>,
    period: &Period,
) -> Result<Breakdown, ChartError> {
    let (currency, date_format): (String, Option<String>) =
        sqlx::query_as("SELECT currency, date_format FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await?;
    let accounts = historical_accounts(db, family_id, user_id).await?;
    let context = Context {
        db,
        currency: currency.clone(),
        date_format,
        period,
    };

    let all: Vec<&Historical> = accounts.iter().collect();
    let net = context.series(&all, "up").await?;
    let groups = group_series(&context, &accounts).await?;

    let zero = Money::new(Decimal::ZERO, &currency);
    let mut previous: Option<Money> = None;
    let mut values = Vec::with_capacity(net.values().len());
    for point in net.values() {
        // The chart is drawn from this amount, so it needs the display rounding a serialized
        // series gets: a sub-unit residue would plot as a move between two identical prints.
        let current = point.value.for_display();
        let previous_value = previous.unwrap_or(current);
        let group_points: Vec<GroupPoint> = groups
            .iter()
            .map(|g| GroupPoint {
                name: g.name.clone(),
                color: g.color,
                classification: g.classification.clone(),
                value: g.values_by_date.get(&point.date).copied().unwrap_or(zero),
            })
            .collect();
        values.push(BreakdownPoint {
            date: point.date,
            date_formatted: point.date_formatted.clone(),
            value: current,
            trend: Trend::new(current, Some(previous_value), Some("up")),
            assets: classification_total(&group_points, "asset", &currency),
            liabilities: classification_total(&group_points, "liability", &currency),
            groups: group_points,
        });
        previous = Some(current);
    }

    Ok(Breakdown {
        start_date: period.start_date(),
        end_date: period.end_date(),
        interval: INTERVAL,
        trend: net.trend(),
        values,
    })
}

fn classification_total(points: &[GroupPoint], classification: &str, currency: &str) -> Money {
    let total: Decimal = points
        .iter()
        .filter(|g| g.classification == classification)
        .map(|g| g.value.amount())
        .sum();
    Money::new(total, currency)
}

/// Groups with some balance, assets first, each in `Accountable::TYPES` order.
async fn group_series(
    context: &Context<'_>,
    accounts: &[Historical],
) -> Result<Vec<Group>, ChartError> {
    let mut grouped: BTreeMap<(u8, usize, String), Vec<&Historical>> = BTreeMap::new();
    for account in accounts {
        let rank = ACCOUNTABLE_TYPES
            .iter()
            .position(|t| *t == account.accountable_type)
            .unwrap_or(usize::MAX);
        let class_rank = u8::from(account.classification != "asset");
        grouped
            .entry((class_rank, rank, account.accountable_type.clone()))
            .or_default()
            .push(account);
    }

    let mut groups = Vec::new();
    for ((class_rank, _, accountable_type), members) in grouped {
        let (classification, direction) = if class_rank == 0 {
            ("asset", "up")
        } else {
            ("liability", "down")
        };
        let series = context.series(&members, direction).await?;
        let values_by_date: HashMap<NaiveDate, Money> =
            series.values().iter().map(|p| (p.date, p.value)).collect();
        if values_by_date.values().all(|m| m.amount().is_zero()) {
            continue;
        }
        groups.push(Group {
            name: group_name(&accountable_type),
            color: accountable_color(&accountable_type),
            classification: classification.to_string(),
            values_by_date,
        });
    }
    Ok(groups)
}

/// Days in an average month: how a per-day pace becomes a monthly one.
pub fn days_per_month() -> Decimal {
    Decimal::new(3_652_425, 4) / Decimal::from(12)
}

/// Net worth change per month along a series' first and last points, or `None` when they are
/// less than a day apart. Amounts are the series' display-rounded ones.
pub fn monthly_pace(points: &[(NaiveDate, Decimal)]) -> Option<Decimal> {
    let ((first_date, first), (last_date, last)) = (points.first()?, points.last()?);
    if points.len() < 2 {
        return None;
    }
    let days = (*last_date - *first_date).num_days();
    if days <= 0 {
        return None;
    }
    Some((*last - *first) / Decimal::from(days) * days_per_month())
}

/// How fast net worth is moving over a period (velocity, per month) and how that pace compares
/// with the period immediately before it (momentum).
///
/// Both are read from [`breakdown_series`], the series the reports page draws. They are withheld
/// rather than guessed when the family's history does not cover the whole window compared: net
/// worth reads zero before the first entry, so a window starting earlier than the data would look
/// like a flat stretch, or like growth from nothing when an account is added mid-period.
#[derive(Debug, Clone)]
pub struct NetWorthVelocity {
    pub family_id: Uuid,
    pub user_id: Option<Uuid>,
    pub period: Period,
}

impl NetWorthVelocity {
    pub fn new(family_id: Uuid, user_id: Option<Uuid>, period: Period) -> Self {
        Self {
            family_id,
            user_id,
            period,
        }
    }

    /// The window of the same length ending the day before the period starts.
    pub fn prior_period(&self) -> Period {
        let start = self.period.start_date();
        Period::custom(
            start - chrono::Duration::days(self.period.days()),
            start.pred_opt().unwrap(),
        )
        .expect("the prior window ends before it starts")
    }

    /// Net worth change per month over the period.
    pub async fn velocity(&self, db: &Db) -> Result<Option<Money>, ChartError> {
        self.pace(db, &self.period).await
    }

    /// Velocity minus the prior period's velocity, or `None` when either is unknown.
    pub async fn momentum(&self, db: &Db) -> Result<Option<Money>, ChartError> {
        let (Some(velocity), Some(prior)) = (
            self.pace(db, &self.period).await?,
            self.pace(db, &self.prior_period()).await?,
        ) else {
            return Ok(None);
        };
        Ok(Some(Money::new(
            velocity.amount() - prior.amount(),
            &velocity.currency().iso_code,
        )))
    }

    async fn pace(&self, db: &Db, window: &Period) -> Result<Option<Money>, ChartError> {
        if !self.history_covers(db, window).await? {
            return Ok(None);
        }
        let breakdown = breakdown_series(db, self.family_id, self.user_id, window).await?;
        let points: Vec<(NaiveDate, Decimal)> = breakdown
            .values
            .iter()
            .map(|p| (p.date, p.value.amount()))
            .collect();
        let currency: String = sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
            .bind(self.family_id)
            .fetch_one(db)
            .await?;
        Ok(monthly_pace(&points).map(|pace| Money::new(pace, &currency)))
    }

    /// Every account that has history by the window's end must have it from the window's start.
    /// One account with a long history must not vouch for another that opens inside the window:
    /// its balance arrives from nothing, and the series counts that as growth. An account that
    /// opens after the window ends reads zero throughout it, so it does not hold it back.
    async fn history_covers(&self, db: &Db, window: &Period) -> Result<bool, ChartError> {
        let starts = self.account_start_dates(db).await?;
        let starts: Vec<NaiveDate> = starts
            .into_iter()
            .filter(|date| *date <= window.end_date())
            .collect();
        Ok(starts
            .iter()
            .max()
            .is_some_and(|max| *max <= window.start_date()))
    }

    /// The first date each account has history: its first posted entry or first balance,
    /// whichever is earlier. The series is drawn from balance rows, so an account with balances
    /// but no entries counts; pending transactions are left out. Accounts with neither add
    /// nothing to the series and are left out.
    async fn account_start_dates(&self, db: &Db) -> sqlx::Result<Vec<NaiveDate>> {
        let ids: Vec<Uuid> = historical_accounts(db, self.family_id, self.user_id)
            .await?
            .into_iter()
            .map(|a| a.id)
            .collect();
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT LEAST(e.first_entry, b.first_balance) FROM ( \
               SELECT account_id, min(date) AS first_entry FROM entries \
               WHERE account_id = ANY($1) AND {} GROUP BY account_id) e \
             FULL JOIN (SELECT account_id, min(date) AS first_balance FROM balances \
               WHERE account_id = ANY($1) GROUP BY account_id) b USING (account_id)",
            crate::sql::excluding_pending("entries")
        )))
        .bind(&ids)
        .fetch_all(db)
        .await
    }
}
