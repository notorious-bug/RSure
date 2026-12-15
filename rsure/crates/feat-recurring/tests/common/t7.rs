//! Test helpers for the identifier, pipeline, cleaner and backfiller ports (Sure's
//! `test/models/recurring_transaction/identifier_test.rb` and its neighbours). Series come from the
//! t4 helpers (Sure's `create!` and its generation callback), entries from t5. Dates are relative to
//! today, as in Sure.
#![allow(dead_code)]

use chrono::{Datelike, Duration, NaiveDate};
use feat_recurring::engine::identifier::Identifier;
use feat_recurring::engine::occurrence_generator::Clock;
use kernel::db::Db;
use kernel::models::{BillType, Entry, RecurringStatus, RecurringTransaction};
use kernel::test_support::TestDb;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::common::{dylan_family, fixture_db, label, today};
use crate::t4;
use crate::t5;

/// Sure's `setUp`: the fixtures, with the family's series destroyed first.
pub async fn start() -> TestDb {
    let db = fixture_db().await;
    let pool: &Db = &db;
    sqlx::query("DELETE FROM recurring_transactions WHERE family_id = $1")
        .bind(dylan_family())
        .execute(pool)
        .await
        .expect("family series destroyed");
    db
}

/// `@family.accounts.first`, the family's depository account.
pub fn account() -> Uuid {
    label("depository")
}

/// `categories(:food_and_drink)`.
pub fn food_and_drink() -> Uuid {
    label("food_and_drink")
}

/// A fixture label, as `categories(:one)` or `merchants(:netflix)`.
pub fn fixture(name: &str) -> Uuid {
    label(name)
}

/// `RecurringTransaction::Identifier.new(family)` with the real date.
pub fn identifier(db: &Db) -> Identifier<'_> {
    Identifier::new(db, dylan_family(), t5::clock())
}

/// The identifier inside `travel_to(day)`.
pub fn identifier_on(db: &Db, day: NaiveDate) -> Identifier<'_> {
    Identifier::new(db, dylan_family(), clock_on(day))
}

/// A clock whose family day is `day`.
pub fn clock_on(day: NaiveDate) -> Clock {
    Clock {
        today: day,
        now: t5::now(),
    }
}

/// `n.months.ago.to_date`.
pub fn months_ago(months: u32) -> NaiveDate {
    today()
        .checked_sub_months(chrono::Months::new(months))
        .unwrap_or_else(today)
}

/// `n.months.ago.beginning_of_month`.
pub fn beginning_of_month_ago(months: u32) -> NaiveDate {
    let date = months_ago(months);
    NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
}

/// `n.months.ago.beginning_of_month + (day - 1).days`.
pub fn day_of_month_ago(months: u32, day: i64) -> NaiveDate {
    beginning_of_month_ago(months) + Duration::days(day - 1)
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// A transaction and its entry on `account`, dated `date`, with the optional merchant and category
/// of Sure's `Transaction.create!(merchant:, category:)`.
pub async fn charge(
    db: &Db,
    account: Uuid,
    date: NaiveDate,
    amount: Decimal,
    name: &str,
    merchant: Option<Uuid>,
    category: Option<Uuid>,
) -> Entry {
    let entry = t5::insert_entry(db, account, date, amount, "USD", name).await;
    let pool: &Db = db;
    sqlx::query("UPDATE transactions SET merchant_id = $2, category_id = $3 WHERE id = $1")
        .bind(entry.entryable_id)
        .bind(merchant)
        .bind(category)
        .execute(pool)
        .await
        .expect("transaction categorised");
    entry
}

/// Sure's `create_name_pattern_entries`: three charges of `amount` named `name`, on day `day` of the
/// current and the two previous months, each with its own category.
pub async fn name_pattern_entries(
    db: &Db,
    account: Uuid,
    name: &str,
    amount: Decimal,
    day: i64,
    categories: [Option<Uuid>; 3],
) {
    for (months, category) in categories.into_iter().enumerate() {
        charge(
            db,
            account,
            day_of_month_ago(months as u32, day),
            amount,
            name,
            None,
            category,
        )
        .await;
    }
}

/// Sure's `create_name_pattern_entries` with the default category (`food_and_drink`) on all three.
pub async fn name_pattern(db: &Db, account: Uuid, name: &str, amount: Decimal, day: i64) {
    let food = Some(food_and_drink());
    name_pattern_entries(db, account, name, amount, day, [food, food, food]).await;
}

/// A series built the way Sure's `family.recurring_transactions.create!` is called in the tests:
/// the attributes the test names, the rest at their defaults. Creation generates the occurrences.
pub struct Series<'a> {
    pub name: Option<&'a str>,
    pub merchant: Option<Uuid>,
    pub account: Option<Uuid>,
    pub destination: Option<Uuid>,
    pub amount: Decimal,
    pub currency: &'a str,
    pub day: i32,
    pub last_occurrence: NaiveDate,
    pub next_expected: NaiveDate,
    pub occurrence_count: i32,
    pub status: RecurringStatus,
    pub manual: bool,
    pub bill_type: BillType,
    pub category: Option<Uuid>,
    pub dedup: String,
    pub anchor: Option<NaiveDate>,
}

