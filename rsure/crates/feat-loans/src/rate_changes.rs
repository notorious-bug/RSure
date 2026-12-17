//! Sure's rate-change form on `Loan` (`app/models/loan.rb`): the rows a form submits, the schedule
//! they make with the one stored in the database (the snapshot reconciliation), the validations that
//! run on them, and the one-rate update a provider writes (`variable_rate_update_for`).
//!
//! [`RateChangeForm`] holds what Sure keeps on the record between an assignment and a save. Reads
//! take `&self`; only validation applies the reconciliation to the loan's schedule, once per
//! submission, as Sure's `before_validation` does.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::round;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::loan::{
    Loan, LoanAttribute, LoanError, LoanErrorKind, MAX_INTEREST_RATE, parse_rate_schedule,
};
use crate::store;

/// One rate-change row as the form submits it: an effective date and a rate, both as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateRow {
    pub effective_date: String,
    pub rate: String,
}

impl RateRow {
    pub fn new(effective_date: &str, rate: &str) -> Self {
        Self {
            effective_date: effective_date.to_string(),
            rate: rate.to_string(),
        }
    }
}

/// A loan with its rate-change form state: the rows assigned, the snapshot the form rendered from,
/// and the schedule the database held when the loan was loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct RateChangeForm {
    loan: Loan,
    /// `variable_rate_schedule_in_database`: the column as loaded.
    stored_schedule: Value,
    /// `invalid_rate_changes`: submitted rows that could not be parsed, kept so the form can show
    /// them again.
    invalid: Vec<RateRow>,
    /// `@submitted_rate_changes`: the parsed rows by effective date. `None` until rows are assigned.
    submitted: Option<BTreeMap<String, String>>,
    /// `@rate_schedule_snapshot`: the schedule the form rendered, as JSON text.
    snapshot: Option<String>,
    /// Whether the reconciliation has already been written to the loan's schedule.
    applied: bool,
}

/// The submitted rows applied to the stored schedule. When the snapshot is malformed the schedule is
/// the stored one, and `valid` is false.
struct Reconciliation {
    valid: bool,
    schedule: BTreeMap<String, String>,
}

impl RateChangeForm {
    /// A form over a loan as loaded from the database.
    pub fn new(loan: Loan) -> Self {
        let stored_schedule = loan.variable_rate_schedule.clone();
        Self {
            loan,
            stored_schedule,
            invalid: Vec::new(),
            submitted: None,
            snapshot: None,
            applied: false,
        }
    }

    pub fn loan(&self) -> &Loan {
        &self.loan
    }

    pub fn loan_mut(&mut self) -> &mut Loan {
        &mut self.loan
    }

    pub fn invalid_rate_changes(&self) -> &[RateRow] {
        &self.invalid
    }

    /// `rate_schedule_snapshot`: the stored schedule as JSON text, for the form to keep and send back.
    pub fn rate_schedule_snapshot(&self) -> String {
        if self.stored_schedule.is_null() {
            return "{}".to_string();
        }
        self.stored_schedule.to_string()
    }

    /// `rate_schedule_snapshot=`.
    pub fn set_rate_schedule_snapshot(&mut self, snapshot: &str) {
        self.snapshot = Some(snapshot.to_string());
        self.applied = false;
    }

    /// `rate_changes=`. Rows keyed by effective date, so a date entered twice keeps the later rate.
    /// Rows with neither field are skipped; rows with one field missing, an unparseable date, or a
    /// rate outside `0..=MAX_INTEREST_RATE` are kept in `invalid_rate_changes`. The schedule becomes
    /// the parsed rows.
    pub fn set_rate_changes(&mut self, rows: &[RateRow]) {
        let mut invalid = Vec::new();
        let mut parsed = BTreeMap::new();
        for row in rows {
            let date = present(&row.effective_date);
            let rate = present(&row.rate);
            if date.is_none() && rate.is_none() {
                continue;
            }
            match parse_row(date, rate) {
                Some((date, rate)) => {
                    parsed.insert(date, rate);
                }
                None => invalid.push(RateRow {
                    effective_date: date.unwrap_or_default().to_string(),
                    rate: rate.unwrap_or_default().to_string(),
                }),
            }
        }
        self.invalid = invalid;
        self.loan.variable_rate_schedule = schedule_value(&parsed);
        self.submitted = Some(parsed);
        self.applied = false;
    }

