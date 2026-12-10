//! WS-23a test helpers: the series model's create and save callbacks, written as plain functions
//! until the series model owns them. Dates are relative to the real date, as in the other tests.
#![allow(dead_code)]

use std::collections::HashSet;

use chrono::{Datelike, Months, NaiveDate, NaiveDateTime, Utc};
use feat_recurring::engine::declared_bill::{insert_rules, insert_series};
use feat_recurring::engine::frequency_preset::{ApplyEnv, Cadence, PresetInput, apply};
use feat_recurring::engine::occurrence_generator::{
    Clock, after_create, after_schedule_change, schedule_shape_changed,
};
use feat_recurring::engine::recurrence_rule::RecurrenceRule;
use feat_recurring::engine::schedule::Schedule;
use kernel::db::Db;
use kernel::models::{
    AllocationSource, BillType, EndMode, Frequency, RecurrenceRule as Row, RecurringOccurrence,
    RecurringStatus, RecurringTransaction, WeekendAdjust,
};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::common::{label, today};

/// The clock a test runs at: `now` is the real time, `today` the date the test is about.
pub fn clock(today: NaiveDate) -> Clock {
    Clock {
        today,
        now: Utc::now().naive_utc(),
    }
}

/// A day of the current month, the stand-in for Sure's `travel_to Date.new(y, m, day)`.
pub fn travel(day: u32) -> NaiveDate {
    in_month(0, day)
}

/// A day in the month `months` after (or before) the current one.
pub fn in_month(months: i32, day: u32) -> NaiveDate {
    let current = today();
    let first =
        NaiveDate::from_ymd_opt(current.year(), current.month(), 1).expect("first of month");
    let shifted = if months >= 0 {
        first.checked_add_months(Months::new(months as u32))
    } else {
        first.checked_sub_months(Months::new(months.unsigned_abs()))
    }
    .expect("month in range");
    NaiveDate::from_ymd_opt(shifted.year(), shifted.month(), day).expect("day exists in month")
}

/// The first day of the next `weekday` falling on `day` of a month, searched within a year. Lets a
/// test pin a weekend without a fixed calendar date.
pub fn month_where_day_is(day: u32, weekday: chrono::Weekday) -> NaiveDate {
    (0..12)
        .map(|months| in_month(months, day))
        .find(|date| date.weekday() == weekday)
        .expect("such a month within a year")
}

