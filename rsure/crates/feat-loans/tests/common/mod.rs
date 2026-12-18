//! Shared setup for the loan tests: a fresh database with Sure's fixtures, the SQL inserts behind
//! the rows Sure's test helpers create (`Account.create!` with a `Loan`, `LedgerTestingHelper`),
//! and in-memory loans for the engine tests that need no database.
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use feat_loans::loan::{DatedAmount, Loan, LoanAccount};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

/// `Date.current`: the real UTC date, so fixture ERB dates and test dates agree.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `n.days.from_now.to_date`.
pub fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// `Date.new(y, m, d)`.
pub fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

/// `BigDecimal("...")`.
pub fn dec(value: &str) -> Decimal {
    value.parse().expect("a decimal literal")
}

/// `families(:empty)`.
pub fn empty_family() -> Uuid {
    identify("empty")
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    identify("dylan_family")
}

/// A fresh database with Sure's fixtures.
pub async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// The columns of a `loans` row. `None` is NULL.
#[derive(Debug, Clone)]
pub struct LoanAttrs {
    pub subtype: Option<String>,
    pub interest_rate: Option<Decimal>,
    pub term_months: Option<i32>,
    pub rate_type: Option<String>,
    pub start_date: Option<NaiveDate>,
    pub initial_balance: Option<Decimal>,
    pub down_payment: Option<Decimal>,
    pub insurance_rate: Option<Decimal>,
    pub insurance_rate_type: Option<String>,
    pub day_count_convention: String,
    pub principal_only_transfers: bool,
    pub variable_rate_schedule: serde_json::Value,
}

impl Default for LoanAttrs {
    /// `Loan.new`: nothing set, and the column defaults.
    fn default() -> Self {
        Self {
            subtype: None,
            interest_rate: None,
            term_months: None,
            rate_type: None,
            start_date: None,
            initial_balance: None,
            down_payment: None,
            insurance_rate: None,
            insurance_rate_type: None,
            day_count_convention: "thirty_360".to_string(),
            principal_only_transfers: false,
            variable_rate_schedule: json!({}),
        }
    }
}

impl LoanAttrs {
    /// The attributes `LedgerTestingHelper#create_loan_account` writes before its overrides: a
    /// manual loan whose opening anchor is its origination.
    pub fn ledger_defaults() -> Self {
        Self {
            subtype: Some("mortgage".to_string()),
            interest_rate: Some(Decimal::from(12)),
            term_months: Some(360),
            rate_type: Some("fixed".to_string()),
            start_date: Some(date(2026, 1, 1)),
            initial_balance: Some(Decimal::from(20_000)),
            ..Self::default()
        }
    }
}

/// An entry of a test ledger (`LedgerTestingHelper`'s `entries:` hashes), for a loan account.
#[derive(Debug, Clone)]
pub enum Ent {
    CurrentAnchor {
        date: NaiveDate,
        balance: Decimal,
    },
    OpeningAnchor {
        date: NaiveDate,
        balance: Decimal,
    },
    Reconciliation {
        date: NaiveDate,
        balance: Decimal,
    },
    Transaction {
        date: NaiveDate,
        amount: Decimal,
        currency: Option<&'static str>,
    },
}

pub fn opening_anchor(date: NaiveDate, balance: Decimal) -> Ent {
    Ent::OpeningAnchor { date, balance }
}

pub fn current_anchor(date: NaiveDate, balance: Decimal) -> Ent {
    Ent::CurrentAnchor { date, balance }
}

pub fn reconciliation(date: NaiveDate, balance: Decimal) -> Ent {
    Ent::Reconciliation { date, balance }
}

pub fn txn(date: NaiveDate, amount: Decimal) -> Ent {
    Ent::Transaction {
        date,
        amount,
        currency: None,
    }
}

pub fn txn_in(date: NaiveDate, amount: Decimal, currency: &'static str) -> Ent {
    Ent::Transaction {
        date,
        amount,
        currency: Some(currency),
    }
}

/// `Loan.create!(attrs)`: the accountable row.
pub async fn insert_loan(db: &Db, attrs: &LoanAttrs) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO loans (subtype, interest_rate, term_months, rate_type, start_date, \
           initial_balance, down_payment, insurance_rate, insurance_rate_type, \
           day_count_convention, principal_only_transfers, variable_rate_schedule, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now(), now()) RETURNING id",
    )
    .bind(&attrs.subtype)
    .bind(attrs.interest_rate)
    .bind(attrs.term_months)
    .bind(&attrs.rate_type)
    .bind(attrs.start_date)
    .bind(attrs.initial_balance)
    .bind(attrs.down_payment)
    .bind(attrs.insurance_rate)
    .bind(&attrs.insurance_rate_type)
    .bind(&attrs.day_count_convention)
    .bind(attrs.principal_only_transfers)
    .bind(&attrs.variable_rate_schedule)
    .fetch_one(db)
    .await
    .expect("a loan row")
}

