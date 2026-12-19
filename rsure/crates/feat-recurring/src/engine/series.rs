//! Sure's `RecurringTransaction` instance behaviour (app/models/recurring_transaction.rb), as
//! functions over the row: validation, the payment-link and bank-reference rules, naming, the
//! schedule-derived dates, staleness and the scopes as predicates.
//!
//! Pure: no database and no clock. Where Sure reads `Date.current`, the caller passes `today`.
//! Associations Sure loads (category, accounts, merchant) arrive as [`Links`] and plain values.
//! Callbacks and persistence live in `series_create` and the write path.

use std::collections::BTreeSet;
use std::str::FromStr;

use chrono::{Days, Months, NaiveDate};
use kernel::models::{
    BillType, EndMode, RecurrenceRule as RuleRow, RecurringPriceChange, RecurringStatus,
    RecurringTransaction,
};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::frequency_preset::{Cadence, is_one_off};
use super::schedule::{Schedule, ScheduleError};

/// Sure's `Matcher::MIN_REFERENCE_LENGTH`. Mirrored here until the matcher port exposes one constant.
pub const MIN_REFERENCE_LENGTH: usize = 3;

/// Sure's `Matcher::MAX_LEARNED_TOLERANCE_PCT`. Mirrored here, see [`MIN_REFERENCE_LENGTH`].
pub const MAX_LEARNED_TOLERANCE_PCT: i64 = 25;

/// Sure's `MAX_END_AFTER_COUNT`: the generator materialises a finite plan whole.
pub const MAX_END_AFTER_COUNT: i32 = 600;

const MAX_REFERENCE_LENGTH: usize = 100;

/// Columns whose change reshapes the occurrence stream (`SCHEDULE_SHAPING_ATTRIBUTES`). Amount is
/// absent on purpose: open occurrences inherit it at read time.
pub const SCHEDULE_SHAPING_ATTRIBUTES: &[&str] = &[
    "expected_day_of_month",
    "anchor_date",
    "end_mode",
    "end_on",
    "end_after_count",
    "weekend_adjust",
    "status",
    "currency",
];

/// A validation failure: the attribute Sure would report and Rails' error symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub kind: &'static str,
}

/// What one foreign key points at, as loaded by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linked {
    /// The id is set but no row carries it.
    Missing,
    Found {
        family_id: Uuid,
    },
}

/// The linked rows of a series. `None` means the foreign key is unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Links {
    pub category: Option<Linked>,
    pub account: Option<Linked>,
    pub destination: Option<Linked>,
}

/// `RecurringTransaction.normalize_payment_url`: a bare host is promoted to https, anything with an
/// explicit scheme is kept as typed so validation judges it.
pub fn normalize_payment_url(url: &str) -> Option<String> {
    let stripped = url.trim();
    if stripped.is_empty() {
        return None;
    }
    if has_explicit_scheme(stripped) {
        return Some(stripped.to_owned());
    }
    Some(format!("https://{stripped}"))
}

/// A scheme followed by `//` or by something other than a digit, so `example.com:8080` is a host.
fn has_explicit_scheme(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let starts_alpha = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let scheme_ok =
        starts_alpha && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    scheme_ok && (rest.starts_with("//") || !rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// `RecurringTransaction.valid_payment_url?`: only http and https with a host. This is the scheme
/// allowlist that keeps a stored `javascript:` URL from becoming a link.
pub fn valid_payment_url(url: &str) -> bool {
    if url.trim().is_empty() {
        return false;
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || "<>\"{}|\\^`".contains(c))
    {
        return false;
    }
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return false;
    }
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return false;
    };
    let authority = after_slashes.split(['/', '?', '#']).next().unwrap_or("");
    let host_and_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host_and_port.split(':').next().unwrap_or("");
    !host.is_empty()
}

/// Ruby's `name.to_s.downcase.gsub(/\s+/, " ").strip`. Mirrors `Matcher.normalize_name`; the matcher
/// port should call this one rather than keep a second copy.
pub fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn squish(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hints(row: &RecurringTransaction) -> Map<String, Value> {
    row.matcher_hints.as_object().cloned().unwrap_or_default()
}

fn hint_str<'a>(row: &'a RecurringTransaction, key: &str) -> Option<&'a str> {
    row.matcher_hints
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

