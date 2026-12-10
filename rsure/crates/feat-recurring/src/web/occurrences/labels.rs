//! The labels the occurrence drawer shows, ported from Sure's `BillsHelper`: `bills_upcoming_date`,
//! `occurrence_due_label` and `bills_match_reasons`. They are private to the drawer for now; the
//! bills pages that need the same wording should move them into one shared module.

use chrono::{Datelike, NaiveDate};
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{
    OccurrenceStatus, RecurringOccurrence, RecurringStatus, RecurringTransaction,
};
use kernel::money::Money;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::engine::occurrence;

/// `bills_upcoming_date`: the short date, with the year once it is not this year.
fn upcoming_date(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() == today.year() {
        l_date(date, "short")
    } else {
        l_date(date, "short_with_year")
    }
}

/// `occurrence_due_label`: the line under the bill's name in the drawer.
pub fn due_label(
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
    today: NaiveDate,
    overdue: bool,
) -> String {
    let due = occurrence::effective_due_on(occurrence.due_on, occurrence.snoozed_until);
    let days = (due - today).num_days();
    let date = upcoming_date(due, today);

    if occurrence.status != OccurrenceStatus::Scheduled {
        return t_with("bills.due_label.settled", &[("date", &date)]);
    }
    if series.status != RecurringStatus::Active {
        return format!(
            "{} · {}",
            t(&format!(
                "recurring_transactions.status.{}",
                series.status.as_str()
            )),
            t_with("bills.due_label.due_since", &[("date", &date)])
        );
    }
    if let Some(snoozed) = occurrence.snoozed_until
        && snoozed > occurrence.due_on
        && days > 0
    {
        t_with("bills.due_label.snoozed", &[("date", &date)])
    } else if overdue {
        let count = days.abs();
        t_with(
            "bills.due_label.overdue",
            &[("count", &count), ("date", &date)],
        )
    } else if days == 0 {
        t("bills.due_label.today")
    } else if days < 0 {
        t_with("bills.due_label.due_since", &[("date", &date)])
    } else {
        t_with(
            "bills.due_label.upcoming",
            &[("count", &days), ("date", &date)],
        )
    }
}

/// `bills_match_reasons`: why a payment matched, as the pills the drawer shows. `signals` is the
/// JSON the allocation stores (`match_signals`).
pub fn match_reasons(
    signals: &Value,
    currency: &str,
    expected: Option<Decimal>,
    actual: Option<Decimal>,
    due_on: Option<NaiveDate>,
    paid_on: Option<NaiveDate>,
) -> Vec<String> {
    let has = |key: &str| signals.get(key).is_some_and(|value| !value.is_null());
    let mut reasons = Vec::new();

    if has("merchant") {
        reasons.push(t("bills.match.same_merchant"));
    }
    if has("name") {
        reasons.push(t("bills.match.name_matches"));
    }
    if has("transfer") {
        reasons.push(t("bills.match.same_transfer"));
    }
    if let Some(reference) = signals.get("reference").and_then(Value::as_str) {
        reasons.push(t_with(
            "bills.match.reference",
            &[("reference", &reference)],
        ));
    }

    if let (true, Some(expected), Some(actual)) = (has("amount"), expected, actual) {
        let difference = (actual - expected).abs();
        reasons.push(if difference < Decimal::new(1, 2) {
            t("bills.match.exact_amount")
        } else {
            t_with(
                "bills.match.amount_off",
                &[("amount", &Money::new(difference, currency).format())],
            )
        });
    }

    if let (true, Some(due), Some(paid)) = (has("date"), due_on, paid_on) {
        let days = (paid - due).num_days();
        reasons.push(if days == 0 {
            t("bills.match.due_date")
        } else if days < 0 {
            t_with("bills.match.days_before", &[("count", &-days)])
        } else {
            t_with("bills.match.days_after", &[("count", &days)])
        });
    }

    reasons
}

/// `overdue?` for a drawer: the derived state counts only for an active series.
pub fn is_overdue(
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
    today: NaiveDate,
) -> bool {
    let state = occurrence::derived_state(
        occurrence.status,
        occurrence.due_on,
        occurrence.snoozed_until,
        series.notify_days_before,
        series.overdue_grace_days,
        today,
    );
    occurrence::is_overdue(series.status == RecurringStatus::Active, state)
}
