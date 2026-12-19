//! WS-23a: Sure's `RecurringTransaction::DeclaredBill` (app/models/recurring_transaction/declared_bill.rb).
//!
//! The one declared-bill build path, shared by the add-bill form and the assistant so they cannot
//! drift on the rules that matter: the account must belong to the family, and the amount carries
//! the sign convention (income is stored negative).
//!
//! Single user: Sure's `Account.writable_by(user)` is reduced to "belongs to the family", since
//! there is no other member whose access could differ.

use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use kernel::db::Db;
use kernel::models::{
    Account, BillType, EndMode, Family, RecurrenceRule as Row, RecurringStatus,
    RecurringTransaction, WeekendAdjust,
};
use kernel::money::{Currency, round};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sqlx::{PgConnection, Postgres, Transaction};
use thiserror::Error;
use uuid::Uuid;

use super::frequency_preset::{ApplyEnv, ApplyError, Cadence, PresetInput, apply};
use super::occurrence_generator::{Clock, GenerateError, after_create};
use super::recurrence_rule::RecurrenceRule;

/// `numeric(19,4)`: the scale of `recurring_transactions.amount`.
const AMOUNT_SCALE: u32 = 4;

/// The form's values, as text, the way the controller receives them.
#[derive(Debug, Clone, Default)]
pub struct BillAttrs {
    pub name: Option<String>,
    pub amount: Option<String>,
    pub account_id: Option<String>,
    pub category_id: Option<String>,
    pub currency: Option<String>,
    /// ISO-8601 (`YYYY-MM-DD`), the form's date format.
    pub first_due_on: Option<String>,
    pub is_income: Option<String>,
    pub autopay: Option<String>,
    pub payment_url: Option<String>,
    pub notes: Option<String>,
    pub bank_reference: Option<String>,
    pub reference_only: Option<String>,
    pub frequency_preset: Option<String>,
    pub frequency_interval: Option<String>,
    pub frequency_interval_unit: Option<String>,
}

/// The validation errors of a build, in the order Sure reports them. `translation_key` is the
/// Sure key whose text the page shows.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BillError {
    #[error("the chosen account is not one of this family's accounts")]
    AccountInvalid,
    #[error("the chosen category is not a valid category id")]
    CategoryInvalid,
    #[error("the amount is not a number")]
    AmountInvalid,
    #[error("the amount has more decimal places than the column keeps")]
    AmountTooPrecise,
    #[error("the due date is required")]
    DueDateRequired,
    #[error("this bill already exists")]
    AlreadyExists,
    /// A refusal of the frequency picker (Sure's `FrequencyPreset.apply`).
    #[error("{0}")]
    Frequency(#[from] ApplyError),
}

impl BillError {
    /// Sure's `recurring_transactions.create.*` key, where one exists.
    pub fn translation_key(&self) -> Option<&'static str> {
        match self {
            Self::AccountInvalid => Some("recurring_transactions.create.account_invalid"),
            Self::CategoryInvalid => Some("recurring_transactions.create.category_invalid"),
            Self::AmountInvalid => Some("recurring_transactions.create.amount_invalid"),
            Self::AmountTooPrecise => Some("recurring_transactions.create.amount_too_precise"),
            Self::DueDateRequired => Some("recurring_transactions.create.due_date_required"),
            Self::AlreadyExists => Some("recurring_transactions.create.already_exists"),
            Self::Frequency(_) => None,
        }
    }
}

/// A bill built from the form, not yet saved. Its `errors` say whether it may be saved.
#[derive(Debug, Clone)]
pub struct DeclaredBill {
    pub row: RecurringTransaction,
    pub rules: Vec<RecurrenceRule>,
    pub errors: Vec<BillError>,
}