/// A series row with Sure's defaults, the way `family.recurring_transactions.create!` fills it.
pub fn new_row(
    family_id: Uuid,
    account_id: Option<Uuid>,
    name: &str,
    amount: Decimal,
    currency: &str,
    due: NaiveDate,
    now: NaiveDateTime,
) -> RecurringTransaction {
    RecurringTransaction {
        id: Uuid::new_v4(),
        account_id,
        amount,
        amount_strategy: kernel::models::AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::new(75, 1),
        anchor_date: Some(due),
        autopay: false,
        bill_type: BillType::Bill,
        cancelled_on: None,
        category_id: None,
        created_at: now,
        currency: currency.to_string(),
        dedup_scope: String::new(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: due.day() as i32,
        family_id,
        holiday_calendar: None,
        last_occurrence_date: due,
        manual: true,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: serde_json::json!({}),
        merchant_id: None,
        name: Some(name.to_string()),
        next_expected_date: due,
        notes: None,
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: None,
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: now,
        weekend_adjust: WeekendAdjust::None,
    }
}

pub async fn load(db: &Db, id: Uuid) -> RecurringTransaction {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series exists")
}

pub async fn load_by_name(db: &Db, family_id: Uuid, name: &str) -> RecurringTransaction {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE family_id = $1 AND name = $2")
        .bind(family_id)
        .bind(name)
        .fetch_one(db)
        .await
        .expect("series exists")
}

pub async fn load_rules(db: &Db, id: Uuid) -> Vec<Row> {
    sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("rules load")
}

pub async fn occurrences(db: &Db, id: Uuid) -> Vec<RecurringOccurrence> {
    sqlx::query_as(
        "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on, id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("occurrences load")
}

pub async fn dues(db: &Db, id: Uuid) -> Vec<NaiveDate> {
    occurrences(db, id)
        .await
        .into_iter()
        .map(|o| o.due_on)
        .collect()
}

/// The occurrence on a due date (Sure's `find_by!(due_on:)`).
pub async fn occurrence_on(db: &Db, id: Uuid, due: NaiveDate) -> RecurringOccurrence {
    occurrences(db, id)
        .await
        .into_iter()
        .find(|o| o.due_on == due)
        .expect("occurrence on that date")
}

/// The first open occurrence (`open_status.order(:due_on).first`).
pub async fn first_open(db: &Db, id: Uuid) -> RecurringOccurrence {
    occurrences(db, id)
        .await
        .into_iter()
        .find(|o| o.status == kernel::models::OccurrenceStatus::Scheduled)
        .expect("an open occurrence")
}

/// Sure's `create!` followed by its `after_commit :generate_occurrences`.
pub async fn create(db: &Db, clock: Clock, row: &RecurringTransaction, rules: &[Row]) {
    let mut tx = db.begin().await.expect("begin");
    insert_series(&mut tx, row).await.expect("insert series");
    insert_rules(&mut tx, rules).await.expect("insert rules");
    tx.commit().await.expect("commit");

    let mut conn = db.acquire().await.expect("connection");
    after_create(&mut conn, row, rules, clock)
        .await
        .expect("generate on create");
}

/// The rows a series' occurrences settle at: closed, or carrying an allocation. Sure's `is_settled`.
async fn settled_dates(db: &Db, id: Uuid) -> HashSet<NaiveDate> {
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT o.due_on FROM recurring_occurrences o \
         WHERE o.recurring_transaction_id = $1 \
           AND (o.status <> 'scheduled' \
                OR EXISTS (SELECT 1 FROM recurring_allocations a WHERE a.recurring_occurrence_id = o.id))",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("settled dates");
    dates.into_iter().collect()
}

/// Sure's `next_due_date`: the open occurrence's effective date, else the cached hint, else the
/// schedule's next date.
async fn next_due_date(
    db: &Db,
    row: &RecurringTransaction,
    rules: &[Row],
    today: NaiveDate,
) -> NaiveDate {
    if let Some(open) = occurrences(db, row.id)
        .await
        .into_iter()
        .find(|o| o.status == kernel::models::OccurrenceStatus::Scheduled)
    {
        return open
            .snoozed_until
            .map_or(open.due_on, |s| s.max(open.due_on));
    }
    if row.next_expected_date <= today {
        return row.next_expected_date;
    }
    let schedule = Schedule::from_row(row, rules).expect("schedule");
    match schedule.next_occurrence_from_today(today).expect("next") {
        Some(next) => row.next_expected_date.min(next),
        None => row.next_expected_date,
    }
}

/// Writes every column of a series row back, as `update!` does.
pub async fn write_row(conn: &mut PgConnection, row: &RecurringTransaction) {
    sqlx::query(
        "UPDATE recurring_transactions SET \
            account_id = $2, amount = $3, amount_strategy = $4, amount_tolerance_pct = $5, \
            anchor_date = $6, autopay = $7, bill_type = $8, cancelled_on = $9, category_id = $10, \
            currency = $11, dedup_scope = $12, destination_account_id = $13, end_after_count = $14, \
            end_mode = $15, end_on = $16, expected_day_of_month = $17, holiday_calendar = $18, \
            last_occurrence_date = $19, manual = $20, matcher_hints = $21, merchant_id = $22, \
            name = $23, next_expected_date = $24, notes = $25, occurrence_count = $26, \
            payment_url = $27, status = $28, updated_at = $29, weekend_adjust = $30 \
         WHERE id = $1",
    )
    .bind(row.id)
    .bind(row.account_id)
    .bind(row.amount)
    .bind(row.amount_strategy)
    .bind(row.amount_tolerance_pct)
    .bind(row.anchor_date)
    .bind(row.autopay)
    .bind(row.bill_type)
    .bind(row.cancelled_on)
    .bind(row.category_id)
    .bind(&row.currency)
    .bind(&row.dedup_scope)
    .bind(row.destination_account_id)
    .bind(row.end_after_count)
    .bind(row.end_mode)
    .bind(row.end_on)
    .bind(row.expected_day_of_month)
    .bind(&row.holiday_calendar)
    .bind(row.last_occurrence_date)
    .bind(row.manual)
    .bind(&row.matcher_hints)
    .bind(row.merchant_id)
    .bind(&row.name)
    .bind(row.next_expected_date)
    .bind(&row.notes)
    .bind(row.occurrence_count)
    .bind(&row.payment_url)
    .bind(row.status)
    .bind(row.updated_at)
    .bind(row.weekend_adjust)
    .execute(conn)
    .await
    .expect("series update");
}

/// Sure's `save!` with its after-commit callbacks: writes the row, replaces the rules when they were
/// rewritten, and regenerates the future when the schedule's shape changed.
pub async fn save(
    db: &Db,
    clock: Clock,
    previous: &RecurringTransaction,
    row: &RecurringTransaction,
    rewritten_rules: Option<&[RecurrenceRule]>,
) {
    let mut tx = db.begin().await.expect("begin");
    write_row(&mut tx, row).await;
    if let Some(rules) = rewritten_rules {
        sqlx::query("DELETE FROM recurrence_rules WHERE recurring_transaction_id = $1")
            .bind(row.id)
            .execute(&mut *tx)
            .await
            .expect("rules delete");
        let at = clock.now;
        let rows: Vec<Row> = rules
            .iter()
            .map(|rule| rule.to_row(Uuid::new_v4(), row.id, at))
            .collect();
        insert_rules(&mut tx, &rows).await.expect("rules insert");
    }
    tx.commit().await.expect("commit");

    if schedule_shape_changed(previous, row, rewritten_rules.is_some()) {
        let rules = load_rules(db, row.id).await;
        let mut conn = db.acquire().await.expect("connection");
        after_schedule_change(&mut conn, previous, row, &rules, clock)
            .await
            .expect("regenerate on change");
    }
}

/// Sure's `FrequencyPreset.apply(series, ...)` followed by `series.save!`.
pub async fn save_preset(db: &Db, clock: Clock, id: Uuid, input: &PresetInput<'_>) -> bool {
    let previous = load(db, id).await;
    let rules = load_rules(db, id).await;
    let persisted = Cadence::from_row(&previous, &rules);
    let mut cadence = persisted.clone();

    let next_due = next_due_date(db, &previous, &rules, clock.today).await;
    let settled = settled_dates(db, id).await;
    let env = ApplyEnv {
        next_due_date: next_due,
        is_settled: &|date| settled.contains(&date),
    };
    let changed = apply(&mut cadence, Some(&persisted), input, &env).expect("apply preset");

    let mut row = previous.clone();
    row.anchor_date = cadence.anchor_date;
    row.last_occurrence_date = cadence.last_occurrence_date;
    row.next_expected_date = cadence.next_expected_date;
    row.expected_day_of_month = cadence.expected_day_of_month;
    row.end_mode = cadence.end_mode;
    row.end_on = cadence.end_on;
    row.end_after_count = cadence.end_after_count;
    save(
        db,
        clock,
        &previous,
        &row,
        changed.then_some(cadence.rules.as_slice()),
    )
    .await;
    changed
}

/// Sure's `update!(attributes)`: applies `change` to the stored row and saves it with callbacks.
pub async fn update(
    db: &Db,
    clock: Clock,
    id: Uuid,
    change: impl FnOnce(&mut RecurringTransaction),
) -> RecurringTransaction {
    let previous = load(db, id).await;
    let mut row = previous.clone();
    change(&mut row);
    save(db, clock, &previous, &row, None).await;
    row
}

/// A series created as a test factory builds it: a monthly bill (or an income) due on `due`, with an
/// optional preset applied afterwards the way the planner tests' `create_series` does.
pub struct Spec<'a> {
    pub name: &'a str,
    pub amount: Decimal,
    pub currency: &'a str,
    pub income: bool,
    pub due: NaiveDate,
    pub preset: &'a str,
    pub once: bool,
    pub account_id: Option<Uuid>,
    pub destination_account_id: Option<Uuid>,
}

impl<'a> Spec<'a> {
    pub fn monthly(name: &'a str, amount: Decimal, due: NaiveDate) -> Self {
        Self {
            name,
            amount,
            currency: "USD",
            income: false,
            due,
            preset: "monthly",
            once: false,
            account_id: None,
            destination_account_id: None,
        }
    }
}

/// Sure's `create_series` in the planner tests: creates the series, then applies its preset (with
/// the weekday of its due date, and a single payment's date) and saves.
pub async fn create_series(
    db: &Db,
    clock: Clock,
    family_id: Uuid,
    spec: Spec<'_>,
) -> RecurringTransaction {
    let mut row = new_row(
        family_id,
        spec.account_id,
        spec.name,
        spec.amount,
        spec.currency,
        spec.due,
        clock.now,
    );
    row.destination_account_id = spec.destination_account_id;
    if spec.income {
        row.bill_type = BillType::Income;
    }
    create(db, clock, &row, &[]).await;

    if spec.preset != "monthly" {
        let due_text = spec.due.format("%Y-%m-%d").to_string();
        let input = PresetInput {
            preset: spec.preset,
            weekday: Some(spec.due.weekday().num_days_from_sunday() as i32),
            once_on: spec.once.then_some(due_text.as_str()),
            ..Default::default()
        };
        save_preset(db, clock, row.id, &input).await;
    }
    load(db, row.id).await
}

/// A confirmed payment on an occurrence (Sure's `allocations.create!`).
pub async fn allocate(db: &Db, occurrence: &RecurringOccurrence, amount: Decimal, currency: &str) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurring_allocations \
           (allocated_amount, created_at, currency, recurring_occurrence_id, source, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $2)",
    )
    .bind(amount)
    .bind(now)
    .bind(currency)
    .bind(occurrence.id)
    .bind(AllocationSource::UserCreated)
    .execute(db)
    .await
    .expect("allocation insert");
}

