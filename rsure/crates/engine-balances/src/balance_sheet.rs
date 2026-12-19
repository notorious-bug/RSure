//! `BalanceSheet`: what a family owns and owes, grouped for the dashboard and the sidebar, and
//! the net worth series.
//!
//! Sure caches the visible account ids and the series; here they are recomputed on each call.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::money::Money;
use kernel::name_sort_key::{accountable_group, name_sort_key};
use kernel::period::{Period, Series};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::FromRow;
use uuid::Uuid;

use crate::chart::{ChartError, ChartSeriesBuilder};

/// Sure's `Accountable::TYPES`: the order account groups show in.
pub const ACCOUNTABLE_TYPES: [&str; 9] = [
    "Depository",
    "Investment",
    "Crypto",
    "Property",
    "Vehicle",
    "OtherAsset",
    "CreditCard",
    "Loan",
    "OtherLiability",
];

/// The group's colour, from the accountable class.
pub fn accountable_color(accountable_type: &str) -> &'static str {
    match accountable_type {
        "Depository" => "#875BF7",
        "Investment" => "#1570EF",
        "Crypto" => "#737373",
        "Property" => "#06AED4",
        "Vehicle" => "#F23E94",
        "OtherAsset" => "#12B76A",
        "CreditCard" => "#F13636",
        "Loan" => "#D444F1",
        _ => "#737373",
    }
}

/// Underscored accountable type, as in `Accountable#key`: `OtherAsset` is `other_asset`.
pub fn accountable_key(accountable_type: &str) -> String {
    let mut key = String::new();
    for (index, c) in accountable_type.chars().enumerate() {
        if c.is_uppercase() && index > 0 {
            key.push('_');
        }
        key.extend(c.to_lowercase());
    }
    key
}

/// Who is looking: shared accounts are visible and counted according to them.
#[derive(Debug, Clone)]
pub struct Viewer {
    pub user_id: Uuid,
    /// `users.default_account_order`, `name_asc` when unset.
    pub account_order: String,
    /// Account ids per account group, as the user dragged them.
    pub manual_account_order: Map<String, Value>,
}

/// An account with its balance in the family's currency.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    pub id: Uuid,
    pub name: String,
    pub accountable_type: String,
    /// The depository subtype (`checking`, `savings`, `cash`...); `None` for every other account.
    pub subtype: Option<String>,
    pub classification: String,
    pub currency: String,
    pub balance: Decimal,
    /// Zero when the currency has no rate at all: the account counts for nothing in the totals.
    pub converted_balance: Decimal,
    pub syncing: bool,
    pub included_in_finances: bool,
    pub exclude_from_reports: bool,
}

#[derive(Debug, Clone)]
pub struct AccountGroup {
    pub accountable_type: String,
    pub color: &'static str,
    pub accounts: Vec<AccountRow>,
    pub classification: String,
    pub currency: String,
    classification_total: Decimal,
}

impl AccountGroup {
    /// `Accountable#key`.
    pub fn key(&self) -> String {
        accountable_key(&self.accountable_type)
    }

    /// A stable DOM id: `asset_depository`, or `mobile_all_depository`.
    pub fn dom_id(&self, tab: Option<&str>, mobile: bool) -> String {
        let mut parts = Vec::new();
        if mobile {
            parts.push("mobile".to_string());
        }
        parts.push(tab.map_or_else(|| self.classification.clone(), str::to_string));
        parts.push(self.key());
        parts.join("_")
    }

    /// Counts the same accounts as the classification total and net worth.
    pub fn total(&self) -> Decimal {
        counted_total(&self.accounts)
    }

    pub fn money_total(&self) -> Money {
        Money::new(self.total(), &self.currency)
    }

    /// Percent of the classification's total.
    pub fn weight(&self) -> Decimal {
        if self.classification_total.is_zero() {
            Decimal::ZERO
        } else {
            self.total() / self.classification_total * Decimal::ONE_HUNDRED
        }
    }

    pub fn syncing(&self) -> bool {
        self.accounts.iter().any(|a| a.syncing)
    }
}

#[derive(Debug, Clone)]
pub struct ClassificationGroup {
    pub classification: String,
    pub currency: String,
    pub accounts: Vec<AccountRow>,
}

/// `ClassificationGroup.counted_accounts`: in the viewer's finances and not excluded from reports.
fn counted_total(accounts: &[AccountRow]) -> Decimal {
    accounts
        .iter()
        .filter(|a| a.included_in_finances && !a.exclude_from_reports)
        .map(|a| a.converted_balance)
        .sum()
}

