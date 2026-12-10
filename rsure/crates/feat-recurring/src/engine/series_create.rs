//! Sure's class-level side of `RecurringTransaction`: the lookups that decide whether an entry
//! already belongs to a series, the variance band, the transfer-day rules and the identity keys
//! that make creation idempotent.
//!
//! Pure over rows that the caller loaded. The SQL that gathers those rows (family, account and
//! status filters, `identify_patterns_for`, `cleanup_stale_for`) is the write path and is ported
//! with the Identifier and the Cleaner.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use kernel::models::{BillType, RecurringStatus, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::schedule::{Schedule, ScheduleSpec};
use super::series::{
    known_names, normalize_name, note_carries_reference, reference_effective, reference_only,
};

/// `AMOUNT_VARIANCE_RATIO`: a candidate amount may double or halve the anchor and still be the same
/// fluctuating payment.
pub const AMOUNT_VARIANCE_RATIO: i64 = 2;

/// `amount_within_variance_band?`: inside the signed band around the anchor. A zero anchor only
/// matches zero, and a sign flip never matches.
pub fn amount_within_variance_band(candidate: Decimal, anchor: Decimal, ratio: Decimal) -> bool {
    if anchor.is_zero() {
        return candidate == anchor;
    }
    let half = anchor / ratio;
    let double = anchor * ratio;
    let (low, high) = if half <= double {
        (half, double)
    } else {
        (double, half)
    };
    candidate >= low && candidate <= high
}

/// [`amount_within_variance_band`] with Sure's ratio.
pub fn amount_in_default_band(candidate: Decimal, anchor: Decimal) -> bool {
    amount_within_variance_band(candidate, anchor, Decimal::from(AMOUNT_VARIANCE_RATIO))
}

/// `variance_band`: min, max and average of the observed amounts of one payment pattern, as
/// `create_from_transaction` records them. `None` when nothing matched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VarianceBand {
    pub min: Decimal,
    pub max: Decimal,
    pub avg: Decimal,
}

/// The band `create_from_transaction` records from matching amounts. One sample is a fixed amount:
/// min, max and average all equal it.
pub fn variance_band(amounts: &[Decimal]) -> Option<VarianceBand> {
    let (&first, rest) = amounts.split_first()?;
    let (min, max) = rest.iter().fold((first, first), |(low, high), &amount| {
        (low.min(amount), high.max(amount))
    });
    let count = Decimal::from(amounts.len() as i64);
    let sum: Decimal = amounts.iter().sum();
    Some(VarianceBand {
        min,
        max,
        avg: sum / count,
    })
}

/// `bill_type: amount.negative? ? "income" : "bill"`.
pub fn bill_type_for_amount(amount: Decimal) -> BillType {
    if amount < Decimal::ZERO {
        BillType::Income
    } else {
        BillType::Bill
    }
}

/// `dedup_scope` for an amount: BigDecimal's `to_s("F")`, which keeps one decimal digit at least.
pub fn dedup_amount_key(amount: Decimal) -> String {
    let text = amount.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `calculate_next_expected_date_from_today`: the next date on the day-of-month schedule after
/// `today`, this month first. Sure's legacy shim, so a day-31 bill lands on March 31 from February.
pub fn next_expected_date_from_today(
    expected_day: i32,
    today: NaiveDate,
) -> Result<Option<NaiveDate>, super::schedule::ScheduleError> {
    day_schedule(expected_day)?.next_occurrence_from_today(today)
}

/// `calculate_next_expected_date_for`: the next date on the day-of-month schedule after `from`.
pub fn next_expected_date_after(
    from: NaiveDate,
    expected_day: i32,
) -> Result<Option<NaiveDate>, super::schedule::ScheduleError> {
    day_schedule(expected_day)?.next_occurrence_after(from)
}

fn day_schedule(expected_day: i32) -> Result<Schedule, super::schedule::ScheduleError> {
    Schedule::new(ScheduleSpec {
        expected_day_of_month: Some(expected_day),
        rules: Vec::new(),
        anchor_date: None,
        weekend_adjust: kernel::models::WeekendAdjust::None,
        end_mode: kernel::models::EndMode::Never,
        end_on: None,
        end_after_count: None,
    })
}

/// The entry a covering check is asked about, as the caller loaded it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryView<'a> {
    pub id: Uuid,
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub currency: &'a str,
    pub amount: Decimal,
    pub name: &'a str,
    pub notes: Option<&'a str>,
    /// The entry is one leg of a transfer. Identity never covers a transfer leg.
    pub is_transfer: bool,
    pub merchant_id: Option<Uuid>,
    pub merchant_name: Option<&'a str>,
}

