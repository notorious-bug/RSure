//! Sure's `IbkrAccount` (`app/models/ibkr_account.rb`) and `Account.create_from_ibkr_account`
//! (`app/models/account.rb`): one row per IBKR account a statement names, its stored statement
//! sections, and the RSure investment account it feeds.

use chrono::{NaiveDate, NaiveDateTime};
use feat_accounts::service;
use kernel::models::{Account, AccountableType, Family};
use provider_core::account_provider::{self, AccountProvider, LinkError};
use provider_core::encrypted::EncryptedJson;
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use std::str::FromStr;
use uuid::Uuid;

use super::{IbkrAccount, IbkrItem, PROVIDER_TYPE};

/// Why an IBKR account could not be written or turned into an account.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("Name can't be blank")]
    NameBlank,
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// The IBKR account of `item_id` with this statement account id, if it exists.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn find_by_statement_account(
    conn: &mut PgConnection,
    item_id: Uuid,
    ibkr_account_id: &str,
) -> sqlx::Result<Option<IbkrAccount>> {
    sqlx::query_as("SELECT * FROM ibkr_accounts WHERE ibkr_item_id = $1 AND ibkr_account_id = $2")
        .bind(item_id)
        .bind(ibkr_account_id)
        .fetch_optional(&mut *conn)
        .await
}

/// The IBKR account with this id, when its item belongs to `family_id`.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn find(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<IbkrAccount>> {
    sqlx::query_as(
        "SELECT ia.* FROM ibkr_accounts ia \
         JOIN ibkr_items ii ON ii.id = ia.ibkr_item_id \
         WHERE ii.family_id = $1 AND ia.id = $2",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Writes one statement account onto its IBKR account, creating the row when the item has none for
/// this statement account id (`IbkrAccount#upsert_from_ibkr_statement!`).
///
/// `account_data` is the parsed statement section with the keys of Sure's `ReportParser`:
/// `ibkr_account_id`, `name`, `currency`, `current_balance`, `cash_balance`, `report_date`,
/// `statement` (`from_date`, `to_date`), `open_positions`, `trades`, `cash_transactions`,
/// `cash_report` and `equity_summary_in_base`. The statement sections are encrypted as Sure's
/// `encrypts` declarations do. The `history` key of the stored `institution_metadata` survives the
/// write; the Importer's history walk keeps it there.
///
/// # Errors
///
/// Returns [`AccountError::NameBlank`] when the statement has no name, and
/// [`AccountError::Database`] when the write fails, including a second row for the same statement
/// account id.
pub async fn upsert_from_ibkr_statement(
    conn: &mut PgConnection,
    item_id: Uuid,
    account_data: &Value,
    now: NaiveDateTime,
) -> Result<IbkrAccount, AccountError> {
    let ibkr_account_id = text(account_data, "ibkr_account_id").map(str::to_string);
    let name = text(account_data, "name")
        .filter(|name| !name.trim().is_empty())
        .ok_or(AccountError::NameBlank)?
        .to_string();
    let currency = kernel::money::parse_currency(text(account_data, "currency"))
        .unwrap_or_else(|| "USD".to_string());

    let history = match &ibkr_account_id {
        Some(id) => find_by_statement_account(&mut *conn, item_id, id)
            .await?
            .and_then(|existing| existing.institution_metadata)
            .and_then(|metadata| metadata.as_object().and_then(|o| o.get("history").cloned())),
        None => None,
    };
    let metadata = institution_metadata(account_data, history);

    let activities = json!({
        "trades": or_empty_array(account_data, "trades"),
        "cash_transactions": or_empty_array(account_data, "cash_transactions"),
    });

    // The conflict target is the partial unique index on (ibkr_item_id, ibkr_account_id). A NULL
    // statement account id never conflicts, so such a row is always inserted, as Sure allows.
    let row = sqlx::query_as(
        "INSERT INTO ibkr_accounts \
           (ibkr_item_id, ibkr_account_id, name, currency, current_balance, cash_balance, \
            institution_metadata, report_date, raw_holdings_payload, raw_activities_payload, \
            raw_cash_report_payload, raw_equity_summary_payload, \
            last_holdings_sync, last_activities_sync, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13, $13, $13) \
         ON CONFLICT (ibkr_item_id, ibkr_account_id) WHERE ibkr_account_id IS NOT NULL \
         DO UPDATE SET \
           name = EXCLUDED.name, currency = EXCLUDED.currency, \
           current_balance = EXCLUDED.current_balance, cash_balance = EXCLUDED.cash_balance, \
           institution_metadata = EXCLUDED.institution_metadata, \
           report_date = EXCLUDED.report_date, \
           raw_holdings_payload = EXCLUDED.raw_holdings_payload, \
           raw_activities_payload = EXCLUDED.raw_activities_payload, \
           raw_cash_report_payload = EXCLUDED.raw_cash_report_payload, \
           raw_equity_summary_payload = EXCLUDED.raw_equity_summary_payload, \
           last_holdings_sync = EXCLUDED.last_holdings_sync, \
           last_activities_sync = EXCLUDED.last_activities_sync, \
           updated_at = EXCLUDED.updated_at \
         RETURNING *",
    )
    .bind(item_id)
    .bind(ibkr_account_id)
    .bind(&name)
    .bind(&currency)
    .bind(decimal(account_data, "current_balance"))
    .bind(decimal(account_data, "cash_balance"))
    .bind(metadata)
    .bind(date(account_data, "report_date"))
    .bind(EncryptedJson::to_column(&or_empty_array(
        account_data,
        "open_positions",
    )))
    .bind(EncryptedJson::to_column(&activities))
    .bind(EncryptedJson::to_column(&or_empty_array(
        account_data,
        "cash_report",
    )))
    .bind(EncryptedJson::to_column(&or_empty_array(
        account_data,
        "equity_summary_in_base",
    )))
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    Ok(row)
}

/// The RSure account linked to this IBKR account, if there is one (`IbkrAccount#current_account`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn current_account(
    conn: &mut PgConnection,
    ibkr_account_id: Uuid,
) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(
        "SELECT a.* FROM account_providers ap \
         JOIN accounts a ON a.id = ap.account_id \
         WHERE ap.provider_type = $1 AND ap.provider_id = $2",
    )
    .bind(PROVIDER_TYPE)
    .bind(ibkr_account_id)
    .fetch_optional(&mut *conn)
    .await
}