fn nonblank(text: Option<&str>) -> Option<&str> {
    text.filter(|value| !value.trim().is_empty())
}

/// `matcher_hints["bank_reference"]`: the stable token a bank puts in this series' payment notes.
pub fn bank_reference(row: &RecurringTransaction) -> Option<&str> {
    hint_str(row, "bank_reference")
}

/// `bank_reference=`: squished, and blank removes the key. Other hints are kept.
pub fn set_bank_reference(row: &mut RecurringTransaction, value: &str) {
    let cleaned = squish(value);
    let mut map = hints(row);
    map.remove("bank_reference");
    if !cleaned.is_empty() {
        map.insert("bank_reference".to_owned(), Value::String(cleaned));
    }
    row.matcher_hints = Value::Object(map);
}

/// The stored `reference_only` switch, effective or not.
pub fn reference_only_stored(row: &RecurringTransaction) -> bool {
    row.matcher_hints.get("reference_only") == Some(&Value::Bool(true))
}

/// `reference_only=`: only a true value is stored.
pub fn set_reference_only(row: &mut RecurringTransaction, value: bool) {
    let mut map = hints(row);
    map.remove("reference_only");
    if value {
        map.insert("reference_only".to_owned(), Value::Bool(true));
    }
    row.matcher_hints = Value::Object(map);
}

/// A reference only matches payments on this bill's account, and never income.
pub fn reference_effective(row: &RecurringTransaction) -> bool {
    row.account_id.is_some() && row.bill_type != BillType::Income
}

/// `reference_only?`: the reference is the bill's whole identity for the matcher.
pub fn reference_only(row: &RecurringTransaction) -> bool {
    bank_reference(row).is_some() && reference_effective(row) && reference_only_stored(row)
}

/// Whether `text` carries this bill's reference, ignoring case and whitespace as the matcher does.
pub fn note_carries_reference(row: &RecurringTransaction, text: Option<&str>) -> bool {
    let (Some(reference), Some(text)) = (bank_reference(row), nonblank(text)) else {
        return false;
    };
    let needle = normalize_name(reference);
    needle.chars().count() >= MIN_REFERENCE_LENGTH && normalize_name(text).contains(&needle)
}

/// The name the detector matched on, kept apart from the user-facing name.
pub fn matcher_name(row: &RecurringTransaction) -> Option<&str> {
    hint_str(row, "detected_name").or_else(|| nonblank(row.name.as_deref()))
}

/// What the user calls the bill: a typed name wins over the merchant's.
pub fn display_name<'a>(
    row: &'a RecurringTransaction,
    merchant_name: Option<&'a str>,
) -> Option<&'a str> {
    nonblank(row.name.as_deref()).or(merchant_name)
}

/// Every name the series answers to, normalised: its own, the detected name and the learned aliases.
pub fn known_names(row: &RecurringTransaction) -> BTreeSet<String> {
    let aliases: Vec<&str> = match row.matcher_hints.get("name_aliases") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(alias)) => vec![alias.as_str()],
        _ => Vec::new(),
    };
    let mut names = own_names(row);
    names.extend(aliases.into_iter().map(normalize_name));
    names
}

/// `own_names`: the names it was given, as opposed to the bank texts it learned.
pub fn own_names(row: &RecurringTransaction) -> BTreeSet<String> {
    [row.name.as_deref(), matcher_name(row)]
        .into_iter()
        .flatten()
        .map(normalize_name)
        .collect()
}

/// `named_on?`: an entry's bank text may be any known name. Its merchant's name may only be an own
/// name, which is what the add-bill dialog gives a bill declared from it: a learned alias is bank
/// text, and a merchant is shared by charges that text never described.
pub fn named_on(
    entry_name: &str,
    merchant_name: Option<&str>,
    known: &BTreeSet<String>,
    own: &BTreeSet<String>,
) -> bool {
    known.contains(&normalize_name(entry_name))
        || merchant_name
            .filter(|name| !name.trim().is_empty())
            .is_some_and(|name| own.contains(&normalize_name(name)))
}