/// `RecurringTransaction.covering(entry)`: the series an entry already belongs to, if any.
///
/// `allocated` is the series of a confirmed allocation on this entry, found by the caller's query;
/// it wins whatever the identity. `candidates` are the family's series; the function applies the
/// family, status, currency, account, destination and rejection filters that Sure applies in SQL,
/// so passing a wider set is safe.
pub fn covering<'a>(
    candidates: &'a [RecurringTransaction],
    entry: &EntryView<'_>,
    rejected: &[Uuid],
    allocated: Option<&'a RecurringTransaction>,
) -> Option<&'a RecurringTransaction> {
    if let Some(series) = allocated.filter(|series| in_scope(series, entry.family_id)) {
        return Some(series);
    }
    if entry.is_transfer {
        return None;
    }

    let names: BTreeSet<String> = [Some(entry.name), entry.merchant_name]
        .into_iter()
        .flatten()
        .filter(|name| !name.trim().is_empty())
        .map(normalize_name)
        .collect();

    let mut eligible: Vec<&RecurringTransaction> = candidates
        .iter()
        .filter(|series| {
            in_scope(series, entry.family_id)
                && series.currency == entry.currency
                && series
                    .account_id
                    .is_none_or(|account| account == entry.account_id)
                && series.destination_account_id.is_none()
                && !rejected.contains(&series.id)
        })
        .collect();
    eligible.sort_by_key(|series| series.created_at);

    eligible
        .into_iter()
        .find(|series| covers(series, entry, &names))
}

fn in_scope(series: &RecurringTransaction, family_id: Uuid) -> bool {
    series.family_id == family_id && series.status != RecurringStatus::Ended
}

/// The per-series test of [`covering`], in Sure's order.
fn covers(series: &RecurringTransaction, entry: &EntryView<'_>, names: &BTreeSet<String>) -> bool {
    let same_sign = (series.amount > Decimal::ZERO) == (entry.amount > Decimal::ZERO);

    // A reference-only bill is identified by the note alone, whatever the amount, but never across
    // signs: a refund is not its payment.
    if reference_only(series) {
        return same_sign && note_carries_reference(series, entry.notes);
    }

    // Any bill's reference in the note identifies its payment too, unless the bill is bound to a
    // different merchant than the payment's.
    let other_merchant = match (series.merchant_id, entry.merchant_id) {
        (Some(bound), Some(paid)) => bound != paid,
        _ => false,
    };
    if same_sign
        && reference_effective(series)
        && note_carries_reference(series, entry.notes)
        && !other_merchant
    {
        return true;
    }

    if !amount_in_default_band(entry.amount, series.amount) {
        return false;
    }

    match series.merchant_id {
        Some(bound) => entry.merchant_id == Some(bound),
        None => known_names(series)
            .iter()
            .any(|known| names.contains(known)),
    }
}

/// The identity a series is keyed by, as `identity_taken_by` builds it from a transaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Identity<'a> {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub amount: Decimal,
    pub currency: &'a str,
    pub merchant_id: Option<Uuid>,
    /// The entry's name, used when the transaction has no merchant.
    pub name: &'a str,
}

