//! Sure's `RecurringAllocation` model (app/models/recurring_allocation.rb): one payment, or part of
//! one, applied to one occurrence. Several allocations sum toward one obligation. The Allocator
//! that writes them is a separate port.
//!
//! Pure: validation and defaults. The family scope is a query the caller runs; the predicate for it
//! is [`is_family_bill_payment`].

use chrono::NaiveDate;
use kernel::models::{AllocationState, RecurringAllocation, RecurringStatus, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::series::{FieldError, is_outflow};

/// `validates :allocated_amount, presence, greater_than: 0`, `currency presence`, and
/// `currency_matches_occurrence`. `occurrence_currency` is `None` when the occurrence is missing.
pub fn validate_allocation(
    allocated_amount: Decimal,
    currency: &str,
    occurrence_currency: Option<&str>,
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    if allocated_amount <= Decimal::ZERO {
        errors.push(FieldError {
            field: "allocated_amount",
            kind: "greater_than",
        });
    }
    if currency.trim().is_empty() {
        errors.push(FieldError {
            field: "currency",
            kind: "blank",
        });
    }
    if let Some(occurrence) = occurrence_currency
        && currency != occurrence
    {
        errors.push(FieldError {
            field: "currency",
            kind: "must_match_occurrence",
        });
    }
    errors
}

/// `default_paid_on`: the entry's date, else today.
pub fn default_paid_on(
    paid_on: Option<NaiveDate>,
    entry_date: Option<NaiveDate>,
    today: NaiveDate,
) -> NaiveDate {
    paid_on.or(entry_date).unwrap_or(today)
}

/// `scope :confirmed`.
pub fn is_confirmed(allocation: &RecurringAllocation) -> bool {
    allocation.state == AllocationState::Confirmed
}

/// `scope :to_family_bills` for one allocation: confirmed, on an outflow series of the family that
/// has not ended. Transfers to liabilities are not spending, and an ended series is a tombstone.
pub fn is_family_bill_payment(
    allocation: &RecurringAllocation,
    series: &RecurringTransaction,
    family_id: Uuid,
) -> bool {
    is_confirmed(allocation)
        && is_outflow(series)
        && series.family_id == family_id
        && series.status != RecurringStatus::Ended
}