impl DeclaredBill {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

#[derive(Debug, Error)]
pub enum SaveError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Generate(#[from] GenerateError),
}

/// Sure's `DeclaredBill#build`.
pub async fn build(
    db: &Db,
    family: &Family,
    attrs: &BillAttrs,
    clock: Clock,
) -> Result<DeclaredBill, sqlx::Error> {
    let account = match parse_uuid(attrs.account_id.as_deref()) {
        Some(account_id) => {
            sqlx::query_as::<_, Account>("SELECT * FROM accounts WHERE family_id = $1 AND id = $2")
                .bind(family.id)
                .bind(account_id)
                .fetch_optional(db)
                .await?
        }
        None => None,
    };
    let due = attrs
        .first_due_on
        .as_deref()
        .and_then(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok());
    let is_income = cast_bool(attrs.is_income.as_deref()).unwrap_or(false);

    // Zero is refused outright: such a bill's cycles could never close.
    let amount = parse_amount(attrs.amount.as_deref())
        .filter(|amount| !amount.is_zero())
        .map(|amount| if is_income { -amount } else { amount });

    let family_currency = family.currency.clone().unwrap_or_else(|| "USD".to_string());
    let currency = chosen_currency(attrs.currency.as_deref())
        .or_else(|| account.as_ref().and_then(|a| a.currency.clone()))
        .unwrap_or(family_currency);

    let mut hints = Map::new();
    if !is_income {
        if let Some(reference) = attrs.bank_reference.as_deref().map(squish)
            && !reference.is_empty()
        {
            hints.insert("bank_reference".to_string(), Value::String(reference));
        }
        if cast_bool(attrs.reference_only.as_deref()) == Some(true) {
            hints.insert("reference_only".to_string(), Value::Bool(true));
        }
    }

    let row = RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: account.as_ref().map(|a| a.id),
        amount: Decimal::ZERO,
        amount_strategy: kernel::models::AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::new(75, 1),
        anchor_date: None,
        autopay: cast_bool(attrs.autopay.as_deref()).unwrap_or(false),
        bill_type: if is_income {
            BillType::Income
        } else {
            BillType::Bill
        },
        cancelled_on: None,
        // A paycheck is not spend, so it carries no category.
        category_id: if is_income {
            None
        } else {
            parse_uuid(attrs.category_id.as_deref())
        },
        created_at: clock.now,
        currency,
        declared_on: None,
        dedup_scope: String::new(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: 1,
        family_id: family.id,
        holiday_calendar: None,
        last_occurrence_date: clock.today,
        manual: true,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: Value::Object(hints),
        merchant_id: None,
        name: attrs.name.clone(),
        next_expected_date: clock.today,
        notes: attrs.notes.clone(),
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: attrs.payment_url.clone(),
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: clock.now,
        weekend_adjust: WeekendAdjust::None,
    };
    let mut bill = DeclaredBill {
        row,
        rules: Vec::new(),
        errors: Vec::new(),
    };

    // A chosen account that does not resolve is said out loud, not silently dropped.
    if attrs
        .account_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty())
        && account.is_none()
    {
        bill.errors.push(BillError::AccountInvalid);
        return Ok(bill);
    }
    // A malformed category id would save as an uncategorised bill.
    if !is_income
        && attrs
            .category_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        && bill.row.category_id.is_none()
    {
        bill.errors.push(BillError::CategoryInvalid);
        return Ok(bill);
    }
    let Some(amount) = amount else {
        bill.errors.push(BillError::AmountInvalid);
        return Ok(bill);
    };
    if !storable_amount(amount) {
        bill.errors.push(BillError::AmountTooPrecise);
        return Ok(bill);
    }
    let Some(due) = due else {
        bill.errors.push(BillError::DueDateRequired);
        return Ok(bill);
    };

    bill.row.amount = round(amount, AMOUNT_SCALE);
    bill.row.expected_day_of_month = due.day() as i32;
    bill.row.anchor_date = Some(due);
    bill.row.last_occurrence_date = due;
    bill.row.next_expected_date = due;

    let due_text = due.format("%Y-%m-%d").to_string();
    let mut cadence = Cadence::from_row(&bill.row, &[]);
    let env = ApplyEnv {
        next_due_date: due,
        is_settled: &|_| false,
    };
    let input = PresetInput {
        preset: attrs.frequency_preset.as_deref().unwrap_or(""),
        day_of_month: Some(due.day() as i32),
        second_day_of_month: None,
        weekday: Some(due.weekday().num_days_from_sunday() as i32),
        month_of_year: Some(due.month() as i32),
        interval: attrs.frequency_interval.as_deref(),
        interval_unit: attrs.frequency_interval_unit.as_deref(),
        once_on: Some(due_text.as_str()),
    };
    if let Err(error) = apply(&mut cadence, None, &input, &env) {
        bill.errors.push(BillError::Frequency(error));
    }
    write_cadence(&cadence, &mut bill.row);
    bill.rules = cadence.rules;
    Ok(bill)
}