/// `identity_taken_by`: the row `create_from_transaction` would collide with, whatever its status.
/// Merchant when the transaction has one, else the entry's name; the amount is the dedup scope.
pub fn identity_taken_by<'a>(
    candidates: &'a [RecurringTransaction],
    identity: &Identity<'_>,
) -> Option<&'a RecurringTransaction> {
    let scope = dedup_amount_key(identity.amount);
    candidates.iter().find(|series| {
        series.family_id == identity.family_id
            && series.account_id == Some(identity.account_id)
            && series.destination_account_id.is_none()
            && series.amount == identity.amount
            && series.currency == identity.currency
            && series.dedup_scope == scope
            && match identity.merchant_id {
                Some(merchant) => series.merchant_id == Some(merchant),
                None => {
                    series.merchant_id.is_none() && series.name.as_deref() == Some(identity.name)
                }
            }
    })
}

/// `transfer_day_not_taken`: no other series between the same accounts, for the same amount and
/// currency, sits on this series' day.
pub fn transfer_day_taken(series: &RecurringTransaction, others: &[RecurringTransaction]) -> bool {
    others.iter().any(|other| {
        other.id != series.id
            && other.family_id == series.family_id
            && other.account_id == series.account_id
            && other.destination_account_id == series.destination_account_id
            && other.amount == series.amount
            && other.currency == series.currency
            && other.expected_day_of_month == series.expected_day_of_month
    })
}

/// `transfer_day_distance`: days between `date` and the series' nearest monthly occurrence, looking
/// at the neighbouring months too (a day-31 series' April 30 is one day from May 1).
pub fn transfer_day_distance(expected_day: i32, date: NaiveDate) -> i64 {
    let month_start = date.with_day(1).unwrap_or(date);
    [-1i32, 0, 1]
        .into_iter()
        .filter_map(|offset| {
            let shifted = if offset < 0 {
                month_start.checked_sub_months(chrono::Months::new(offset.unsigned_abs()))
            } else {
                month_start.checked_add_months(chrono::Months::new(offset.unsigned_abs()))
            }?;
            let last_day = days_in_month(shifted);
            let scheduled = expected_day.min(last_day);
            let scheduled_date = shifted.with_day(u32::try_from(scheduled).ok()?)?;
            Some((date - scheduled_date).num_days().abs())
        })
        .min()
        .unwrap_or(i64::MAX)
}

/// `transfer_day_rank`: nearest occurrence first, then an exact day over a clamped one, then id.
pub fn transfer_day_rank(expected_day: i32, id: Uuid, date: NaiveDate) -> (i64, u8, Uuid) {
    let exact = if expected_day == date.day() as i32 {
        0
    } else {
        1
    };
    (transfer_day_distance(expected_day, date), exact, id)
}

/// The series of `candidates` a transfer dated `date` belongs to: same accounts, amount and
/// currency, and `date` on the series' schedule. The closest day wins.
pub fn transfer_series_for(
    candidates: &[RecurringTransaction],
    date: NaiveDate,
    matches: impl Fn(&RecurringTransaction, NaiveDate) -> bool,
) -> Option<&RecurringTransaction> {
    candidates
        .iter()
        .filter(|series| matches(series, date))
        .min_by_key(|series| transfer_day_rank(series.expected_day_of_month, series.id, date))
}

fn days_in_month(date: NaiveDate) -> i32 {
    let (year, month) = (date.year(), date.month());
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    next.and_then(|first| first.pred_opt())
        .map_or(28, |last| last.day() as i32)
}

/// `Transfer` candidate filter used by `transfer_series_for`: the series' schedule matches the date.
/// The caller supplies `schedule_matches` so the schedule stays the one place date rules live.
pub fn transfer_candidate(
    series: &RecurringTransaction,
    schedule: &Schedule,
    date: NaiveDate,
) -> bool {
    schedule.matches_day(date).unwrap_or(false) && series.status != RecurringStatus::Ended
}