impl ClassificationGroup {
    pub fn total(&self) -> Decimal {
        counted_total(&self.accounts)
    }

    pub fn money_total(&self) -> Money {
        Money::new(self.total(), &self.currency)
    }

    pub fn icon(&self) -> &'static str {
        if self.classification == "asset" {
            "plus"
        } else {
            "minus"
        }
    }

    pub fn syncing(&self) -> bool {
        self.accounts.iter().any(|a| a.syncing)
    }

    /// Accounts grouped by accountable type, in the order of [`ACCOUNTABLE_TYPES`].
    pub fn account_groups(&self) -> Vec<AccountGroup> {
        let total = self.total();
        let mut groups: Vec<AccountGroup> = Vec::new();
        for account in &self.accounts {
            match groups
                .iter_mut()
                .find(|g| g.accountable_type == account.accountable_type)
            {
                Some(group) => group.accounts.push(account.clone()),
                None => groups.push(AccountGroup {
                    accountable_type: account.accountable_type.clone(),
                    color: accountable_color(&account.accountable_type),
                    accounts: vec![account.clone()],
                    classification: self.classification.clone(),
                    currency: self.currency.clone(),
                    classification_total: total,
                }),
            }
        }
        groups.sort_by_key(|g| {
            ACCOUNTABLE_TYPES
                .iter()
                .position(|t| *t == g.accountable_type)
                .unwrap_or(usize::MAX)
        });
        groups
    }
}

/// What the net cash line counts when the user has not picked accounts.
const NET_CASH_DEFAULT_DEPOSITORY_SUBTYPES: [&str; 2] = ["checking", "cash"];

/// The account types the net cash line can count.
const NET_CASH_ACCOUNTABLE_TYPES: [&str; 2] = ["Depository", "CreditCard"];

#[derive(Debug, Clone)]
pub struct BalanceSheet {
    pub currency: String,
    pub assets: ClassificationGroup,
    pub liabilities: ClassificationGroup,
}

impl BalanceSheet {
    pub fn net_worth(&self) -> Decimal {
        self.assets.total() - self.liabilities.total()
    }

    pub fn net_worth_money(&self) -> Money {
        Money::new(self.net_worth(), &self.currency)
    }

    /// The accounts the net cash line can count: cash-like assets and credit cards that count
    /// towards the totals, assets first.
    pub fn net_cash_account_choices(&self) -> Vec<&AccountRow> {
        self.assets
            .accounts
            .iter()
            .chain(&self.liabilities.accounts)
            .filter(|row| row.included_in_finances && !row.exclude_from_reports)
            .filter(|row| NET_CASH_ACCOUNTABLE_TYPES.contains(&row.accountable_type.as_str()))
            .collect()
    }

    /// The accounts of the net cash line: the ones the user picked, or by default every credit
    /// card and the checking and cash accounts.
    pub fn net_cash_accounts(&self, account_ids: Option<&[Uuid]>) -> Vec<&AccountRow> {
        let choices = self.net_cash_account_choices();
        match account_ids {
            Some(ids) => choices
                .into_iter()
                .filter(|row| ids.contains(&row.id))
                .collect(),
            None => choices
                .into_iter()
                .filter(|row| {
                    row.accountable_type == "CreditCard"
                        || NET_CASH_DEFAULT_DEPOSITORY_SUBTYPES
                            .contains(&row.subtype.as_deref().unwrap_or("checking"))
                })
                .collect(),
        }
    }

    /// Cash minus debts across `accounts`, in the family's currency.
    pub fn net_cash(&self, accounts: &[&AccountRow]) -> Money {
        let total: Decimal = accounts
            .iter()
            .map(|row| {
                if row.classification == "asset" {
                    row.converted_balance
                } else {
                    -row.converted_balance
                }
            })
            .sum();
        Money::new(total, &self.currency)
    }

    pub fn classification_groups(&self) -> [&ClassificationGroup; 2] {
        [&self.assets, &self.liabilities]
    }

    pub fn account_groups(&self) -> Vec<AccountGroup> {
        let mut groups = self.assets.account_groups();
        groups.extend(self.liabilities.account_groups());
        groups
    }

    /// Whether any of the family's visible accounts is syncing.
    pub fn syncing(&self) -> bool {
        self.assets.syncing() || self.liabilities.syncing()
    }
}

#[derive(Debug, FromRow)]
struct Row {
    id: Uuid,
    name: Option<String>,
    accountable_type: Option<String>,
    subtype: Option<String>,
    classification: Option<String>,
    currency: Option<String>,
    balance: Option<Decimal>,
    exclude_from_reports: bool,
    included_in_finances: bool,
}

