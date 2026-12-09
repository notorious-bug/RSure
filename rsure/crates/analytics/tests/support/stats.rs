//! Helpers for the stats tests: the setup of Sure's `IncomeStatementTest` and the calendar
//! arithmetic those tests do with `n.months.ago`, `beginning_of_month` and friends.
#![allow(dead_code)]

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::{Datelike, Duration, Months, NaiveDate};
use kernel::db::Db;
use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::support::*;

pub fn ymd(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

pub fn n(value: i64) -> Decimal {
    Decimal::from(value)
}

pub fn beginning_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap()
}

/// `Date#beginning_of_week` with Rails' Monday start.
pub fn beginning_of_week(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

pub fn this_month() -> NaiveDate {
    beginning_of_month(today())
}

pub fn months_before(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(Months::new(months)).unwrap()
}

pub fn months_after(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_add_months(Months::new(months)).unwrap()
}

/// The test's `month_ago`: `this_month - n.months + 3.days`.
pub fn month_ago_plus_three_days(months: u32) -> NaiveDate {
    months_before(this_month(), months) + Duration::days(3)
}

pub fn last_30_days() -> Period {
    Period::from_key("last_30_days", today()).unwrap()
}

pub fn period(start: NaiveDate, end: NaiveDate) -> Period {
    Period::custom(start, end).unwrap()
}

pub fn total_of(rows: &[analytics::income_statement::daily_expense_totals::DailyTotal]) -> Decimal {
    rows.iter().map(|row| row.total).sum()
}

pub async fn family(w: &World) -> FamilyScope {
    FamilyScope::load(w, w.family_id, today()).await.unwrap()
}

pub fn db_of(w: &World) -> Db {
    (*w.db).clone()
}

/// `IncomeStatement.new(@family)`: every family account, as of `today()`.
pub async fn statement(w: &World) -> IncomeStatement {
    IncomeStatement::new(db_of(w), family(w).await, None)
}

/// `Entry.joins(:account).where(...).destroy_all`: removes the family's entries, so a test can
/// build its own history on the setup's accounts.
pub async fn clear_entries(w: &World) {
    sqlx::query(
        "DELETE FROM entries WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
    )
    .bind(w.family_id)
    .execute(&*w.db)
    .await
    .unwrap();
}

/// `Investment.new(subtype:)` on an account the world just created.
pub async fn set_investment_subtype(w: &World, account: Uuid, subtype: &str) {
    sqlx::query(
        "UPDATE investments SET subtype = $2 \
         WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(account)
    .bind(subtype)
    .execute(&*w.db)
    .await
    .unwrap();
}

/// `exclude_from_reports: true` on an account the world just created.
pub async fn exclude_from_reports(w: &World, account: Uuid) {
    sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
        .bind(account)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `replace_and_destroy!`: moves a category's transactions to another category, then removes it.
pub async fn replace_and_destroy_category(w: &World, category: Uuid, replacement: Uuid) {
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE category_id = $1")
        .bind(category)
        .bind(replacement)
        .execute(&*w.db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM categories WHERE id = $1")
        .bind(category)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// A family with no accounts at all (`Family.create!(name:, currency: "USD")`).
pub async fn insert_empty_family(w: &World) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) \
         VALUES ('Empty Test Family', 'USD', now(), now()) RETURNING id",
    )
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// The accounts and categories of Sure's `IncomeStatementTest` setup, with its four transactions.
pub struct Ledger {
    pub income: Uuid,
    pub food: Uuid,
    pub groceries: Uuid,
    pub checking: Uuid,
    pub credit_card: Uuid,
    pub loan: Uuid,
}

pub async fn ledger(w: &World) -> Ledger {
    let income = w.category("Income", None).await;
    let food = w.category("Food", None).await;
    let groceries = w.category("Groceries", Some(food)).await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    let credit_card = w.account("Credit Card", "CreditCard", "USD", 1000).await;
    let loan = w.account("Mortgage", "Loan", "USD", 50000).await;

    w.transaction(txn(checking, -1000).category(income)).await;
    w.transaction(txn(checking, 200).category(groceries)).await;
    w.transaction(txn(credit_card, 300).category(groceries))
        .await;
    w.transaction(txn(credit_card, 400).category(groceries))
        .await;

    Ledger {
        income,
        food,
        groceries,
        checking,
        credit_card,
        loan,
    }
}