/// `before_save :preserve_detected_name`: a renamed bill with no stored detected name keeps its old
/// name as the detected one, so the detector can still claim it. The caller checks that the name
/// changed.
pub fn preserve_detected_name(row: &mut RecurringTransaction, previous_name: Option<&str>) {
    let Some(previous) = nonblank(previous_name) else {
        return;
    };
    if hint_str(row, "detected_name").is_some() {
        return;
    }
    let mut map = hints(row);
    map.insert(
        "detected_name".to_owned(),
        Value::String(previous.to_owned()),
    );
    row.matcher_hints = Value::Object(map);
}

/// `schedule_pinned?`: a cadence the user typed, which detection must not move.
pub fn schedule_pinned(row: &RecurringTransaction) -> bool {
    hint_str(row, "schedule_pinned_at").is_some()
}

/// `pin_schedule`: assigns the pin, the caller persists. `at` is the ISO-8601 time.
pub fn pin_schedule(row: &mut RecurringTransaction, at: &str) {
    let mut map = hints(row);
    map.insert(
        "schedule_pinned_at".to_owned(),
        Value::String(at.to_owned()),
    );
    row.matcher_hints = Value::Object(map);
}

/// `learned_amount_tolerance_pct`: what a manual attach taught, sanitised. A non-finite or invalid
/// value reads as zero, and an imported value never exceeds the learnable maximum.
pub fn learned_amount_tolerance_pct(row: &RecurringTransaction) -> Decimal {
    let learned = match row.matcher_hints.get("learned_tolerance_pct") {
        Some(Value::String(text)) => Decimal::from_str(text.trim()).ok(),
        Some(Value::Number(number)) => Decimal::from_str(&number.to_string()).ok(),
        _ => None,
    }
    .unwrap_or(Decimal::ZERO);
    learned.min(Decimal::from(MAX_LEARNED_TOLERANCE_PCT))
}

/// `effective_amount_tolerance_pct`: the series' own band, widened by what a manual attach taught.
pub fn effective_amount_tolerance_pct(row: &RecurringTransaction) -> Decimal {
    row.amount_tolerance_pct
        .max(learned_amount_tolerance_pct(row))
}

/// `has_amount_variance?`: true only when observed amounts spread. A degenerate band is not variance.
pub fn has_amount_variance(row: &RecurringTransaction) -> bool {
    match (row.expected_amount_min, row.expected_amount_max) {
        (Some(min), Some(max)) => min < max,
        _ => false,
    }
}

/// `transfer?`: a destination account is what makes a series a transfer.
pub fn is_transfer(row: &RecurringTransaction) -> bool {
    row.destination_account_id.is_some()
}

/// `derive_transfer_bill_type`: the type follows the shape.
pub fn derive_transfer_bill_type(row: &mut RecurringTransaction) {
    if is_transfer(row) {
        row.bill_type = BillType::Transfer;
    }
}

/// `schedule_shape_changed?`, given the attributes changed by this save.
pub fn schedule_shape_changed(changed: &[&str], rules_rewritten: bool) -> bool {
    rules_rewritten
        || changed
            .iter()
            .any(|name| SCHEDULE_SHAPING_ATTRIBUTES.contains(name))
}