/// `Account.visible.accessible_by(user)` with each row's `included_in_finances_for(user)`.
async fn visible_rows(db: &Db, family_id: Uuid, viewer: Option<&Viewer>) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT a.id, a.name, a.accountable_type, d.subtype, a.classification::text AS classification, \
           a.currency, a.balance, a.exclude_from_reports, \
           CASE WHEN $2::uuid IS NULL THEN true ELSE \
             (a.owner_id = $2 OR EXISTS (SELECT 1 FROM account_shares s \
                WHERE s.account_id = a.id AND s.user_id = $2 AND s.include_in_finances)) END \
             AS included_in_finances \
         FROM accounts a \
         LEFT JOIN depositories d ON a.accountable_type = 'Depository' AND d.id = a.accountable_id \
         WHERE a.family_id = $1 AND a.status IN ('draft', 'active') \
           AND ($2::uuid IS NULL OR a.owner_id = $2 \
                OR EXISTS (SELECT 1 FROM account_shares s WHERE s.account_id = a.id AND s.user_id = $2)) \
         ORDER BY a.created_at, a.id",
    )
    .bind(family_id)
    .bind(viewer.map(|v| v.user_id))
    .fetch_all(db)
    .await
}

/// `BalanceSheet::SyncStatusMonitor`: the visible (running, recent, not cancelled) account syncs.
pub async fn syncing_account_ids(
    db: &Db,
    family_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<HashSet<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.syncable_id FROM syncs s \
         WHERE s.syncable_type = 'Account' \
           AND s.syncable_id IN (SELECT id FROM accounts WHERE family_id = $1 \
                                 AND status IN ('draft', 'active')) \
           AND s.status IN ('pending', 'syncing') AND s.created_at > $2 \
           AND s.cancel_requested_at IS NULL",
    )
    .bind(family_id)
    .bind(now - kernel::models::VISIBLE_FOR)
    .fetch_all(db)
    .await?;
    Ok(ids.into_iter().collect())
}

/// Builds the balance sheet as of `now`, from the viewer's side (`None`: the whole family).
pub async fn balance_sheet(
    db: &Db,
    family_id: Uuid,
    viewer: Option<&Viewer>,
    now: NaiveDateTime,
) -> sqlx::Result<BalanceSheet> {
    let family_currency: String = sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await?;
    let rows = visible_rows(db, family_id, viewer).await?;
    let syncing = syncing_account_ids(db, family_id, now).await?;

    let foreign: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.currency.as_deref())
        .filter(|c| *c != family_currency)
        .collect();
    let rates: HashMap<String, Decimal> =
        kernel::fx::rates_for(db, &foreign, &family_currency, now.date()).await?;

    let mut assets = Vec::new();
    let mut liabilities = Vec::new();
    for row in rows {
        let currency = row.currency.clone().unwrap_or_default();
        let balance = row.balance.unwrap_or_default();
        // A currency with no rate at all converts to 0: the account is left out of every total.
        let converted_balance = if currency == family_currency {
            balance
        } else {
            rates
                .get(&currency)
                .map_or(Decimal::ZERO, |rate| balance * rate)
        };
        let account = AccountRow {
            id: row.id,
            name: row.name.unwrap_or_default(),
            accountable_type: row.accountable_type.unwrap_or_default(),
            subtype: row.subtype,
            classification: row.classification.clone().unwrap_or_default(),
            currency,
            balance,
            converted_balance,
            syncing: syncing.contains(&row.id),
            included_in_finances: row.included_in_finances,
            exclude_from_reports: row.exclude_from_reports,
        };
        match row.classification.as_deref() {
            Some("asset") => assets.push(account),
            Some("liability") => liabilities.push(account),
            _ => {}
        }
    }

    Ok(BalanceSheet {
        assets: ClassificationGroup {
            classification: "asset".into(),
            currency: family_currency.clone(),
            accounts: sorted(assets, viewer),
        },
        liabilities: ClassificationGroup {
            classification: "liability".into(),
            currency: family_currency.clone(),
            accounts: sorted(liabilities, viewer),
        },
        currency: family_currency,
    })
}