/// A scheduled occurrence row added by hand (Sure's `recurring_occurrences.create!`).
pub async fn insert_occurrence(
    db: &Db,
    series: &RecurringTransaction,
    original: NaiveDate,
    due: NaiveDate,
) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurring_occurrences \
           (recurring_transaction_id, family_id, original_due_on, due_on, currency, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'scheduled', $6, $6)",
    )
    .bind(series.id)
    .bind(series.family_id)
    .bind(original)
    .bind(due)
    .bind(&series.currency)
    .bind(now)
    .execute(db)
    .await
    .expect("occurrence insert");
}

/// Sure's `snooze!`.
pub async fn snooze(db: &Db, occurrence: &RecurringOccurrence, until: NaiveDate) {
    sqlx::query("UPDATE recurring_occurrences SET snoozed_until = $2 WHERE id = $1")
        .bind(occurrence.id)
        .bind(until)
        .execute(db)
        .await
        .expect("snooze");
}

/// Sure's `set_cash`: splits `amount` evenly across the family's depository accounts.
pub async fn set_cash(db: &Db, family_id: Uuid, amount: Decimal) {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM accounts WHERE family_id = $1 AND accountable_type = 'Depository'",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .expect("count depositories");
    let each = amount / Decimal::from(count);
    sqlx::query(
        "UPDATE accounts SET balance = $2 WHERE family_id = $1 AND accountable_type = 'Depository'",
    )
    .bind(family_id)
    .bind(each)
    .execute(db)
    .await
    .expect("set cash");
}