/// `Account.create!(family:, name:, balance:, currency:, accountable: loan)`: returns the
/// account id.
pub async fn insert_account(
    db: &Db,
    family_id: Uuid,
    name: &str,
    currency: &str,
    balance: Decimal,
    loan_id: Uuid,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, 'Loan', $3, $4, $5, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(loan_id)
    .bind(currency)
    .bind(balance)
    .fetch_one(db)
    .await
    .expect("an account row")
}

/// A loan account with the loan attributes given, in the family: Sure's
/// `Account.create! ..., accountable: Loan.create!(attrs)`.
pub async fn create_loan_account_with(
    db: &Db,
    family_id: Uuid,
    name: &str,
    currency: &str,
    balance: Decimal,
    attrs: &LoanAttrs,
) -> Uuid {
    let loan_id = insert_loan(db, attrs).await;
    insert_account(db, family_id, name, currency, balance, loan_id).await
}

/// `account.entries.create!(...)` for one test ledger entry.
pub async fn add_entry(db: &Db, account_id: Uuid, account_currency: &str, entry: &Ent) -> Uuid {
    match entry {
        Ent::CurrentAnchor { date, balance }
        | Ent::OpeningAnchor { date, balance }
        | Ent::Reconciliation { date, balance } => {
            let kind = match entry {
                Ent::CurrentAnchor { .. } => "current_anchor",
                Ent::OpeningAnchor { .. } => "opening_anchor",
                _ => "reconciliation",
            };
            create_valuation(
                db,
                account_id,
                "Valuation",
                *date,
                *balance,
                account_currency,
                kind,
            )
            .await
        }
        Ent::Transaction {
            date,
            amount,
            currency,
        } => {
            create_transaction(
                db,
                account_id,
                "Transaction",
                *date,
                *amount,
                currency.unwrap_or(account_currency),
            )
            .await
        }
    }
}

/// `account.entries.create!(entryable: Valuation.new(kind:))`.
pub async fn create_valuation(
    db: &Db,
    account_id: Uuid,
    name: &str,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
    kind: &str,
) -> Uuid {
    let valuation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(kind)
    .fetch_one(db)
    .await
    .expect("a valuation row");
    insert_entry(
        db,
        account_id,
        name,
        date,
        amount,
        currency,
        "Valuation",
        valuation_id,
    )
    .await
}

/// `account.entries.create!(entryable: Transaction.new)`.
pub async fn create_transaction(
    db: &Db,
    account_id: Uuid,
    name: &str,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .expect("a transaction row");
    insert_entry(
        db,
        account_id,
        name,
        date,
        amount,
        currency,
        "Transaction",
        transaction_id,
    )
    .await
}

async fn insert_entry(
    db: &Db,
    account_id: Uuid,
    name: &str,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
    entryable_type: &str,
    entryable_id: Uuid,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, \
           entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(name)
    .bind(date)
    .bind(amount)
    .bind(currency)
    .bind(entryable_type)
    .bind(entryable_id)
    .fetch_one(db)
    .await
    .expect("an entry row")
}

/// `LedgerTestingHelper#create_loan_account`: a manual loan account in `families(:empty)` with
/// the ledger's entries, whose loan attributes are `attrs` (start from
/// [`LoanAttrs::ledger_defaults`]). Returns the account id.
pub async fn create_loan_account(
    db: &Db,
    currency: &str,
    entries: &[Ent],
    attrs: &LoanAttrs,
) -> Uuid {
    // `create_account_with_ledger` destroys every exchange rate first, so a test's foreign-currency
    // entries have no rate unless the test adds one.
    sqlx::query("DELETE FROM exchange_rates")
        .execute(db)
        .await
        .expect("exchange rates cleared");
    let account_id = create_loan_account_with(
        db,
        empty_family(),
        "Test Account",
        currency,
        Decimal::ZERO,
        attrs,
    )
    .await;
    for entry in entries {
        add_entry(db, account_id, currency, entry).await;
    }
    account_id
}