/// Links an IBKR account to an RSure account (`IbkrAccount#ensure_account_provider!`).
///
/// An existing link is returned, moved to `account_id` when one is given and it differs. With no
/// link and no `account_id` there is nothing to link to, and the result is `None`.
///
/// Sure rescues and logs a failure here. This returns it: the link is part of the caller's
/// transaction, and a failed statement would leave that transaction unusable anyway.
///
/// # Errors
///
/// Returns the [`LinkError`] of the link write, including an account that already has an IBKR link.
pub async fn ensure_account_provider(
    conn: &mut PgConnection,
    ibkr_account_id: Uuid,
    account_id: Option<Uuid>,
    now: NaiveDateTime,
) -> Result<Option<AccountProvider>, LinkError> {
    let existing =
        account_provider::find_for_provider(conn, PROVIDER_TYPE, ibkr_account_id).await?;
    let target = match (&existing, account_id) {
        (Some(link), None) => link.account_id,
        (_, Some(account_id)) => account_id,
        (None, None) => return Ok(None),
    };
    if existing
        .as_ref()
        .is_some_and(|link| link.account_id == target)
    {
        return Ok(existing);
    }
    account_provider::ensure_link(conn, PROVIDER_TYPE, ibkr_account_id, target, now)
        .await
        .map(Some)
}