/// Sure's `DeclaredBill.save`: inserts the bill, its rules, and generates its first occurrences
/// (the series model's create callback). Returns false, with the error recorded, when the bill
/// duplicates an existing one.
pub async fn save(db: &Db, bill: &mut DeclaredBill, clock: Clock) -> Result<bool, SaveError> {
    let tx = db.begin().await?;
    save_under(db, tx, bill, clock).await
}

/// `save` for a caller that already holds a transaction-scoped lock (the entry lock the covering
/// check runs under). The inserts run in `tx`, so the lock covers them until the commit; a refusal
/// drops `tx`, which releases the lock.
pub async fn save_under(
    db: &Db,
    mut tx: Transaction<'_, Postgres>,
    bill: &mut DeclaredBill,
    clock: Clock,
) -> Result<bool, SaveError> {
    if bill.row.dedup_scope.is_empty() {
        bill.row.dedup_scope = plain_decimal(bill.row.amount);
    }

    // Every dedup index is keyed on account_id, and NULLs are distinct, so a bill without an
    // account collides with nothing. The check lives here.
    if bill.row.account_id.is_none() && account_less_duplicate(db, &bill.row).await? {
        bill.errors.push(BillError::AlreadyExists);
        return Ok(false);
    }

    let rule_rows: Vec<Row> = bill
        .rules
        .iter()
        .map(|rule| rule.to_row(Uuid::new_v4(), bill.row.id, clock.now))
        .collect();

    super::series_create::record_declaration_day(&mut bill.row, clock);
    match insert_series(&mut tx, &bill.row).await {
        Ok(()) => {}
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            tx.rollback().await?;
            bill.errors.push(BillError::AlreadyExists);
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    }
    insert_rules(&mut tx, &rule_rows).await?;
    tx.commit().await?;

    super::series_create::reconstruct_history_on_declaration(db, &bill.row, clock).await;
    let mut conn = db.acquire().await?;
    after_create(&mut conn, &bill.row, &rule_rows, clock).await?;
    Ok(true)
}

/// Inserts every column of a series row. Shared with the series model until it owns creation.
pub async fn insert_series(
    conn: &mut PgConnection,
    row: &RecurringTransaction,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO recurring_transactions (\
            id, account_id, amount, amount_strategy, amount_tolerance_pct, anchor_date, autopay, \
            bill_type, cancelled_on, category_id, created_at, currency, dedup_scope, \
            destination_account_id, end_after_count, end_mode, end_on, expected_amount_avg, \
            expected_amount_max, expected_amount_min, expected_day_of_month, family_id, \
            holiday_calendar, last_occurrence_date, manual, match_days_early, match_days_late, \
            matcher_hints, merchant_id, name, next_expected_date, notes, notify_days_before, \
            occurrence_count, overdue_grace_days, payment_url, renews_on, replaced_by_id, status, \
            trial_ends_on, upcoming_window_days, updated_at, weekend_adjust, declared_on) \
         VALUES (\
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, \
            $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34, $35, $36, \
            $37, $38, $39, $40, $41, $42, $43, $44)",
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
    .bind(row.created_at)
    .bind(&row.currency)
    .bind(&row.dedup_scope)
    .bind(row.destination_account_id)
    .bind(row.end_after_count)
    .bind(row.end_mode)
    .bind(row.end_on)
    .bind(row.expected_amount_avg)
    .bind(row.expected_amount_max)
    .bind(row.expected_amount_min)
    .bind(row.expected_day_of_month)
    .bind(row.family_id)
    .bind(&row.holiday_calendar)
    .bind(row.last_occurrence_date)
    .bind(row.manual)
    .bind(row.match_days_early)
    .bind(row.match_days_late)
    .bind(&row.matcher_hints)
    .bind(row.merchant_id)
    .bind(&row.name)
    .bind(row.next_expected_date)
    .bind(&row.notes)
    .bind(row.notify_days_before)
    .bind(row.occurrence_count)
    .bind(row.overdue_grace_days)
    .bind(&row.payment_url)
    .bind(row.renews_on)
    .bind(row.replaced_by_id)
    .bind(row.status)
    .bind(row.trial_ends_on)
    .bind(row.upcoming_window_days)
    .bind(row.updated_at)
    .bind(row.weekend_adjust)
    .bind(row.declared_on)
    .execute(conn)
    .await?;
    Ok(())
}

