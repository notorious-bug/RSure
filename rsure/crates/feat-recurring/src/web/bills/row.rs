//! One row of the bills pages: an occurrence with what its row, drawer and totals read from its
//! series. Sure's views call these facts on the occurrence (`effective_due_on`, `derived_state`,
//! `overdue?`, `remaining_amount`, ...); here they are computed once per row and passed on.

use chrono::NaiveDate;
use kernel::models::{
    AmountStrategy, BillType, OccurrenceStatus, RecurrenceRule, RecurringOccurrence,
    RecurringPriceChange, RecurringStatus, RecurringTransaction,
};
use rust_decimal::Decimal;

use crate::engine::occurrence::{self, DerivedState};
use crate::engine::series;

/// An occurrence and the facts of its series that the bills pages show.
#[derive(Debug, Clone)]
pub struct Row {
    pub occurrence: RecurringOccurrence,
    pub series: RecurringTransaction,
    /// The merchant's name, the fallback for a series with no typed name.
    pub merchant_name: Option<String>,
    /// The account the bill is paid from, by name.
    pub account_name: Option<String>,
    pub rules: Vec<RecurrenceRule>,
    pub price_changes: Vec<RecurringPriceChange>,
    /// `resolved_expected_amount`: what the occurrence expects to cost.
    pub expected: Decimal,
    /// `cached_confirmed_allocated`: what confirmed payments already cover.
    pub confirmed: Decimal,
    /// The settled cycles of the series (`installment_progress` numerator).
    pub paid_count: i64,
    /// `expected` in the family currency; `None` when no rate exists (unconvertible).
    pub converted_expected: Option<Decimal>,
    /// `remaining` in the family currency, when a rate exists.
    pub converted_remaining: Option<Decimal>,
    /// `confirmed` in the family currency, when a rate exists.
    pub converted_paid: Option<Decimal>,
}

impl Row {
    /// `effective_due_on`: the snoozed date when a snooze moved it past the due date.
    pub fn effective_due_on(&self) -> NaiveDate {
        occurrence::effective_due_on(self.occurrence.due_on, self.occurrence.snoozed_until)
    }

    /// `derived_state` of the occurrence, regardless of the series' status.
    pub fn derived_state(&self, today: NaiveDate) -> DerivedState {
        occurrence::derived_state(
            self.occurrence.status,
            self.occurrence.due_on,
            self.occurrence.snoozed_until,
            self.series.notify_days_before,
            self.series.overdue_grace_days,
            today,
        )
    }

    /// `series.active?`.
    pub fn series_active(&self) -> bool {
        self.series.status == RecurringStatus::Active
    }

    /// `scheduled?`: the occurrence is still open.
    pub fn scheduled(&self) -> bool {
        self.occurrence.status == OccurrenceStatus::Scheduled
    }

    /// `paid?`.
    pub fn paid(&self) -> bool {
        self.occurrence.status == OccurrenceStatus::Paid
    }

    /// `overdue?`: overdue, and the series is active.
    pub fn overdue(&self, today: NaiveDate) -> bool {
        occurrence::is_overdue(self.series_active(), self.derived_state(today))
    }

    /// `due?`: due now, and the series is active.
    pub fn due(&self, today: NaiveDate) -> bool {
        occurrence::is_due(self.series_active(), self.derived_state(today))
    }

    /// `partially_paid?`.
    pub fn partially_paid(&self) -> bool {
        occurrence::partially_paid(self.scheduled(), self.confirmed, self.expected)
    }

    /// `remaining_amount`.
    pub fn remaining(&self) -> Decimal {
        occurrence::remaining_amount(self.expected, self.confirmed)
    }

    /// `series.typed_bill?`: the plain kind most rows are.
    pub fn typed_bill(&self) -> bool {
        self.series.bill_type == BillType::Bill
    }

    /// `series.typed_income?`.
    pub fn typed_income(&self) -> bool {
        self.series.bill_type == BillType::Income
    }

    /// `series.transfer?`: a debt payment to another account.
    pub fn transfer(&self) -> bool {
        series::is_transfer(&self.series)
    }

    /// `series.autopay?`.
    pub fn autopay(&self) -> bool {
        self.series.autopay
    }

    /// `series.display_name`: the typed name, else the merchant's.
    pub fn display_name(&self) -> String {
        series::display_name(&self.series, self.merchant_name.as_deref())
            .unwrap_or_default()
            .to_string()
    }

    /// `amount_fixed?`: a fixed strategy, not an average or the last payment.
    pub fn amount_fixed(&self) -> bool {
        self.series.amount_strategy == AmountStrategy::Fixed
    }

    /// `series.installment_progress`, `(done, total)` when the plan has a count.
    pub fn installment_progress(&self) -> Option<(i64, i32)> {
        series::installment_progress(&self.series, self.paid_count)
    }
}