/// Creates an investment account for an IBKR account and links it (`Account.create_from_ibkr_account`).
///
/// The account is named `Interactive Brokers (<account id>)`, or `Interactive Brokers` without an id,
/// and takes the statement's currency, or the family's. It has a brokerage subtype, a zero balance and
/// an opening anchor of zero on the default opening date. No sync is requested: Sure creates it with
/// `skip_initial_sync`, and the item's own sync fills it.
///
/// # Errors
///
/// Returns [`AccountError::Database`] for a failed insert and [`AccountError::Link`] when the link
/// cannot be written.
pub async fn create_from_ibkr_account(
    conn: &mut PgConnection,
    item: &IbkrItem,
    ibkr_account: &IbkrAccount,
    now: NaiveDateTime,
) -> Result<Uuid, AccountError> {
    let family: Family = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(item.family_id)
        .fetch_one(&mut *conn)
        .await?;

    let name = match ibkr_account
        .ibkr_account_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
    {
        Some(id) => format!("Interactive Brokers ({id})"),
        None => "Interactive Brokers".to_string(),
    };
    let currency = ibkr_account
        .currency
        .as_deref()
        .filter(|currency| !currency.trim().is_empty())
        .or(family.currency.as_deref())
        .unwrap_or("USD")
        .to_string();

    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (subtype, created_at, updated_at) VALUES ('brokerage', $1, $1) \
         RETURNING id",
    )
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;

    let account_id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts \
           (family_id, accountable_id, accountable_type, name, currency, balance, cash_balance, \
            status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, 'active', $6, $6) RETURNING id",
    )
    .bind(family.id)
    .bind(accountable_id)
    .bind(AccountableType::Investment.as_str())
    .bind(&name)
    .bind(&currency)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;

    // Sure's opening balance manager: a zero anchor on the default date, which is two years back
    // because a new account has no entries yet. The anchor rows are written as
    // `feat_accounts::service` writes them; that writer is private and needs an `AppState`.
    let today = family.local_date(now.and_utc());
    let anchor_date = service::default_opening_date(today);
    let valuation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('opening_anchor', $1, $1) \
         RETURNING id",
    )
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, \
           entryable_id, created_at, updated_at) \
         VALUES ($1, 0, $2, $3, $4, 'Valuation', $5, $6, $6)",
    )
    .bind(account_id)
    .bind(&currency)
    .bind(anchor_date)
    .bind(service::opening_anchor_name(AccountableType::Investment))
    .bind(valuation_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    ensure_account_provider(conn, ibkr_account.id, Some(account_id), now).await?;
    Ok(account_id)
}

/// The text of a string field, if the statement has one.
fn text<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

/// A field as written, or an empty array for an absent or null one (Ruby's `x || []`).
fn or_empty_array(data: &Value, key: &str) -> Value {
    match data.get(key) {
        Some(value) if !value.is_null() => value.clone(),
        _ => json!([]),
    }
}

/// A money amount, read as `BigDecimal` reads a JSON number or numeric string. `None` when absent or
/// not a number.
fn decimal(data: &Value, key: &str) -> Option<Decimal> {
    match data.get(key)? {
        Value::Number(number) => Decimal::from_str(&number.to_string())
            .or_else(|_| Decimal::from_scientific(&number.to_string()))
            .ok(),
        Value::String(text) => Decimal::from_str(text.trim()).ok(),
        _ => None,
    }
}

/// A `YYYY-MM-DD` date, as the statement carries report dates.
fn date(data: &Value, key: &str) -> Option<NaiveDate> {
    text(data, key).and_then(|text| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
}

/// `institution_metadata` as Sure writes it: the provider name and statement dates that are present,
/// plus the `history` key the stored value already had.
fn institution_metadata(data: &Value, history: Option<Value>) -> Value {
    let mut metadata = Map::new();
    metadata.insert("provider_name".into(), json!("Interactive Brokers"));
    let statement = data.get("statement");
    for (key, field) in [
        ("statement_from_date", "from_date"),
        ("statement_to_date", "to_date"),
    ] {
        if let Some(value) = statement
            .and_then(|statement| statement.get(field))
            .filter(|value| !value.is_null())
        {
            metadata.insert(key.into(), value.clone());
        }
    }
    if let Some(history) = history {
        metadata.insert("history".into(), history);
    }
    Value::Object(metadata)
}