/// Inserts recurrence rule rows. Each row already carries its series id and timestamps.
pub async fn insert_rules(conn: &mut PgConnection, rules: &[Row]) -> Result<(), sqlx::Error> {
    for rule in rules {
        sqlx::query(
            "INSERT INTO recurrence_rules (\
                id, created_at, day_of_month, frequency, \"interval\", month_of_year, \"position\", \
                recurring_transaction_id, updated_at, weekday, weekday_ordinal) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(rule.id)
        .bind(rule.created_at)
        .bind(rule.day_of_month)
        .bind(rule.frequency)
        .bind(rule.interval)
        .bind(rule.month_of_year)
        .bind(rule.position)
        .bind(rule.recurring_transaction_id)
        .bind(rule.updated_at)
        .bind(rule.weekday)
        .bind(rule.weekday_ordinal)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Sure's `account_less_duplicate?`: mirrors the dedup identity minus the account, which is absent
/// by definition. A merchant-keyed row matches on merchant, a name-keyed row on name.
async fn account_less_duplicate(db: &Db, row: &RecurringTransaction) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_transactions \
           WHERE family_id = $1 AND account_id IS NULL AND currency = $2 AND dedup_scope = $3 \
             AND destination_account_id IS NOT DISTINCT FROM $4 AND id <> $5 \
             AND ((($6::uuid IS NOT NULL) AND merchant_id = $6) \
               OR (($6::uuid IS NULL) AND merchant_id IS NULL AND name IS NOT DISTINCT FROM $7)))",
    )
    .bind(row.family_id)
    .bind(&row.currency)
    .bind(&row.dedup_scope)
    .bind(row.destination_account_id)
    .bind(row.id)
    .bind(row.merchant_id)
    .bind(&row.name)
    .fetch_one(db)
    .await
}

/// Copies the fields the preset logic can change back onto the series row.
fn write_cadence(cadence: &Cadence, row: &mut RecurringTransaction) {
    row.anchor_date = cadence.anchor_date;
    row.last_occurrence_date = cadence.last_occurrence_date;
    row.next_expected_date = cadence.next_expected_date;
    row.expected_day_of_month = cadence.expected_day_of_month;
    row.end_mode = cadence.end_mode;
    row.end_on = cadence.end_on;
    row.end_after_count = cadence.end_after_count;
}

/// Rails' `ActiveModel::Type::Boolean#cast`: `nil` for blank, false for the false values.
fn cast_bool(value: Option<&str>) -> Option<bool> {
    let value = value?;
    if value.is_empty() {
        return None;
    }
    Some(!matches!(
        value.to_ascii_lowercase().as_str(),
        "0" | "f" | "false" | "off"
    ))
}

/// `BigDecimal(text.presence || "0").abs`, or `None` where Ruby raises: text that is not a number,
/// including `Infinity` and `NaN`.
fn parse_amount(text: Option<&str>) -> Option<Decimal> {
    let text = text
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("0");
    Decimal::from_str(text).ok().map(|amount| amount.abs())
}

/// A currency the form picked, if the app knows it.
fn chosen_currency(code: Option<&str>) -> Option<String> {
    let code = code?.trim();
    if code.is_empty() {
        return None;
    }
    Currency::find(&code.to_ascii_uppercase()).map(|currency| currency.iso_code.clone())
}

/// Sure's `storable_amount?`: no digit finer than the finest currency's places is lost by the
/// column's scale. Finer input is refused; float noise past the column is rounded on assignment.
pub(crate) fn storable_amount(amount: Decimal) -> bool {
    let finest = Currency::all()
        .map(|currency| currency.default_precision)
        .max()
        .unwrap_or(AMOUNT_SCALE);
    round(amount, finest) == round(amount, AMOUNT_SCALE)
}

/// Ruby's `to_s("F")` for a BigDecimal: plain notation with at least one decimal digit.
fn plain_decimal(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// Rails' `String#squish`: collapses runs of whitespace and strips the ends.
fn squish(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_uuid(text: Option<&str>) -> Option<Uuid> {
    text.map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| Uuid::parse_str(text).ok())
}
