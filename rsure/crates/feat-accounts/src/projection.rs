//! Sure's `Account#scheduled_entries_total_money` and `Account#projected_balance_money`: the
//! transactions and interest or dividend trades dated after today, in the account's currency,
//! signed as they move the balance. The chart tooltip and the projection read this one function.

use chrono::NaiveDate;
use engine_balances::sql::{excluding_pending, excluding_split_parents};
use kernel::db::Db;
use kernel::fx;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

/// Accounts whose balance is not a cash balance take no scheduled flows (Sure's
/// `scheduled_entry_flows`; a loan is the one non-cash type that keeps them).
const NON_CASH_TYPES: [&str; 4] = ["Property", "Vehicle", "OtherAsset", "OtherLiability"];

/// `scheduled_entries_total_money(through_date:)`: the scheduled flows of account `account_id`
/// dated on or before `through_date` when given, in the account's currency. Entries no exchange
/// rate converts are left out rather than counted at their raw amount.
pub async fn scheduled_entries_total(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
    through_date: Option<NaiveDate>,
) -> sqlx::Result<Decimal> {
    let account: Option<(String, String, String)> = sqlx::query_as(
        "SELECT COALESCE(currency, ''), COALESCE(accountable_type, ''), \
                COALESCE(classification, 'asset') FROM accounts WHERE id = $1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    let Some((currency, accountable_type, classification)) = account else {
        return Ok(Decimal::ZERO);
    };
    if NON_CASH_TYPES.contains(&accountable_type.as_str()) {
        return Ok(Decimal::ZERO);
    }

    // Buy and sell trades (a non-zero quantity) move value between cash and holdings, so they
    // are left out; interest and dividend trades carry no quantity and count.
    let rows: Vec<(Decimal, String, NaiveDate, Option<Value>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT entries.amount, entries.currency, entries.date, \
                COALESCE(tr.extra, tx.extra) -> 'exchange_rate' AS custom_rate \
           FROM entries \
           LEFT JOIN transactions tx ON entries.entryable_type = 'Transaction' AND tx.id = entries.entryable_id \
           LEFT JOIN trades tr ON entries.entryable_type = 'Trade' AND tr.id = entries.entryable_id \
          WHERE entries.account_id = $1 \
            AND (entries.entryable_type = 'Transaction' OR (entries.entryable_type = 'Trade' AND tr.qty = 0)) \
            AND entries.date > $2 AND ($3::date IS NULL OR entries.date <= $3) \
            AND {} AND {} \
          ORDER BY entries.date, entries.created_at, entries.id",
        excluding_pending("entries"),
        excluding_split_parents("entries"),
    )))
    .bind(account_id)
    .bind(today)
    .bind(through_date)
    .fetch_all(db)
    .await?;

    let mut total = Decimal::ZERO;
    for (amount, entry_currency, date, custom) in rows {
        let converted = if entry_currency == currency {
            amount
        } else {
            let rate = match custom_rate(custom.as_ref()) {
                Some(custom) => Some(custom),
                None => fx::rate(db, &entry_currency, &currency, date).await?,
            };
            match rate {
                Some(rate) => amount * rate,
                None => continue,
            }
        };
        total += if classification == "asset" {
            -converted
        } else {
            converted
        };
    }
    Ok(total)
}

/// `Account#projected_balance_money`: the cached balance plus the scheduled flows.
pub async fn projected_balance(
    db: &Db,
    account_id: Uuid,
    today: NaiveDate,
) -> sqlx::Result<Decimal> {
    let balance: Option<Decimal> =
        sqlx::query_scalar("SELECT COALESCE(balance, 0) FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(db)
            .await?;
    Ok(balance.unwrap_or_default() + scheduled_entries_total(db, account_id, today, None).await?)
}

/// `custom_rate.present?` then `to_d`: `None` when absent, zero for a value that is not a number.
fn custom_rate(value: Option<&Value>) -> Option<Decimal> {
    match value? {
        Value::Null | Value::Bool(false) => None,
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) => Some(parse_decimal(text.trim())),
        Value::Number(number) => Some(parse_decimal(&number.to_string())),
        _ => Some(Decimal::ZERO),
    }
}

fn parse_decimal(text: &str) -> Decimal {
    text.parse::<Decimal>()
        .or_else(|_| Decimal::from_scientific(text))
        .unwrap_or_default()
}
