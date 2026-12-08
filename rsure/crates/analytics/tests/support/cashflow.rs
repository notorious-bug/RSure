//! Helpers for the cash-flow ports (Sankey, account Sankey, cash flow, spending comparison): the
//! statement and period builders, the transfers and valuations of Sure's `EntriesTestHelper`, the
//! settings the Sure tests change with `update!`, and checks over the JSON the graphs serialize to.
#![allow(dead_code)]

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::{Months, NaiveDate};
use kernel::period::Period;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use crate::support::{World, txn};

pub fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

pub fn period(start: NaiveDate, end: NaiveDate) -> Period {
    Period::custom(start, end).expect("ordered range")
}

/// `Period.custom(start_date: month, end_date: month.end_of_month)`.
pub fn month_period(month: NaiveDate) -> Period {
    let next = month
        .checked_add_months(Months::new(1))
        .expect("month in range");
    period(month, next.pred_opt().expect("day before the next month"))
}

/// An `IncomeStatement` for the family as of `today`, without an account override.
pub async fn make_statement(w: &World, today: NaiveDate) -> IncomeStatement {
    let db = (*w.db).clone();
    let scope = FamilyScope::load(&db, w.family_id, today)
        .await
        .expect("family scope");
    IncomeStatement::new(db, scope, None)
}

/// The JSON of a decimal string field, as the tests compare it with Sure's strings.
pub fn dec_of(value: &Value) -> Decimal {
    value
        .as_str()
        .expect("a decimal string")
        .parse()
        .expect("a decimal")
}

pub fn node<'a>(json: &'a Value, id: &str) -> Option<&'a Value> {
    json["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == id)
}

pub fn node_index(json: &Value, id: &str) -> Option<usize> {
    json["nodes"]
        .as_array()?
        .iter()
        .position(|node| node["id"] == id)
}

/// `assert_link`: a link from one node id to another, with its value string.
pub fn assert_link(json: &Value, source: &str, target: &str, value: &str) {
    let (Some(source_index), Some(target_index)) =
        (node_index(json, source), node_index(json, target))
    else {
        panic!("expected nodes {source} and {target}");
    };
    let link = json["links"]
        .as_array()
        .expect("links")
        .iter()
        .find(|link| {
            link["source"].as_u64() == Some(source_index as u64)
                && link["target"].as_u64() == Some(target_index as u64)
        })
        .unwrap_or_else(|| panic!("expected a link {source} -> {target}"));
    assert_eq!(link["value"], value, "value of {source} -> {target}");
}

/// The sum of the link values into (`incoming`) or out of a node index.
pub fn link_sum(json: &Value, index: usize, incoming: bool) -> Decimal {
    json["links"]
        .as_array()
        .expect("links")
        .iter()
        .filter(|link| {
            link[if incoming { "target" } else { "source" }].as_u64() == Some(index as u64)
        })
        .map(|link| dec_of(&link["value"]))
        .sum()
}

/// `family.update!(currency:)`.
pub async fn set_family_currency(w: &World, currency: &str) {
    sqlx::query("UPDATE families SET currency = $2 WHERE id = $1")
        .bind(w.family_id)
        .bind(currency)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `family.update!(investment_contributions_as_spending:)`.
pub async fn set_investment_contributions_as_spending(w: &World, value: bool) {
    sqlx::query("UPDATE families SET investment_contributions_as_spending = $2 WHERE id = $1")
        .bind(w.family_id)
        .bind(value)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `account.update!(currency:)`.
pub async fn set_account_currency(w: &World, account: Uuid, currency: &str) {
    sqlx::query("UPDATE accounts SET currency = $2 WHERE id = $1")
        .bind(account)
        .bind(currency)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `entry.update!(date:)`.
pub async fn set_entry_date(w: &World, entry: Uuid, date: NaiveDate) {
    sqlx::query("UPDATE entries SET date = $2 WHERE id = $1")
        .bind(entry)
        .bind(date)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `entry.update!(excluded:)`.
pub async fn set_entry_excluded(w: &World, entry: Uuid, excluded: bool) {
    sqlx::query("UPDATE entries SET excluded = $2 WHERE id = $1")
        .bind(entry)
        .bind(excluded)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `create_valuation(kind: "opening_anchor")` on an account: an entry whose entryable is a
/// Valuation, which the history and the statements leave out.
pub async fn opening_anchor(w: &World, account: Uuid, date: NaiveDate, amount: i64) -> Uuid {
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) \
         VALUES ('opening_anchor', now(), now()) RETURNING id",
    )
    .fetch_one(&*w.db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Opening balance', $2, $3, 'USD', false, 'Valuation', $4, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(date)
    .bind(Decimal::from(amount))
    .bind(valuation)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// The two entries of a confirmed transfer: the outflow and the inflow.
#[derive(Debug, Clone, Copy)]
pub struct TransferLegs {
    pub outflow_entry: Uuid,
    pub inflow_entry: Uuid,
}

/// `create_transfer(from_account:, to_account:, amount:, date:)`: two funds movements, one
/// per leg, and a confirmed transfer linking them.
pub async fn create_transfer(
    w: &World,
    from: Uuid,
    to: Uuid,
    amount: i64,
    date: NaiveDate,
) -> TransferLegs {
    let outflow_entry = w
        .transaction(txn(from, amount.abs()).kind("funds_movement").date(date))
        .await;
    let inflow_entry = w
        .transaction(txn(to, -amount.abs()).kind("funds_movement").date(date))
        .await;
    let outflow = entryable_of(w, outflow_entry).await;
    let inflow = entryable_of(w, inflow_entry).await;
    sqlx::query(
        "INSERT INTO transfers (amount, status, inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, 'confirmed', $2, $3, now(), now())",
    )
    .bind(Decimal::from(amount.abs()))
    .bind(inflow)
    .bind(outflow)
    .execute(&*w.db)
    .await
    .unwrap();
    TransferLegs {
        outflow_entry,
        inflow_entry,
    }
}

/// `entry.entryable` for a transaction entry: the transaction's id.
pub async fn entryable_of(w: &World, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}