/// Adds a depository account to the family, optionally excluded from reports.
pub async fn add_depository(
    db: &Db,
    family_id: Uuid,
    name: &str,
    balance: Decimal,
    currency: &str,
    exclude_from_reports: bool,
) -> Uuid {
    let now = Utc::now().naive_utc();
    let depository_id = Uuid::new_v4();
    sqlx::query("INSERT INTO depositories (id, created_at, updated_at) VALUES ($1, $2, $2)")
        .bind(depository_id)
        .bind(now)
        .execute(db)
        .await
        .expect("depository insert");
    let account_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO accounts \
           (id, family_id, name, balance, currency, accountable_type, accountable_id, status, \
            exclude_from_reports, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Depository', $6, 'active', $7, $8, $8)",
    )
    .bind(account_id)
    .bind(family_id)
    .bind(name)
    .bind(balance)
    .bind(currency)
    .bind(depository_id)
    .bind(exclude_from_reports)
    .bind(now)
    .execute(db)
    .await
    .expect("account insert");
    account_id
}

/// The family's depository account of a fixture label.
pub fn account(name: &str) -> Uuid {
    label(name)
}

/// Keeps the rule-frequency enum import used by callers that build rules by hand.
pub fn monthly_rule(day: i32) -> RecurrenceRule {
    RecurrenceRule {
        frequency: Frequency::Monthly,
        interval: 1,
        day_of_month: Some(day),
        weekday: None,
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    }
}

/// Re-exported so test files can name the open status without importing kernel models.
pub const SCHEDULED: &str = "scheduled";