/// `account.reload.loan`: the loan of an account as the engine reads it.
pub async fn load_loan(db: &Db, family_id: Uuid, account_id: Uuid) -> Loan {
    feat_loans::store::load_for_account(db, family_id, account_id, today())
        .await
        .expect("the loan loads")
        .expect("the account is a loan")
}

/// `LedgerTestingHelper#enable_preview_features_for_family!`.
pub async fn enable_preview_features_for_family(db: &Db, family_id: Uuid) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) \
           || '{\"preview_features_enabled\": true}'::jsonb WHERE family_id = $1",
    )
    .bind(family_id)
    .execute(db)
    .await
    .expect("preview features enabled");
}

/// A loan with an account in memory, for engine tests that read no ledger: Sure's
/// `Account.create!(balance:, currency:, accountable: Loan.create!(attrs))` without the
/// database. The account has no valuation, so what was borrowed is `initial_balance`, else
/// the balance.
pub fn memory_loan(currency: &str, balance: Decimal, attrs: &LoanAttrs) -> Loan {
    Loan {
        id: Uuid::nil(),
        subtype: attrs.subtype.clone(),
        rate_type: attrs.rate_type.clone(),
        interest_rate: attrs.interest_rate,
        term_months: attrs.term_months,
        initial_balance: attrs.initial_balance,
        start_date: attrs.start_date,
        down_payment: attrs.down_payment,
        insurance_rate: attrs.insurance_rate,
        insurance_rate_type: attrs.insurance_rate_type.clone(),
        day_count_convention: attrs.day_count_convention.clone(),
        principal_only_transfers: attrs.principal_only_transfers,
        variable_rate_schedule: attrs.variable_rate_schedule.clone(),
        account: Some(LoanAccount {
            id: Uuid::nil(),
            family_id: dylan_family(),
            currency: currency.to_string(),
            balance: Some(balance),
            first_valuation: None::<DatedAmount>,
            opening_anchor: None,
            fallback_opening_date: today(),
            manual: true,
            preview_features_enabled: false,
        }),
    }
}

/// `LedgerTestingHelper#create_linked_loan_payment`: a transfer from the family's checking account
/// into the loan account, created through `Transfer::Creator`.
pub async fn create_linked_loan_payment(
    db: &Db,
    account_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
) {
    let (family_id, currency) = account_family_and_currency(db, account_id).await;
    let checking = create_checking_account(db, family_id, &currency).await;
    feat_transfers::creator::Creator::new(family_id, checking, account_id, date, amount)
        .create(db)
        .await
        .expect("a linked loan payment");
}

/// `LedgerTestingHelper#create_linked_loan_drawdown`: a transfer from the loan account out to the
/// family's checking account.
pub async fn create_linked_loan_drawdown(
    db: &Db,
    account_id: Uuid,
    amount: Decimal,
    date: NaiveDate,
) {
    let (family_id, currency) = account_family_and_currency(db, account_id).await;
    let checking = create_checking_account(db, family_id, &currency).await;
    feat_transfers::creator::Creator::new(family_id, account_id, checking, date, amount)
        .create(db)
        .await
        .expect("a linked loan drawdown");
}

async fn account_family_and_currency(db: &Db, account_id: Uuid) -> (Uuid, String) {
    sqlx::query_as("SELECT family_id, currency FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("the account exists")
}

/// `LedgerTestingHelper#create_checking_account`: one `Checking` depository per family, created on
/// first use and reused after, as the helper memoises it.
async fn create_checking_account(db: &Db, family_id: Uuid, currency: &str) -> Uuid {
    if let Some(existing) = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE family_id = $1 AND name = 'Checking' ORDER BY created_at LIMIT 1",
    )
    .bind(family_id)
    .fetch_optional(db)
    .await
    .expect("the checking account lookup")
    {
        return existing;
    }
    let depository_id: Uuid = sqlx::query_scalar(
        "INSERT INTO depositories (subtype, created_at, updated_at) \
         VALUES ('checking', now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .expect("a depository row");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, 'Checking', 'Depository', $2, $3, 10000, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(depository_id)
    .bind(currency)
    .fetch_one(db)
    .await
    .expect("the checking account row")
}

/// `account.balances.create!(date:, balance:, currency:)`.
pub async fn insert_balance(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    balance: Decimal,
    currency: &str,
) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(account_id)
    .bind(date)
    .bind(balance)
    .bind(currency)
    .execute(db)
    .await
    .expect("a balance row");
}