impl<'a> Series<'a> {
    /// Sure's defaults for a named, detected bill on the depository account.
    pub fn new(name: &'a str, amount: Decimal, day: i32) -> Self {
        Self {
            name: Some(name),
            merchant: None,
            account: Some(account()),
            destination: None,
            amount,
            currency: "USD",
            day,
            last_occurrence: months_ago(2),
            next_expected: today() + Duration::days(30),
            occurrence_count: 1,
            status: RecurringStatus::Active,
            manual: false,
            bill_type: BillType::Bill,
            category: None,
            dedup: String::new(),
            anchor: None,
        }
    }

    /// `anchor_date:` at creation.
    pub fn anchor(mut self, anchor: NaiveDate) -> Self {
        self.anchor = Some(anchor);
        self
    }

    pub fn manual(mut self) -> Self {
        self.manual = true;
        self
    }

    pub fn income(mut self) -> Self {
        self.bill_type = BillType::Income;
        self
    }

    pub fn category(mut self, category: Uuid) -> Self {
        self.category = Some(category);
        self
    }

    pub fn count(mut self, count: i32) -> Self {
        self.occurrence_count = count;
        self
    }

    pub fn status(mut self, status: RecurringStatus) -> Self {
        self.status = status;
        self
    }

    pub fn destination(mut self, account: Uuid) -> Self {
        self.destination = Some(account);
        self
    }

    pub fn merchant(mut self, merchant: Uuid) -> Self {
        self.name = None;
        self.merchant = Some(merchant);
        self
    }

    pub fn dedup(mut self, dedup: &str) -> Self {
        self.dedup = dedup.to_owned();
        self
    }

    pub fn last(mut self, last: NaiveDate) -> Self {
        self.last_occurrence = last;
        self
    }

    pub fn next(mut self, next: NaiveDate) -> Self {
        self.next_expected = next;
        self
    }
}

/// Creates the series of `spec` in the family.
pub async fn series(db: &Db, spec: Series<'_>) -> RecurringTransaction {
    series_on(db, spec, today()).await
}

/// Like [`series`], created while the clock reads `day` (Sure's `travel_to`).
pub async fn series_on(db: &Db, spec: Series<'_>, day: NaiveDate) -> RecurringTransaction {
    let due = spec.last_occurrence;
    let mut row = t4::new_row(
        dylan_family(),
        spec.account,
        spec.name.unwrap_or(""),
        spec.amount,
        spec.currency,
        due,
        t5::now(),
    );
    row.name = spec.name.map(str::to_owned);
    row.merchant_id = spec.merchant;
    row.destination_account_id = spec.destination;
    row.anchor_date = spec.anchor;
    row.expected_day_of_month = spec.day;
    row.last_occurrence_date = spec.last_occurrence;
    row.next_expected_date = spec.next_expected;
    row.occurrence_count = spec.occurrence_count;
    row.status = spec.status;
    row.manual = spec.manual;
    row.bill_type = spec.bill_type;
    row.category_id = spec.category;
    row.dedup_scope = spec.dedup;
    t4::create(db, clock_on(day), &row, &[]).await;
    t4::load(db, row.id).await
}

/// Every series of the family, oldest first.
pub async fn family_series(db: &Db) -> Vec<RecurringTransaction> {
    sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 ORDER BY created_at, id",
    )
    .bind(dylan_family())
    .fetch_all(db)
    .await
    .expect("family series")
}

/// `@family.recurring_transactions.count`.
pub async fn family_series_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1")
        .bind(dylan_family())
        .fetch_one(db)
        .await
        .expect("series count")
}

/// `recurring.reload`.
pub async fn reload(db: &Db, id: Uuid) -> RecurringTransaction {
    t4::load(db, id).await
}
