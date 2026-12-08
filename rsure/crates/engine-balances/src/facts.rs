//! What the calculators need to know about an account: its type, anchors and entry date bounds.
//! Loaded in a constant number of queries, whatever the account's history.

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::sql;

/// Sure's `Account#balance_type`: which components of the balance the account tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalanceType {
    /// Depository and credit card: liquid money only.
    Cash,
    /// Property, vehicle, loan and other assets or liabilities: illiquid only.
    NonCash,
    /// Investment and crypto: brokerage cash plus holdings.
    Investment,
}

impl BalanceType {
    pub fn for_accountable(accountable_type: &str) -> Option<Self> {
        match accountable_type {
            "Depository" | "CreditCard" => Some(Self::Cash),
            "Property" | "Vehicle" | "OtherAsset" | "Loan" | "OtherLiability" => {
                Some(Self::NonCash)
            }
            "Investment" | "Crypto" => Some(Self::Investment),
            _ => None,
        }
    }
}

/// A valuation entry used as an anchor: its date and balance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub date: NaiveDate,
    pub amount: Decimal,
}

#[derive(Debug, thiserror::Error)]
pub enum FactsError {
    #[error("account {0} not found")]
    NotFound(Uuid),
    #[error("Unknown account type: {0}")]
    UnknownAccountType(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Everything about one account that the balance calculation reads outside the entries by date.
#[derive(Debug, Clone)]
pub struct AccountFacts {
    pub id: Uuid,
    pub family_id: Uuid,
    pub currency: String,
    pub family_currency: String,
    pub accountable_type: String,
    pub balance_type: BalanceType,
    /// `classification == "asset"`; liabilities have a flows factor of -1.
    pub asset: bool,
    /// Has a provider behind it: its balances are calculated backwards from the provider's figure.
    pub linked: bool,
    /// The cached `accounts.balance`, which stands in for a missing current anchor.
    pub cached_balance: Decimal,
    pub opening_anchor: Option<Anchor>,
    pub current_anchor: Option<Anchor>,
    /// Sure's `Account#opening_anchor_date`, with its fallbacks when there is no anchor.
    pub opening_anchor_date: NaiveDate,
    /// `entries.excluding_pending.minimum(:date)`
    pub oldest_settled_entry_date: Option<NaiveDate>,
    /// `entries.excluding_pending.where(date: ..today).maximum(:date)`
    pub newest_settled_entry_date: Option<NaiveDate>,
}

impl AccountFacts {
    pub fn flows_factor(&self) -> i32 {
        if self.asset { 1 } else { -1 }
    }

    pub fn has_opening_anchor(&self) -> bool {
        self.opening_anchor.is_some()
    }

    pub fn opening_anchor_balance(&self) -> Decimal {
        self.opening_anchor.map_or(Decimal::ZERO, |a| a.amount)
    }

    pub fn current_anchor_balance(&self) -> Decimal {
        self.current_anchor
            .map_or(self.cached_balance, |a| a.amount)
    }

    pub fn current_anchor_date(&self, today: NaiveDate) -> NaiveDate {
        self.current_anchor.map_or(today, |a| a.date)
    }

    pub fn is_loan(&self) -> bool {
        self.accountable_type == "Loan"
    }

    /// The earliest date balances are materialized for: the earliest of the opening anchor, the
    /// oldest settled entry and today. An entry can be backfilled before the anchor, and today
    /// caps an anchor that a scheduled entry pushed into the future.
    pub fn calculation_start_date(&self, today: NaiveDate) -> NaiveDate {
        [
            Some(self.opening_anchor_date),
            self.oldest_settled_entry_date,
            Some(today),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(today)
    }

    pub async fn load(db: &Db, account_id: Uuid, today: NaiveDate) -> Result<Self, FactsError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: Uuid,
            family_id: Uuid,
            currency: Option<String>,
            family_currency: Option<String>,
            accountable_type: Option<String>,
            classification: Option<String>,
            balance: Option<Decimal>,
            linked: bool,
        }
        let row: Row = sqlx::query_as(
            "SELECT a.id, a.family_id, a.currency, f.currency AS family_currency, a.accountable_type, \
                    a.classification, a.balance, \
                    (EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
                      OR EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
                      OR EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id)) AS linked \
             FROM accounts a JOIN families f ON f.id = a.family_id WHERE a.id = $1",
        )
        .bind(account_id)
        .fetch_optional(db)
        .await?
        .ok_or(FactsError::NotFound(account_id))?;

        let accountable_type = row.accountable_type.unwrap_or_default();
        let balance_type = BalanceType::for_accountable(&accountable_type)
            .ok_or_else(|| FactsError::UnknownAccountType(accountable_type.clone()))?;

        let opening_anchor: Option<Anchor> =
            anchor(db, account_id, "opening_anchor", false).await?;
        let current_anchor: Option<Anchor> = anchor(db, account_id, "current_anchor", true).await?;

        let (oldest_valuation, oldest_other): (Option<NaiveDate>, Option<NaiveDate>) =
            sqlx::query_as(
                "SELECT min(date) FILTER (WHERE entryable_type = 'Valuation'), \
                        min(date) FILTER (WHERE entryable_type <> 'Valuation' OR entryable_type IS NULL) \
                 FROM entries WHERE account_id = $1",
            )
            .bind(account_id)
            .fetch_one(db)
            .await?;
        let opening_anchor_date = match opening_anchor {
            Some(anchor) => anchor.date,
            None => [
                oldest_valuation,
                oldest_other.map(|d| d - chrono::Duration::days(1)),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(today),
        };

        let (oldest_settled, newest_settled): (Option<NaiveDate>, Option<NaiveDate>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT min(date), max(date) FILTER (WHERE date <= $2) FROM entries \
                 WHERE account_id = $1 AND {}",
                sql::excluding_pending("entries")
            )))
            .bind(account_id)
            .bind(today)
            .fetch_one(db)
            .await?;

        Ok(Self {
            id: row.id,
            family_id: row.family_id,
            currency: row.currency.unwrap_or_else(|| "USD".to_string()),
            family_currency: row.family_currency.unwrap_or_else(|| "USD".to_string()),
            accountable_type,
            balance_type,
            asset: row.classification.as_deref() == Some("asset"),
            linked: row.linked,
            cached_balance: row.balance.unwrap_or_default(),
            opening_anchor,
            current_anchor,
            opening_anchor_date,
            oldest_settled_entry_date: oldest_settled,
            newest_settled_entry_date: newest_settled,
        })
    }
}

/// The anchor valuation of a kind. Current anchors pick the latest by date, creation and id.
async fn anchor(
    db: &Db,
    account_id: Uuid,
    kind: &str,
    latest: bool,
) -> sqlx::Result<Option<Anchor>> {
    let order = if latest {
        "e.date DESC, e.created_at DESC, e.id DESC"
    } else {
        "e.date, e.id"
    };
    let row: Option<(NaiveDate, Decimal)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT e.date, e.amount FROM entries e JOIN valuations v \
           ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
         WHERE e.account_id = $1 AND v.kind = $2 ORDER BY {order} LIMIT 1"
    )))
    .bind(account_id)
    .bind(kind)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(date, amount)| Anchor { date, amount }))
}