/// Every validation of `RecurringTransaction`, in Sure's order. `rule_intervals` are the intervals of
/// the rules not marked for destruction. An empty result is a valid series.
///
/// The `status` presence check is not here: `status` is a non-optional enum in Rust.
pub fn validate(
    row: &RecurringTransaction,
    links: &Links,
    rule_intervals: &[i32],
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    let mut push =
        |field: &'static str, kind: &'static str| errors.push(FieldError { field, kind });

    if row.currency.trim().is_empty() {
        push("currency", "blank");
    }
    if !(1..=31).contains(&row.expected_day_of_month) {
        push("expected_day_of_month", "not_in_range");
    }
    if row.occurrence_count < 0 {
        push("occurrence_count", "greater_than_or_equal_to");
    }
    if let Some(count) = row.end_after_count
        && !(1..=MAX_END_AFTER_COUNT).contains(&count)
    {
        push("end_after_count", "not_in_range");
    }
    if row.merchant_id.is_none() && nonblank(row.name.as_deref()).is_none() {
        push("base", "merchant_or_name_required");
    }
    if row.category_id.is_some() {
        let owned = matches!(
            links.category,
            Some(Linked::Found { family_id }) if family_id == row.family_id
        );
        if !owned {
            push("category_id", "invalid");
        }
    }
    for (field, link) in [
        ("account", links.account),
        ("destination_account", links.destination),
    ] {
        if let Some(Linked::Found { family_id }) = link
            && family_id != row.family_id
        {
            push(field, "wrong_family");
        }
    }
    if let (Some(min), Some(max)) = (row.expected_amount_min, row.expected_amount_max)
        && min > max
    {
        push("expected_amount_min", "greater_than_max");
    }
    transfer_endpoint_errors(row, links)
        .into_iter()
        .for_each(|error| push(error.field, error.kind));
    if let Some(url) = row.payment_url.as_deref()
        && !valid_payment_url(url)
    {
        push("payment_url", "invalid_scheme");
    }
    if let Some(reference) = bank_reference(row) {
        if !reference_effective(row) {
            push("bank_reference", "needs_account_and_expense");
        }
        let length = reference.chars().count();
        if length < MIN_REFERENCE_LENGTH {
            push("bank_reference", "too_short");
        }
        if length > MAX_REFERENCE_LENGTH {
            push("bank_reference", "too_long");
        }
    }
    if row.anchor_date.is_none() && rule_intervals.iter().any(|interval| *interval > 1) {
        push("anchor_date", "required_for_intervals");
    }
    match row.end_mode {
        EndMode::OnDate if row.end_on.is_none() => push("end_on", "blank"),
        EndMode::AfterCount if row.end_after_count.is_none_or(|count| count < 1) => {
            push("end_after_count", "blank");
        }
        _ => {}
    }
    if row.bill_type == BillType::Transfer && !is_transfer(row) {
        push("bill_type", "transfer_shape_mismatch");
    }
    errors
}

/// `transfer_endpoints_consistent`: both endpoints present, of one family, and not the same account.
fn transfer_endpoint_errors(row: &RecurringTransaction, links: &Links) -> Vec<FieldError> {
    if !is_transfer(row) {
        return Vec::new();
    }
    let source_family = match (row.account_id, links.account) {
        (None, _) => {
            return vec![FieldError {
                field: "account",
                kind: "required_for_transfer",
            }];
        }
        (Some(_), Some(Linked::Found { family_id })) => family_id,
        (Some(_), _) => {
            return vec![FieldError {
                field: "account",
                kind: "required",
            }];
        }
    };
    let destination_family = match links.destination {
        Some(Linked::Found { family_id }) => family_id,
        _ => {
            return vec![FieldError {
                field: "destination_account",
                kind: "required",
            }];
        }
    };
    if row.account_id == row.destination_account_id {
        vec![FieldError {
            field: "destination_account",
            kind: "same_as_source",
        }]
    } else if source_family != destination_family {
        vec![FieldError {
            field: "destination_account",
            kind: "family_mismatch",
        }]
    } else {
        Vec::new()
    }
}

/// `scope :outflows`: money leaving the family, not a transfer and not income.
pub fn is_outflow(row: &RecurringTransaction) -> bool {
    row.destination_account_id.is_none() && row.amount > Decimal::ZERO
}

/// `scope :bills`: an active expense the user owes someone.
pub fn is_bill(row: &RecurringTransaction) -> bool {
    row.status == RecurringStatus::Active && is_outflow(row)
}

/// `scope :obligations`: an expense, or a transfer into a debt account of the family. The caller
/// decides `debt_destination`, which Sure answers with a family-scoped account query.
pub fn is_obligation(row: &RecurringTransaction, debt_destination: bool) -> bool {
    row.amount > Decimal::ZERO && (row.destination_account_id.is_none() || debt_destination)
}