    /// `rate_change_rows`: the schedule as the form renders it, then the invalid rows. Reads assign
    /// nothing; while a reconciliation is pending it is what the rows show.
    pub fn rate_change_rows(&self) -> Vec<RateRow> {
        let schedule = match self.reconciliation() {
            Some(reconciliation) if !self.applied => schedule_value(&reconciliation.schedule),
            _ => self.loan.variable_rate_schedule.clone(),
        };
        let mut rows: Vec<RateRow> = parse_rate_schedule(&schedule)
            .into_iter()
            .map(|(date, rate)| RateRow {
                effective_date: date.to_string(),
                rate: format_rate(rate),
            })
            .collect();
        rows.extend(self.invalid.iter().cloned());
        rows
    }

    /// `valid?`: applies the reconciliation once, then runs the loan's validations and the
    /// rate-change rules. Sure's error list is rebuilt here on every call rather than stored.
    pub fn validate(&mut self, today: NaiveDate) -> Vec<LoanError> {
        self.apply_reconciliation();
        let mut errors = self.loan.validate(today);
        if !self.invalid.is_empty() {
            errors.push(LoanError::new(
                LoanAttribute::Base,
                LoanErrorKind::InvalidRateChange,
            ));
        }
        if self.rate_changes_precede_origination() {
            errors.push(LoanError::new(
                LoanAttribute::Base,
                LoanErrorKind::RateChangeBeforeOrigination,
            ));
        }
        if self
            .reconciliation()
            .is_some_and(|reconciliation| !reconciliation.valid)
        {
            errors.push(LoanError::new(
                LoanAttribute::Base,
                LoanErrorKind::InvalidRateScheduleSnapshot,
            ));
        }
        errors
    }

    /// `changed_for_autosave?`: whether a save of the loan would write anything, or the form has
    /// something to report.
    pub fn changed_for_autosave(&self) -> bool {
        self.loan.variable_rate_schedule != self.stored_schedule
            || !self.invalid.is_empty()
            || self.rate_changes_precede_origination()
            || (self.submitted.is_some()
                && self
                    .snapshot
                    .as_deref()
                    .is_some_and(|snapshot| !snapshot.trim().is_empty()))
    }

    /// `save`: writes the schedule when validation passes, and returns whether it did. A refused save
    /// writes nothing and keeps the pending rows for the form to show again.
    pub async fn save(&mut self, db: &Db, today: NaiveDate) -> sqlx::Result<bool> {
        if !self.validate(today).is_empty() {
            return Ok(false);
        }
        store::save_rate_schedule(db, self.loan.id, &self.loan.variable_rate_schedule).await?;
        self.stored_schedule = self.loan.variable_rate_schedule.clone();
        self.snapshot = None;
        self.submitted = None;
        self.applied = false;
        Ok(true)
    }

    /// `merge_submitted_rate_changes`: writes the reconciled schedule to the loan, once per
    /// submission.
    fn apply_reconciliation(&mut self) {
        if self.applied {
            return;
        }
        let Some(reconciliation) = self.reconciliation() else {
            return;
        };
        self.loan.variable_rate_schedule = schedule_value(&reconciliation.schedule);
        self.applied = true;
    }

    /// `rate_schedule_reconciliation`: the submitted rows applied to the stored schedule. `None`
    /// without both a submission and a snapshot.
    fn reconciliation(&self) -> Option<Reconciliation> {
        let submitted = self.submitted.as_ref()?;
        let snapshot = self.snapshot.as_deref()?;
        let stored = schedule_map(&self.stored_schedule);
        Some(match serde_json::from_str::<Value>(snapshot) {
            Ok(Value::Object(baseline)) => {
                let baseline = schedule_map(&Value::Object(baseline));
                Reconciliation {
                    valid: true,
                    schedule: merge_rate_schedule(submitted, &baseline, &stored),
                }
            }
            _ => Reconciliation {
                valid: false,
                schedule: stored,
            },
        })
    }

    /// `rate_changes_must_not_precede_origination`.
    fn rate_changes_precede_origination(&self) -> bool {
        if !self.loan.is_variable_rate_type() {
            return false;
        }
        let rates = self.loan.variable_rates();
        if rates.is_empty() {
            return false;
        }
        let Some(origination) = self.loan.origination_date() else {
            return false;
        };
        rates.iter().any(|(date, _)| *date < origination)
    }
}

/// Sure's `Loan#variable_rate_update_for`: the write a provider makes for a rate it reports on
/// `as_of`, or `None` when there is nothing to write.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RateUpdate {
    /// The base rate, set only on a first sighting.
    pub interest_rate: Option<Decimal>,
    /// The schedule with the change dated `as_of`.
    pub variable_rate_schedule: Option<Value>,
}

