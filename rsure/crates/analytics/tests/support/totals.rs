//! Scenario and row helpers for the totals tests: Sure's `income_statement_test.rb` setup, the
//! accounts with a subtype, tax treatment or report exclusion it creates ad hoc, and the
//! recurring-bill rows behind `EntriesTestHelper#pay_bill`.
#![allow(dead_code)]

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::support::{World, today, txn, world};

pub fn usd(amount: i64) -> Money {
    Money::new(Decimal::from(amount), "USD")
}

pub fn d(amount: i64) -> Decimal {
    Decimal::from(amount)
}

/// `Period.last_30_days`.
pub fn last_30_days() -> Period {
    Period::from_key("last_30_days", today()).expect("preset")
}

/// `Period.current_month`.
pub fn current_month() -> Period {
    Period::current_month_for(1, today())
}

pub fn custom(start: NaiveDate, end: NaiveDate) -> Period {
    Period::custom(start, end).expect("ordered range")
}

pub fn pool(w: &World) -> Db {
    (*w.db).clone()
}

/// An `IncomeStatement` for the family as of `as_of`, without an account override.
pub async fn statement_at(w: &World, as_of: NaiveDate) -> IncomeStatement {
    let db = pool(w);
    let scope = FamilyScope::load(&db, w.family_id, as_of)
        .await
        .expect("family scope");
    IncomeStatement::new(db, scope, None)
}

/// `IncomeStatement.new(@family)` as of the test's today.
pub async fn stmt(w: &World) -> IncomeStatement {
    statement_at(w, today()).await
}

/// The Sure setup of `IncomeStatementTest`: Income, Food > Groceries, three accounts and four
/// transactions dated today.
pub struct Setup {
    pub w: World,
    pub income: Uuid,
    pub food: Uuid,
    pub groceries: Uuid,
    pub checking: Uuid,
    pub credit_card: Uuid,
    pub loan: Uuid,
}

pub async fn setup() -> Setup {
    let w = world().await;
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

    Setup {
        w,
        income,
        food,
        groceries,
        checking,
        credit_card,
        loan,
    }
}

/// `Entry.joins(:account).where(accounts: { family_id: @family.id }).destroy_all`.
pub async fn clear_entries(w: &World) {
    sqlx::query(
        "DELETE FROM entries WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
    )
    .bind(w.family_id)
    .execute(&*w.db)
    .await
    .unwrap();
}

pub async fn set_family_currency(w: &World, currency: &str) {
    sqlx::query("UPDATE families SET currency = $2 WHERE id = $1")
        .bind(w.family_id)
        .bind(currency)
        .execute(&*w.db)
        .await
        .unwrap();
}

pub async fn set_investment_contributions_as_spending(w: &World, value: bool) {
    sqlx::query("UPDATE families SET investment_contributions_as_spending = $2 WHERE id = $1")
        .bind(w.family_id)
        .bind(value)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `Family.create!(name:, currency: "USD")`: a family with no accounts.
pub async fn new_family(w: &World, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO families (name, currency, locale, date_format, created_at, updated_at) \
         VALUES ($1, 'USD', 'en', '%Y-%m-%d', now(), now()) RETURNING id",
    )
    .bind(name)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// An account with the attributes the tests set on the accountable or the account.
pub struct AccountSpec<'a> {
    pub family_id: Uuid,
    pub name: &'a str,
    pub accountable: &'a str,
    pub balance: i64,
    /// `subtype:` on Investment, Depository.
    pub subtype: Option<&'a str>,
    /// `tax_treatment:` on Crypto; the column default is `taxable`.
    pub tax_treatment: Option<&'a str>,
    pub exclude_from_reports: bool,
}

impl<'a> AccountSpec<'a> {
    pub fn new(family_id: Uuid, name: &'a str, accountable: &'a str, balance: i64) -> Self {
        Self {
            family_id,
            name,
            accountable,
            balance,
            subtype: None,
            tax_treatment: None,
            exclude_from_reports: false,
        }
    }

    pub fn subtype(mut self, subtype: &'a str) -> Self {
        self.subtype = Some(subtype);
        self
    }

    pub fn tax_treatment(mut self, tax_treatment: &'a str) -> Self {
        self.tax_treatment = Some(tax_treatment);
        self
    }

    pub fn excluded_from_reports(mut self) -> Self {
        self.exclude_from_reports = true;
        self
    }
}