fn sorted(mut accounts: Vec<AccountRow>, viewer: Option<&Viewer>) -> Vec<AccountRow> {
    let order = viewer.map_or("name_asc", |v| v.account_order.as_str());
    // The id breaks ties, so equal sort values keep their place between renders.
    let by_name = |accounts: &mut Vec<AccountRow>| {
        accounts.sort_by_key(|a| (name_sort_key(Some(&a.name)), a.id));
    };
    match order {
        "name_asc" => by_name(&mut accounts),
        "name_desc" => {
            by_name(&mut accounts);
            accounts.reverse();
        }
        "balance_asc" => accounts.sort_by_key(|a| (a.converted_balance, a.id)),
        "balance_desc" => {
            accounts.sort_by_key(|a| (a.converted_balance, a.id));
            accounts.reverse();
        }
        "manual" => {
            // Within each group, accounts dragged into place come first, in their saved position;
            // accounts added since follow alphabetically.
            let positions: HashMap<String, usize> = viewer
                .map(|v| {
                    v.manual_account_order
                        .values()
                        .filter_map(Value::as_array)
                        .flat_map(|ids| {
                            ids.iter()
                                .enumerate()
                                .filter_map(|(i, id)| id.as_str().map(|id| (id.to_string(), i)))
                        })
                        .collect()
                })
                .unwrap_or_default();
            accounts.sort_by_key(|a| {
                let position = positions.get(&a.id.to_string()).copied();
                // Saved positions count within a group, and the groups run in the sidebar's order.
                (
                    accountable_group(&a.accountable_type),
                    position.is_none(),
                    position.unwrap_or(0),
                    name_sort_key(Some(&a.name)),
                    a.id.to_string(),
                )
            });
        }
        _ => {}
    }
    accounts
}

/// `BalanceSheet::HistoricalAccountScope`: the accounts whose past counts, active or disabled,
/// not excluded from reports, and in the viewer's finances.
pub async fn historical_account_ids(
    db: &Db,
    family_id: Uuid,
    user_id: Option<Uuid>,
) -> sqlx::Result<Vec<Uuid>> {
    Ok(historical_accounts(db, family_id, user_id)
        .await?
        .into_iter()
        .map(|a| a.id)
        .collect())
}

#[derive(Debug, FromRow)]
pub struct Historical {
    pub id: Uuid,
    pub accountable_type: String,
    pub classification: String,
    status: String,
    disabled_at: Option<NaiveDateTime>,
    updated_at: NaiveDateTime,
}

impl Historical {
    /// A disabled account counts up to the day before it was disabled.
    fn active_until(&self) -> Option<NaiveDate> {
        (self.status == "disabled")
            .then(|| self.disabled_at.unwrap_or(self.updated_at).date() - Duration::days(1))
    }
}

/// The disabled accounts' last counting dates, as the chart builder takes them.
pub fn active_until_dates(accounts: &[&Historical]) -> BTreeMap<Uuid, NaiveDate> {
    accounts
        .iter()
        .filter_map(|a| a.active_until().map(|date| (a.id, date)))
        .collect()
}

pub async fn historical_accounts(
    db: &Db,
    family_id: Uuid,
    user_id: Option<Uuid>,
) -> sqlx::Result<Vec<Historical>> {
    sqlx::query_as(
        "SELECT a.id, a.accountable_type, a.classification::text AS classification, \
           a.status::text AS status, a.disabled_at, a.updated_at FROM accounts a \
         WHERE a.family_id = $1 AND a.status IN ('draft', 'active', 'disabled') \
           AND NOT a.exclude_from_reports \
           AND ($2::uuid IS NULL OR a.owner_id = $2 OR EXISTS (SELECT 1 FROM account_shares s \
                WHERE s.account_id = a.id AND s.user_id = $2 AND s.include_in_finances)) \
         ORDER BY a.created_at, a.id",
    )
    .bind(family_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// `BalanceSheet::NetWorthSeriesBuilder#net_worth_series`. `only` narrows the series to a subset
/// of the accounts the viewer would otherwise get.
pub async fn net_worth_series(
    db: &Db,
    family_id: Uuid,
    user_id: Option<Uuid>,
    period: &Period,
    only: Option<&[Uuid]>,
) -> Result<Series<Money>, ChartError> {
    let currency: String = sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_one(db)
        .await?;
    let date_format: Option<String> =
        sqlx::query_scalar("SELECT date_format FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await?;
    let accounts: Vec<Historical> = historical_accounts(db, family_id, user_id)
        .await?
        .into_iter()
        .filter(|a| only.is_none_or(|only| only.contains(&a.id)))
        .collect();

    let active_until = active_until_dates(&accounts.iter().collect::<Vec<_>>());
    ChartSeriesBuilder::new(accounts.iter().map(|a| a.id).collect(), &currency, period)
        .favorable_direction("up")
        .account_active_until_dates(active_until)
        .date_format(date_format)
        .balance_series(db)
        .await
}