/// `scope :payable`: an active obligation.
pub fn is_payable(row: &RecurringTransaction, debt_destination: bool) -> bool {
    row.status == RecurringStatus::Active && is_obligation(row, debt_destination)
}

/// `scope :needs_action`: autopay bills stay listed but are not tasks.
pub fn needs_action(row: &RecurringTransaction) -> bool {
    !row.autopay
}

/// `scope :expected_soon`: active and expected within a month of `today`.
pub fn is_expected_soon(row: &RecurringTransaction, today: NaiveDate) -> bool {
    row.status == RecurringStatus::Active && row.next_expected_date <= add_months(today, 1)
}

/// `scope :within_accounts`: every endpoint that is set lies in `accounts`.
pub fn within_accounts(row: &RecurringTransaction, accounts: &[Uuid]) -> bool {
    row.account_id
        .iter()
        .chain(row.destination_account_id.iter())
        .all(|id| accounts.contains(id))
}

/// `installment_progress`: payments done out of the declared count, or `None` without one.
pub fn installment_progress(row: &RecurringTransaction, paid_count: i64) -> Option<(i64, i32)> {
    if row.bill_type != BillType::Installment {
        return None;
    }
    row.end_after_count.map(|total| (paid_count, total))
}

/// `next_due_date`: the open occurrence's effective due date when one exists, else the cached hint
/// when it is not in the past, else the earlier of that hint and the schedule's next date.
pub fn next_due_date(
    row: &RecurringTransaction,
    next_open_due: Option<NaiveDate>,
    schedule: &Schedule,
    today: NaiveDate,
) -> Result<NaiveDate, ScheduleError> {
    if let Some(due) = next_open_due {
        return Ok(due);
    }
    if row.next_expected_date <= today {
        return Ok(row.next_expected_date);
    }
    let from_today = schedule.next_occurrence_from_today(today)?;
    Ok(from_today.map_or(row.next_expected_date, |date| {
        date.min(row.next_expected_date)
    }))
}

/// `overdue?` on a due date: before today.
pub fn is_overdue(next_due: NaiveDate, today: NaiveDate) -> bool {
    next_due < today
}

/// `cycles_overdue`: whole billing cycles elapsed since `next_due`, by the series' own cadence.
pub fn cycles_overdue(next_due: NaiveDate, schedule: &Schedule, today: NaiveDate) -> i64 {
    if !is_overdue(next_due, today) {
        return 0;
    }
    let cycle_days = 365.25 / schedule.occurrences_per_year();
    let elapsed = (today - next_due).num_days();
    (elapsed as f64 / cycle_days).floor() as i64
}

/// `one_off?`: a single payment, which is not a rate.
pub fn one_off(row: &RecurringTransaction, rules: &[RuleRow]) -> bool {
    is_one_off(&Cadence::from_row(row, rules))
}

/// `monthly_equivalent_amount`: the price normalised to a month, zero for a one-off.
pub fn monthly_equivalent_amount(price: Decimal, one_off: bool, schedule: &Schedule) -> Decimal {
    if one_off {
        return Decimal::ZERO;
    }
    let per_month = schedule.occurrences_per_year() / 12.0;
    price * Decimal::from_f64_retain(per_month).unwrap_or(Decimal::ZERO)
}

/// `amount_on`: the price in force on `date`, read back through the price history. The previous
/// amount of the first change after `date`, or today's amount when nothing changed since.
pub fn amount_on(
    row: &RecurringTransaction,
    changes: &[RecurringPriceChange],
    date: NaiveDate,
) -> Decimal {
    changes
        .iter()
        .filter(|change| change.effective_on > date)
        .min_by_key(|change| change.effective_on)
        .map_or(row.amount, |later| later.previous_amount)
}

/// `recent_price_changes`: the newest changes, most recent first.
pub fn recent_price_changes(
    changes: &[RecurringPriceChange],
    count: usize,
) -> Vec<&RecurringPriceChange> {
    let mut sorted: Vec<&RecurringPriceChange> = changes.iter().collect();
    sorted.sort_by_key(|change| std::cmp::Reverse(change.effective_on));
    sorted.truncate(count);
    sorted
}

