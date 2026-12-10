//! The labels the occurrence drawer shows. The wording lives in `web::bills::helper` (Sure's
//! `BillsHelper`); these wrappers let the drawer ask for it with the occurrence and series it holds.

use chrono::NaiveDate;
use kernel::models::{RecurringOccurrence, RecurringTransaction};
use rust_decimal::Decimal;
use serde_json::Value;

use crate::web::bills::{helper, row::Row};

/// `occurrence_due_label`: the line under the bill's name in the drawer.
pub fn due_label(
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
    today: NaiveDate,
) -> String {
    helper::occurrence_due_label(&Row::for_occurrence(occurrence, series), today)
}

/// `bills_match_reasons`: why a payment matched, as the pills the drawer shows.
pub fn match_reasons(
    signals: &Value,
    currency: &str,
    expected: Option<Decimal>,
    actual: Option<Decimal>,
    due_on: Option<NaiveDate>,
    paid_on: Option<NaiveDate>,
) -> Vec<String> {
    helper::match_reasons(signals, currency, expected, actual, due_on, paid_on)
}

/// `overdue?` for a drawer: the derived state counts only for an active series.
pub fn is_overdue(
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
    today: NaiveDate,
) -> bool {
    Row::for_occurrence(occurrence, series).overdue(today)
}