pub async fn add_account(w: &World, spec: AccountSpec<'_>) -> Uuid {
    let accountable_id: Uuid = match spec.accountable {
        "Depository" | "Investment" => {
            let table = if spec.accountable == "Depository" {
                "depositories"
            } else {
                "investments"
            };
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "INSERT INTO {table} (subtype, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id"
            )))
            .bind(spec.subtype)
            .fetch_one(&*w.db)
            .await
            .unwrap()
        }
        "Crypto" => sqlx::query_scalar(
            "INSERT INTO cryptos (tax_treatment, created_at, updated_at) \
             VALUES (COALESCE($1, 'taxable'), now(), now()) RETURNING id",
        )
        .bind(spec.tax_treatment)
        .fetch_one(&*w.db)
        .await
        .unwrap(),
        other => panic!("accountable {other} has no attributes in these tests"),
    };
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, exclude_from_reports, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', $5, $5, 'active', $6, now(), now()) RETURNING id",
    )
    .bind(spec.family_id)
    .bind(spec.name)
    .bind(spec.accountable)
    .bind(accountable_id)
    .bind(Decimal::from(spec.balance))
    .bind(spec.exclude_from_reports)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// `entry.transaction.toggle_tag!(tag)`: removes the tag if present, adds it otherwise.
pub async fn toggle_tag(w: &World, entry: Uuid, tag: Uuid) {
    let removed = sqlx::query(
        "DELETE FROM taggings WHERE tag_id = $2 AND taggable_type = 'Transaction' \
         AND taggable_id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry)
    .bind(tag)
    .execute(&*w.db)
    .await
    .unwrap()
    .rows_affected();
    if removed == 0 {
        sqlx::query(
            "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
             VALUES ($2, 'Transaction', (SELECT entryable_id FROM entries WHERE id = $1), now(), now())",
        )
        .bind(entry)
        .bind(tag)
        .execute(&*w.db)
        .await
        .unwrap();
    }
}

/// `from.replace_and_destroy!(to)`: every tagging of `from` moves to `to`, then `from` goes.
pub async fn replace_and_destroy_tag(w: &World, from: Uuid, to: Uuid) {
    sqlx::query(
        "UPDATE taggings SET tag_id = $2 WHERE tag_id = $1 AND taggable_id NOT IN \
         (SELECT taggable_id FROM taggings WHERE tag_id = $2)",
    )
    .bind(from)
    .bind(to)
    .execute(&*w.db)
    .await
    .unwrap();
    sqlx::query("DELETE FROM taggings WHERE tag_id = $1")
        .bind(from)
        .execute(&*w.db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tags WHERE id = $1")
        .bind(from)
        .execute(&*w.db)
        .await
        .unwrap();
}

pub async fn set_pending_flag(w: &World, entry: Uuid, flag: serde_json::Value) {
    sqlx::query(
        "UPDATE transactions SET extra = $2 WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry)
    .bind(flag)
    .execute(&*w.db)
    .await
    .unwrap();
}

pub async fn set_transaction_label(w: &World, entry: Uuid, label: &str) {
    sqlx::query(
        "UPDATE transactions SET investment_activity_label = $2 \
         WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry)
    .bind(label)
    .execute(&*w.db)
    .await
    .unwrap();
}

pub async fn set_excluded(w: &World, entry: Uuid, excluded: bool) {
    sqlx::query("UPDATE entries SET excluded = $2 WHERE id = $1")
        .bind(entry)
        .bind(excluded)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// A recurring outflow in `category`, with no occurrences (`EntriesTestHelper#create_bill`).
#[derive(Debug, Clone, Copy)]
pub struct Bill {
    pub id: Uuid,
    pub account: Uuid,
    pub category: Uuid,
    pub amount: i64,
}

pub async fn create_bill(
    w: &World,
    category: Uuid,
    amount: i64,
    name: &str,
    account: Uuid,
) -> Bill {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_transactions (family_id, account_id, name, amount, currency, \
           bill_type, category_id, expected_day_of_month, anchor_date, last_occurrence_date, \
           next_expected_date, status, manual, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', 'bill', $5, 1, $6, $6, $6, 'active', true, now(), now()) \
         RETURNING id",
    )
    .bind(w.family_id)
    .bind(account)
    .bind(name)
    .bind(Decimal::from(amount))
    .bind(category)
    .bind(today())
    .fetch_one(&*w.db)
    .await
    .unwrap();
    Bill {
        id,
        account,
        category,
        amount,
    }
}

/// `pay_bill(bill, date:)`: a transaction in the bill's category and account, settling one paid
/// occurrence through an auto-matched allocation. Returns the entry id.
pub async fn pay_bill(w: &World, bill: Bill, date: NaiveDate) -> Uuid {
    let entry = w
        .transaction(
            txn(bill.account, bill.amount)
                .category(bill.category)
                .date(date),
        )
        .await;
    let occurrence: Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences (recurring_transaction_id, family_id, original_due_on, \
           due_on, currency, expected_amount, status, closed_at, closed_source, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', $4, 'paid', now(), 'auto', now(), now()) RETURNING id",
    )
    .bind(bill.id)
    .bind(w.family_id)
    .bind(date)
    .bind(Decimal::from(bill.amount))
    .fetch_one(&*w.db)
    .await
    .unwrap();
    allocate(
        w,
        occurrence,
        entry,
        bill.amount,
        "confirmed",
        "auto_matched",
    )
    .await;
    entry
}

/// `occurrence.allocations.create!(entry:, allocated_amount:, state:, source:)`.
pub async fn allocate(
    w: &World,
    occurrence: Uuid,
    entry: Uuid,
    amount: i64,
    state: &str,
    source: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_allocations (recurring_occurrence_id, entry_id, allocated_amount, \
           currency, source, state, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, $5, now(), now()) RETURNING id",
    )
    .bind(occurrence)
    .bind(entry)
    .bind(Decimal::from(amount))
    .bind(source)
    .bind(state)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// The occurrence an allocation settles.
pub async fn occurrence_of_allocation(w: &World, allocation: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT recurring_occurrence_id FROM recurring_allocations WHERE id = $1")
        .bind(allocation)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

pub async fn allocation_of_entry(w: &World, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM recurring_allocations WHERE entry_id = $1")
        .bind(entry)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

/// `allocation.update!(state:, source:)`.
pub async fn update_allocation(w: &World, allocation: Uuid, state: &str, source: &str) {
    sqlx::query("UPDATE recurring_allocations SET state = $2, source = $3 WHERE id = $1")
        .bind(allocation)
        .bind(state)
        .bind(source)
        .execute(&*w.db)
        .await
        .unwrap();
}

pub async fn delete_allocation(w: &World, allocation: Uuid) {
    sqlx::query("DELETE FROM recurring_allocations WHERE id = $1")
        .bind(allocation)
        .execute(&*w.db)
        .await
        .unwrap();
}

pub async fn set_bill_status(w: &World, bill: Bill, status: &str) {
    sqlx::query("UPDATE recurring_transactions SET status = $2 WHERE id = $1")
        .bind(bill.id)
        .bind(status)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `split_payment(entry, *parts)`: the parent is excluded and each part is a child entry with
/// the parent's account and date. Each part is `(amount, category, kind)`.
pub async fn split_payment(
    w: &World,
    parent: Uuid,
    parts: &[(i64, Option<Uuid>, Option<&'static str>)],
) {
    let (account, date): (Uuid, NaiveDate) =
        sqlx::query_as("SELECT account_id, date FROM entries WHERE id = $1")
            .bind(parent)
            .fetch_one(&*w.db)
            .await
            .unwrap();
    for (amount, category, kind) in parts {
        let mut spec = txn(account, *amount).date(date);
        if let Some(category) = category {
            spec = spec.category(*category);
        }
        if let Some(kind) = kind {
            spec = spec.kind(kind);
        }
        let child = w.transaction(spec).await;
        sqlx::query("UPDATE entries SET parent_entry_id = $2 WHERE id = $1")
            .bind(child)
            .bind(parent)
            .execute(&*w.db)
            .await
            .unwrap();
    }
    set_excluded(w, parent, true).await;
}

/// Sets the stored rate of the `from -> to` pair, whatever its date.
pub async fn set_exchange_rate_value(w: &World, from: &str, to: &str, rate: &str) {
    sqlx::query(
        "UPDATE exchange_rates SET rate = $3 WHERE from_currency = $1 AND to_currency = $2",
    )
    .bind(from)
    .bind(to)
    .bind(Decimal::from_str_exact(rate).unwrap())
    .execute(&*w.db)
    .await
    .unwrap();
}

/// The total of the category with this id in a period total's list.
pub fn category_total(
    totals: &analytics::income_statement::PeriodTotal,
    category: Uuid,
) -> Decimal {
    totals
        .category_totals
        .iter()
        .find(|ct| ct.category.id == Some(category))
        .map(|ct| ct.total)
        .unwrap_or_default()
}