/// `duplicate_key`: same name ignoring case and spacing, same amount, same expected day.
pub fn duplicate_key(row: &RecurringTransaction, display: Option<&str>) -> (String, Decimal, i32) {
    (
        normalize_name(display.unwrap_or("")),
        row.amount,
        row.expected_day_of_month,
    )
}

/// `staleness_threshold_date`: two missed cycles of the series' cadence, floored at two months
/// (auto) or six (manual), so quarterly and annual bills survive the gaps.
pub fn staleness_threshold_date(
    row: &RecurringTransaction,
    schedule: &Schedule,
    today: NaiveDate,
) -> NaiveDate {
    let calendar_floor = sub_months(today, if row.manual { 6 } else { 2 });
    let cycle_days = (2.0 * 365.25 / schedule.occurrences_per_year()).ceil() as u64;
    let cycle_ago = today
        .checked_sub_days(Days::new(cycle_days))
        .unwrap_or(today);
    calendar_floor.min(cycle_ago)
}

/// `should_be_inactive?`: the last occurrence is before the staleness threshold.
pub fn should_be_inactive(
    row: &RecurringTransaction,
    schedule: &Schedule,
    today: NaiveDate,
) -> bool {
    row.last_occurrence_date < staleness_threshold_date(row, schedule, today)
}

/// `projected_entry`: the next expected charge of an active series, shown on the calendar.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedEntry {
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    pub amount_avg: Option<Decimal>,
    pub has_variance: bool,
    pub transfer: bool,
}

/// `projected_entry`: `None` unless the series is active and its next date is in the future. A
/// manual series with a learned average projects that average.
pub fn projected_entry(row: &RecurringTransaction, today: NaiveDate) -> Option<ProjectedEntry> {
    if row.status != RecurringStatus::Active || row.next_expected_date <= today {
        return None;
    }
    let amount = match row.expected_amount_avg {
        Some(avg) if row.manual => avg,
        _ => row.amount,
    };
    Some(ProjectedEntry {
        date: row.next_expected_date,
        amount,
        currency: row.currency.clone(),
        amount_min: row.expected_amount_min,
        amount_max: row.expected_amount_max,
        amount_avg: row.expected_amount_avg,
        has_variance: has_amount_variance(row),
        transfer: is_transfer(row),
    })
}

fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_add_months(Months::new(months)).unwrap_or(date)
}

fn sub_months(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(Months::new(months)).unwrap_or(date)
}

/// `sync_transfer_dedup_scope`: a recurring transfer's dedup key follows its day.
pub fn sync_transfer_dedup_scope(row: &mut RecurringTransaction) {
    row.dedup_scope = format!("day-{}", row.expected_day_of_month);
}

/// `transfer_day_changing?`: a stored transfer moving to another day, whose key is a day key or blank.
pub fn transfer_day_changing(previous: &RecurringTransaction, row: &RecurringTransaction) -> bool {
    is_transfer(row)
        && row.expected_day_of_month != previous.expected_day_of_month
        && (row.dedup_scope.is_empty() || row.dedup_scope.starts_with("day-"))
}

/// `update_amount_variance`: folds one observed amount into the min, max and running average.
/// The first sample sets all three. `occurrence_count` still excludes the sample being recorded.
pub fn update_amount_variance(row: &mut RecurringTransaction, amount: Decimal) {
    let Some(avg) = row.expected_amount_avg else {
        row.expected_amount_min = Some(amount);
        row.expected_amount_max = Some(amount);
        row.expected_amount_avg = Some(amount);
        return;
    };
    row.expected_amount_min = row.expected_amount_min.map(|min| min.min(amount));
    row.expected_amount_max = row.expected_amount_max.map(|max| max.max(amount));

    // Incremental mean: A + (x - A) / (n + 1), where n = occurrence_count - 1 samples are recorded.
    let divisor = Decimal::from(i64::from(row.occurrence_count));
    if let Some(step) = (amount - avg).checked_div(divisor) {
        row.expected_amount_avg = Some(avg + step);
    }
}

