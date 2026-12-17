//! Test world for the budget tests: Sure's fixtures in a fresh database, plus helpers shaped like
//! `EntriesTestHelper#create_transaction` and the `family.accounts.create!` /
//! `family.categories.create!` calls the Sure tests open with.
#![allow(dead_code)]

use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use kernel::test_support::{TestDb, fixtures, identify, test_db};
use rust_decimal::Decimal;
use uuid::Uuid;

/// `Date.current`: the real date, so the fixtures' ERB dates and the tests' dates agree.
pub fn today() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

pub fn days_ago(n: i64) -> NaiveDate {
    today() - Duration::days(n)
}

pub fn days_from_now(n: i64) -> NaiveDate {
    today() + Duration::days(n)
}

pub fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

pub struct World {
    pub db: TestDb,
    /// `families(:empty)`
    pub family_id: Uuid,
}

impl std::ops::Deref for World {
    type Target = Db;
    fn deref(&self) -> &Db {
        &self.db
    }
}

/// Sure's fixtures loaded as of `today()`; `family_id` is `families(:empty)`.
pub async fn world() -> World {
    world_of("empty").await
}

/// Sure's fixtures loaded; `family_id` is the family `families(label)`.
pub async fn world_of(family_label: &str) -> World {
    kernel::i18n::ensure_loaded();
    let db = test_db().await;
    fixtures(&db).await.expect("fixtures load");
    World {
        db,
        family_id: identify(family_label),
    }
}

/// The fixture id behind a label (`accounts(:depository)`).
pub fn label(name: &str) -> Uuid {
    identify(name)
}

fn accountable_table(accountable_type: &str) -> &'static str {
    match accountable_type {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        "Investment" => "investments",
        "Crypto" => "cryptos",
        "Property" => "properties",
        "Vehicle" => "vehicles",
        "Loan" => "loans",
        "OtherAsset" => "other_assets",
        "OtherLiability" => "other_liabilities",
        other => panic!("unknown accountable {other}"),
    }
}

/// A transaction to insert: `create_transaction(account:, amount:, category:, ...)`.
#[derive(Debug, Clone)]
pub struct Txn {
    pub account: Uuid,
    pub amount: Decimal,
    pub date: NaiveDate,
    pub currency: String,
    pub category: Option<Uuid>,
    pub kind: &'static str,
    pub excluded: bool,
    pub investment_activity_label: Option<&'static str>,
    pub extra: serde_json::Value,
    pub tags: Vec<Uuid>,
}

pub fn txn(account: Uuid, amount: i64) -> Txn {
    Txn {
        account,
        amount: Decimal::from(amount),
        date: today(),
        currency: "USD".to_string(),
        category: None,
        kind: "standard",
        excluded: false,
        investment_activity_label: None,
        extra: serde_json::json!({}),
        tags: Vec::new(),
    }
}

impl Txn {
    pub fn category(mut self, category: Uuid) -> Self {
        self.category = Some(category);
        self
    }
    pub fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }
    pub fn date(mut self, date: NaiveDate) -> Self {
        self.date = date;
        self
    }
    pub fn currency(mut self, currency: &str) -> Self {
        self.currency = currency.to_string();
        self
    }
    pub fn amount(mut self, amount: &str) -> Self {
        self.amount = dec(amount);
        self
    }
    pub fn excluded(mut self) -> Self {
        self.excluded = true;
        self
    }
    pub fn label(mut self, label: &'static str) -> Self {
        self.investment_activity_label = Some(label);
        self
    }
    pub fn extra(mut self, extra: serde_json::Value) -> Self {
        self.extra = extra;
        self
    }
    pub fn tag(mut self, tag: Uuid) -> Self {
        self.tags.push(tag);
        self
    }
}

impl World {
    /// `family.categories.create! name:, parent:`
    pub async fn category(&self, name: &str, parent: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
             VALUES ($1, $2, '#6172F3', 'shapes', $3, now(), now()) RETURNING id",
        )
        .bind(self.family_id)
        .bind(name)
        .bind(parent)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// `family.tags.create! name:`
    pub async fn tag(&self, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO tags (family_id, name, color, created_at, updated_at) \
             VALUES ($1, $2, '#e99537', now(), now()) RETURNING id",
        )
        .bind(self.family_id)
        .bind(name)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// `family.accounts.create! name:, currency:, balance:, accountable: X.new`
    pub async fn account(
        &self,
        name: &str,
        accountable_type: &str,
        currency: &str,
        balance: i64,
    ) -> Uuid {
        let table = accountable_table(accountable_type);
        let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
        )))
        .fetch_one(&*self.db)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
               balance, cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6, 'active', now(), now()) RETURNING id",
        )
        .bind(self.family_id)
        .bind(name)
        .bind(accountable_type)
        .bind(accountable_id)
        .bind(currency)
        .bind(Decimal::from(balance))
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// `create_transaction(...)`: returns the entry id.
    pub async fn transaction(&self, spec: Txn) -> Uuid {
        let transaction_id: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (category_id, kind, investment_activity_label, extra, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, now(), now()) RETURNING id",
        )
        .bind(spec.category)
        .bind(spec.kind)
        .bind(spec.investment_activity_label)
        .bind(&spec.extra)
        .fetch_one(&*self.db)
        .await
        .unwrap();
        for tag in &spec.tags {
            sqlx::query(
                "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) \
                 VALUES ($1, 'Transaction', $2, now(), now())",
            )
            .bind(tag)
            .bind(transaction_id)
            .execute(&*self.db)
            .await
            .unwrap();
        }
        sqlx::query_scalar(
            "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
             VALUES ($1, 'Transaction', $2, $3, $4, $5, 'Transaction', $6, now(), now()) RETURNING id",
        )
        .bind(spec.account)
        .bind(spec.date)
        .bind(spec.amount)
        .bind(&spec.currency)
        .bind(spec.excluded)
        .bind(transaction_id)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn exchange_rate(&self, date: NaiveDate, from: &str, to: &str, rate: &str) {
        sqlx::query(
            "INSERT INTO exchange_rates (date, from_currency, to_currency, rate, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, now(), now())",
        )
        .bind(date)
        .bind(from)
        .bind(to)
        .bind(dec(rate))
        .execute(&*self.db)
        .await
        .unwrap();
    }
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

/// The family's budget settings, as of the test's today.
pub async fn family_info(w: &World) -> feat_budgets::family::FamilyInfo {
    feat_budgets::family::FamilyInfo::load(&w.db, w.family_id, today())
        .await
        .expect("family info")
}
