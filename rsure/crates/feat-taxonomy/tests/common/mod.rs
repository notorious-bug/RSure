//! Fixtures and raw-SQL helpers shared by the taxonomy tests. Each test binary uses a part of it.
#![allow(dead_code)]

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use uuid::Uuid;

pub mod signed_in;

/// How many elements of `html` match the CSS selector (Rails' `assert_select` count).
pub fn count(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document.select(&selector).count()
}

/// The text of the first element matching the CSS selector, whitespace-squished.
pub fn text_of(html: &str, selector: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .next()
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The clock the fixtures' ERB dates are computed from.
pub fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .expect("a valid date")
        .and_hms_opt(10, 0, 0)
        .expect("a valid time")
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now())
        .await
        .expect("fixtures load");
    db
}

/// The id of a fixture label (`families(:dylan_family)` is `label("dylan_family")`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// The family `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// The family `families(:empty)`, which has no fixture data.
pub fn empty_family() -> Uuid {
    label("empty")
}

/// Inserts a family account for the given family and returns its id.
pub async fn insert_account(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, created_at, updated_at) \
         VALUES ($1, $2, 0, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
         RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// Inserts a transaction and its entry in `account_id`; returns the transaction id.
pub async fn insert_transaction(
    db: &Db,
    account_id: Uuid,
    category_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, merchant_id, created_at, updated_at) \
         VALUES ($1, $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(category_id)
    .bind(merchant_id)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, 'Test transaction', 'Transaction', $4, \
         (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(account_id)
    .bind(Decimal::from(10))
    .bind(now().date())
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry inserted");
    transaction_id
}

/// The category a transaction currently has.
pub async fn transaction_category(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// The merchant a transaction currently has.
pub async fn transaction_merchant(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT merchant_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// Whether the entry of a transaction is flagged `user_modified`.
pub async fn entry_user_modified(db: &Db, transaction_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT user_modified FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry found")
}

/// Inserts a budget of `family_id` starting on `start` and returns its id.
pub async fn insert_budget(db: &Db, family_id: Uuid, start: NaiveDate) -> Uuid {
    let end = start
        .checked_add_months(chrono::Months::new(1))
        .expect("a valid month")
        .pred_opt()
        .expect("a previous day");
    sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(family_id)
    .bind(start)
    .bind(end)
    .fetch_one(db)
    .await
    .expect("budget inserted")
}

/// Inserts a budget category and returns its id.
pub async fn insert_budget_category(
    db: &Db,
    budget_id: Uuid,
    category_id: Uuid,
    budgeted_spending: Decimal,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) RETURNING id",
    )
    .bind(budget_id)
    .bind(category_id)
    .bind(budgeted_spending)
    .fetch_one(db)
    .await
    .expect("budget category inserted")
}

/// Whether a row with this id exists in `table`.
pub async fn row_exists(db: &Db, table: &'static str, id: Uuid) -> bool {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(db)
        .await
        .expect("exists query")
}

/// The budgeted spending of a budget category.
pub async fn budget_category_spending(db: &Db, id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT budgeted_spending FROM budget_categories WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("budget category found")
}

/// Whether an error is a unique-constraint violation.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == "23505")
}

/// Masks the values a page renders per run (CSRF tokens, random element ids, signed stream
/// sources), so snapshots of a page stay stable between runs.
pub fn redact_volatile(html: &str) -> String {
    [
        ("csrf-token\" content=\"", "CSRF_TOKEN"),
        ("authenticity_token\" value=\"", "CSRF_TOKEN"),
        ("turbo-stream-source src=\"", "STREAM_SRC"),
        ("dialog-title-", "DIALOG_TITLE"),
        ("menu-", "MENU"),
    ]
    .into_iter()
    .fold(html.to_string(), |page, (marker, placeholder)| {
        mask_after(&page, marker, placeholder)
    })
}

/// Replaces what follows each `marker` up to the next quote with `placeholder`.
fn mask_after(html: &str, marker: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        let (head, tail) = rest.split_at(pos + marker.len());
        out.push_str(head);
        out.push_str(placeholder);
        rest = match tail.find('"') {
            Some(end) => &tail[end..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}