/// The in-memory part of `record_occurrence!`: the dates move, the variance learns the amount, the
/// count advances and the series reads active. `next_expected` is the schedule's date after
/// `transaction_date`, computed by the caller from the series' rules.
pub fn record_occurrence(
    row: &mut RecurringTransaction,
    next_expected: NaiveDate,
    transaction_date: NaiveDate,
    amount: Option<Decimal>,
) {
    row.last_occurrence_date = transaction_date;
    row.next_expected_date = next_expected;
    if let Some(amount) = amount
        && row.manual
    {
        update_amount_variance(row, amount);
    }
    row.occurrence_count += 1;
    row.status = RecurringStatus::Active;
}

/// SQL versions of the model's scopes. Each takes the family, as Sure's `family.recurring_transactions`
/// relation does, and reads "today" from the caller, never from the database clock.
pub mod scopes {
    use chrono::NaiveDate;
    use kernel::db::Db;
    use kernel::models::RecurringTransaction;
    use uuid::Uuid;

    use super::add_months;

    /// Every series of the family, oldest first.
    pub async fn for_family(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions WHERE family_id = $1 ORDER BY created_at, id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
    }

    /// `scope :bills`: active outflows.
    pub async fn bills(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'active' \
               AND destination_account_id IS NULL AND amount > 0 \
             ORDER BY created_at, id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
    }

    /// `scope :outflows`: money leaving the family, whatever the status.
    pub async fn outflows(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND destination_account_id IS NULL AND amount > 0 \
             ORDER BY created_at, id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
    }

    /// `scope :obligations(debt_types)`: expenses, plus transfers into this family's accounts of
    /// the given `accountable_type`s. The destination must belong to the series' own family.
    pub async fn obligations(
        db: &Db,
        family_id: Uuid,
        debt_types: &[&str],
    ) -> sqlx::Result<Vec<RecurringTransaction>> {
        let debt_types: Vec<String> = debt_types.iter().map(|kind| (*kind).to_owned()).collect();
        sqlx::query_as(
            "SELECT * FROM recurring_transactions rt \
             WHERE rt.family_id = $1 AND rt.amount > 0 \
               AND (rt.destination_account_id IS NULL OR EXISTS ( \
                    SELECT 1 FROM accounts a \
                    WHERE a.id = rt.destination_account_id \
                      AND a.family_id = rt.family_id \
                      AND a.accountable_type = ANY($2))) \
             ORDER BY rt.created_at, rt.id",
        )
        .bind(family_id)
        .bind(debt_types)
        .fetch_all(db)
        .await
    }

    /// `scope :payable`: an active obligation (expenses and transfers into cards and loans).
    pub async fn payable(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions rt \
             WHERE rt.family_id = $1 AND rt.status = 'active' AND rt.amount > 0 \
               AND (rt.destination_account_id IS NULL OR EXISTS ( \
                    SELECT 1 FROM accounts a \
                    WHERE a.id = rt.destination_account_id \
                      AND a.family_id = rt.family_id \
                      AND a.accountable_type = ANY(ARRAY['CreditCard', 'Loan']::text[]))) \
             ORDER BY rt.created_at, rt.id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
    }

    /// `scope :needs_action`: autopay bills stay listed but are not tasks.
    pub async fn needs_action(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions WHERE family_id = $1 AND autopay = false \
             ORDER BY created_at, id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
    }

    /// `scope :expected_soon`: active and expected within a month of `today`.
    pub async fn expected_soon(
        db: &Db,
        family_id: Uuid,
        today: NaiveDate,
    ) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'active' AND next_expected_date <= $2 \
             ORDER BY created_at, id",
        )
        .bind(family_id)
        .bind(add_months(today, 1))
        .fetch_all(db)
        .await
    }

    /// `scope :within_accounts`: every endpoint that is set lies in `accounts`.
    pub async fn within_accounts(
        db: &Db,
        family_id: Uuid,
        accounts: &[Uuid],
    ) -> sqlx::Result<Vec<RecurringTransaction>> {
        sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 \
               AND array_remove(ARRAY[account_id, destination_account_id], NULL) <@ $2::uuid[] \
             ORDER BY created_at, id",
        )
        .bind(family_id)
        .bind(accounts)
        .fetch_all(db)
        .await
    }
}