impl Loan {
    /// What a provider should write when it reports this variable loan's rate on `as_of`. Writes
    /// nothing itself.
    ///
    /// `reported_rate` is the text of the reported value, as Sure reads it with `BigDecimal(value.to_s)`:
    /// `None` is nil, and text that is not a finite number is ignored. A rate outside
    /// `0..=MAX_INTEREST_RATE` is checked before the rounding to three places, so a reading just
    /// outside the bound is not carried onto it.
    pub fn variable_rate_update_for(
        &self,
        reported_rate: Option<&str>,
        as_of: NaiveDate,
    ) -> Option<RateUpdate> {
        let reported = reported_rate?;
        if !self.is_variable_rate_type() {
            return None;
        }
        let rate = parse_decimal(reported).filter(|rate| in_form_bounds(*rate))?;
        let rate = round(rate, 3);

        if self.interest_rate.is_none() {
            return Some(RateUpdate {
                interest_rate: Some(rate),
                ..RateUpdate::default()
            });
        }
        if self.current_variable_rate(as_of) == Some(rate) {
            return None;
        }
        let mut schedule = schedule_map(&self.variable_rate_schedule);
        schedule.insert(as_of.to_string(), format_rate(rate));
        Some(RateUpdate {
            variable_rate_schedule: Some(schedule_value(&schedule)),
            ..RateUpdate::default()
        })
    }
}

/// The form's `min="0" max="100"` contract for a rate.
fn in_form_bounds(rate: Decimal) -> bool {
    rate >= Decimal::ZERO && rate <= Decimal::from(MAX_INTEREST_RATE)
}

/// `text` unless it is blank, as Rails' `presence`.
fn present(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}

/// A row's `(date, rate)` as the schedule stores them, or `None` when either part is missing, the
/// date is not `YYYY-MM-DD`, or the rate is not a number within the form's bounds.
fn parse_row(date: Option<&str>, rate: Option<&str>) -> Option<(String, String)> {
    let (date, rate) = (date?, rate?);
    let rate = parse_decimal(rate).filter(|rate| in_form_bounds(*rate))?;
    if date.len() != 10 {
        return None;
    }
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    Some((date.to_string(), format_rate(rate)))
}

/// Ruby's `BigDecimal(text)` for the rate text the form and providers send: plain or exponent
/// notation, finite only.
fn parse_decimal(text: &str) -> Option<Decimal> {
    text.parse::<Decimal>()
        .ok()
        .or_else(|| Decimal::from_scientific(text).ok())
}

/// Ruby's `BigDecimal#to_s("F")`: plain notation with at least one decimal place.
fn format_rate(rate: Decimal) -> String {
    let text = rate.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// A schedule column as `date => rate text`. Values that are not strings are read as their JSON text.
fn schedule_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|rows| {
            rows.iter()
                .map(|(date, rate)| {
                    let text = match rate {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (date.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn schedule_value(schedule: &BTreeMap<String, String>) -> Value {
    Value::Object(
        schedule
            .iter()
            .map(|(date, rate)| (date.clone(), Value::String(rate.clone())))
            .collect(),
    )
}

/// Sure's `merge_rate_schedule`: applies the submitter's edits to the current schedule, given the
/// baseline they saw. A row equal to its baseline rate does not overwrite the current value. A
/// baseline date left out of the submission is removed only while the current rate there still
/// equals the baseline rate. Any other submitted row wins.
fn merge_rate_schedule(
    submitted: &BTreeMap<String, String>,
    baseline: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let removed: Vec<&str> = baseline
        .iter()
        .filter(|(date, _)| !submitted.contains_key(date.as_str()))
        .filter(|(date, rate)| {
            current
                .get(date.as_str())
                .is_some_and(|current_rate| same_rate(current_rate, rate))
        })
        .map(|(date, _)| date.as_str())
        .collect();

    let mut merged = current.clone();
    for date in removed {
        merged.remove(date);
    }
    for (date, rate) in submitted {
        let unchanged = baseline
            .get(date.as_str())
            .is_some_and(|base| same_rate(base, rate));
        if !unchanged {
            merged.insert(date.clone(), rate.clone());
        }
    }
    merged
}

/// Compares rates by value, so "6", "6.0" and "0.6e1" are the same rate. Text that is not a number
/// compares as text.
fn same_rate(left: &str, right: &str) -> bool {
    match (parse_decimal(left), parse_decimal(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}
