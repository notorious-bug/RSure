//! `BillsHelper` (Sure's `app/helpers/bills_helper.rb`): the labels, tones, verbs and prepared figures
//! the bills pages render. Date-dependent functions take `today` and never read the clock; the
//! view-wide facts (today, whether the family pays from more than one account) travel in [`Ctx`].
//! Paycheck helpers cover the planner's periods, which the paycheck view renders.

use chrono::{Datelike, NaiveDate};
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{BillType, OccurrenceStatus, RecurringAllocation, RecurringStatus};
use kernel::money::{Money, round};
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use crate::engine::frequency_preset::{self, Cadence};
use crate::engine::occurrence::DerivedState;
use crate::engine::paycheck_planner::Period;
use crate::engine::price_change;
use crate::engine::series;
use crate::web::bills::row::Row;

/// Bills the covered bridge strip lists before folding the rest behind a disclosure.
pub const PAYCHECK_BRIDGE_VISIBLE_ITEMS: usize = 5;

/// The facts every row of one page shares.
#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    /// `Date.current` of the family.
    pub today: NaiveDate,
    /// `bills_span_multiple_accounts?`: whether the family pays bills from more than one account.
    pub multiple_accounts: bool,
}

/// A piece of a row's line: plain text (escaped when joined) or markup that is already safe.
#[derive(Debug, Clone)]
pub enum Piece {
    Text(String),
    Html(String),
}

/// `safe_join(parts, separator)`: the pieces in order, text escaped, markup kept as it is.
pub fn safe_join(pieces: Vec<Piece>, separator: &str) -> String {
    pieces
        .into_iter()
        .map(|piece| match piece {
            Piece::Text(text) => ui::html::escape(&text),
            Piece::Html(html) => html,
        })
        .collect::<Vec<_>>()
        .join(separator)
}

fn text(value: impl Into<String>) -> Option<Piece> {
    Some(Piece::Text(value.into()))
}

/// An amount in `currency`, as the bills views print it (`format_money`).
pub(crate) fn money_text(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}

/// `series.display_name`: the bill's name, or its merchant's, as the lists and the drawer show it.
pub(crate) fn series_name(series: &kernel::models::RecurringTransaction) -> String {
    crate::engine::series::display_name(series, None)
        .unwrap_or_default()
        .to_string()
}

/// `bills_upcoming_date`: the short date, with the year when it is not this year.
pub fn upcoming_date(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() == today.year() {
        l_date(date, "short")
    } else {
        l_date(date, "short_with_year")
    }
}

/// `frequency_label`: the series' schedule in words, in the request's locale.
pub fn frequency_label(row: &Row) -> String {
    let cadence = Cadence::from_row(&row.series, &row.rules);
    frequency_preset::label(&cadence, &kernel::i18n::current_locale())
}

/// `bills_series_subline`: the kind (unless plain) and the schedule, joined by a dot.
pub fn series_subline(row: &Row) -> String {
    let kind = (!row.typed_bill()).then(|| {
        t(&format!(
            "bills.all.types.{}",
            bill_type_key(row.series.bill_type)
        ))
    });
    [kind, Some(frequency_label(row))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn bill_type_key(bill_type: BillType) -> &'static str {
    bill_type.as_str()
}

/// `bills_series_tone`: only a live series carries full weight.
pub fn series_tone(row: &Row) -> &'static str {
    if row.series_active() {
        "text-primary"
    } else {
        "text-secondary"
    }
}

/// `bills_series_amount_tone`: a live income reads as income.
pub fn series_amount_tone(row: &Row) -> &'static str {
    if row.series_active() && row.typed_income() {
        "text-success"
    } else {
        series_tone(row)
    }
}

/// `bills_row_date`: "Today" on the due day, else the upcoming date.
pub fn row_date(row: &Row, today: NaiveDate) -> String {
    let date = row.effective_due_on();
    if date == today {
        t("bills.row_today")
    } else {
        upcoming_date(date, today)
    }
}

/// `bills_next_up_date`: relative for today and tomorrow, absolute beyond.
pub fn next_up_date(row: &Row, today: NaiveDate) -> String {
    match (row.effective_due_on() - today).num_days() {
        0 => t("bills.month_pulse.date_today"),
        1 => t("bills.month_pulse.date_tomorrow"),
        _ => upcoming_date(row.effective_due_on(), today),
    }
}

/// `bills_rail_date`: the rail's date; another year's date puts the year on a line of its own.
pub fn rail_date(row: &Row, today: NaiveDate) -> String {
    let date = row.effective_due_on();
    if date.year() == today.year() {
        return escape_plain(&row_date(row, today));
    }
    format!(
        "{}<span class=\"block text-subdued\">{}</span>",
        ui::html::escape(&l_date(date, "short")),
        date.year()
    )
}

fn escape_plain(value: &str) -> String {
    ui::html::escape(value)
}

/// `bills_pay_period_markers` result: the marker for the first row of a pay period.
#[derive(Debug, Clone, PartialEq)]
pub struct PayPeriodMarker {
    /// Index into the periods the markers were computed for.
    pub period: usize,
    /// The obligations due inside the period, in the family currency.
    pub due_total: Decimal,
}

/// `bills_pay_period_markers`: keyed by the id of the first row inside each period. Each marker sums
/// the converted obligations `counted` inside its period (rows without a rate are left out).
pub fn pay_period_markers(
    occurrences: &[Row],
    periods: &[(NaiveDate, NaiveDate)],
    counted: &[Row],
) -> Vec<(Uuid, PayPeriodMarker)> {
    if periods.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut markers = Vec::new();
    for occurrence in occurrences {
        let due = occurrence.effective_due_on();
        let Some(index) = periods
            .iter()
            .position(|(start, end)| *start <= due && due <= *end)
        else {
            continue;
        };
        if !seen.insert(index) {
            continue;
        }
        let (start, end) = periods[index];
        let due_total = counted
            .iter()
            .filter(|row| {
                let date = row.effective_due_on();
                start <= date && date <= end
            })
            .filter_map(|row| row.converted_expected)
            .map(|amount| amount.abs())
            .sum();
        markers.push((
            occurrence.occurrence.id,
            PayPeriodMarker {
                period: index,
                due_total,
            },
        ));
    }
    markers
}

/// The shares of the month bar, as percentages of one total.
#[derive(Debug, Clone, PartialEq)]
pub struct MonthProgress {
    pub total: Decimal,
    pub paid_pct: Decimal,
    pub overdue_pct: Decimal,
    pub upcoming_pct: Decimal,
}

/// `bills_month_progress`: paid, overdue and still to come, derived from one total. Overdue money is
/// a subset of what remains, so it never claims more of the bar than that.
pub fn month_progress(paid: Decimal, remaining: Decimal, overdue: Decimal) -> MonthProgress {
    let total = paid + remaining;
    let hundred = Decimal::from(100);
    let (paid_pct, overdue_pct) = if total > Decimal::ZERO {
        (
            paid / total * hundred,
            overdue.min(remaining) / total * hundred,
        )
    } else {
        (Decimal::ZERO, Decimal::ZERO)
    };
    MonthProgress {
        total,
        paid_pct,
        overdue_pct,
        upcoming_pct: (hundred - paid_pct - overdue_pct).max(Decimal::ZERO),
    }
}

/// What the matcher has learned, prepared for display (`bills_matcher_hints`).
#[derive(Debug, Clone, PartialEq)]
pub struct MatcherHints {
    pub aliases: Vec<String>,
    pub learned_pct: Decimal,
    pub reference: Option<String>,
    pub reference_only: bool,
    pub detected_name: Option<String>,
}

fn hint_text(row: &kernel::models::RecurringTransaction, key: &str) -> Option<String> {
    row.matcher_hints
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// `bills_matcher_hints`.
pub fn matcher_hints(series: &kernel::models::RecurringTransaction) -> MatcherHints {
    let aliases = match series.matcher_hints.get("name_aliases") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|alias| !alias.trim().is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(alias)) if !alias.trim().is_empty() => vec![alias.clone()],
        _ => Vec::new(),
    };
    let reference = hint_text(series, "bank_reference");
    let reference_only = reference.is_some()
        && series.matcher_hints.get("reference_only") == Some(&Value::Bool(true));
    let detected_name = if series.merchant_id.is_none() {
        hint_text(series, "detected_name")
    } else {
        None
    };
    MatcherHints {
        aliases,
        learned_pct: series::learned_amount_tolerance_pct(series),
        reference,
        reference_only,
        detected_name,
    }
}

/// `bills_match_reasons`: why a payment matched, as the words the drawer shows. `signals` is the
/// matcher's JSON (`match_signals`); the account signal is never rendered.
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
                &[("amount", &money_text(difference, currency))],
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

/// `occurrence_due_label`: the line under a bill's name, relative first and snooze-aware.
pub fn occurrence_due_label(row: &Row, today: NaiveDate) -> String {
    let due = row.effective_due_on();
    let days = (due - today).num_days();
    let date = upcoming_date(due, today);

    if row.occurrence.status != OccurrenceStatus::Scheduled {
        return t_with("bills.due_label.settled", &[("date", &date)]);
    }
    if !row.series_active() {
        return safe_join(
            vec![
                Piece::Text(t(&format!(
                    "recurring_transactions.status.{}",
                    row.series.status.as_str()
                ))),
                Piece::Text(t_with("bills.due_label.due_since", &[("date", &date)])),
            ],
            " · ",
        );
    }
    let snoozed_past_due = row
        .occurrence
        .snoozed_until
        .is_some_and(|snoozed| snoozed > row.occurrence.due_on);
    if snoozed_past_due && days > 0 {
        t_with("bills.due_label.snoozed", &[("date", &date)])
    } else if row.overdue(today) {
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

/// `bills_attention_reason`: why a row needs a look, if it does. First true wins; only Overdue is
/// red, as the markup of the returned span. `suggestion` is whether a match awaits review.
pub fn attention_reason(row: &Row, suggestion: bool, today: NaiveDate) -> Option<String> {
    if !row.series_active() {
        return Some(t("bills.attention.paused"));
    }
    if suggestion {
        return Some(t("bills.attention.needs_review"));
    }
    if row.partially_paid() {
        return Some(t("bills.attention.partial"));
    }
    if row.overdue(today) {
        let days = (today - row.effective_due_on()).num_days();
        return Some(format!(
            "<span class=\"text-destructive\">{}</span>",
            ui::html::escape(&t_with("bills.attention.overdue", &[("count", &days)]))
        ));
    }
    let since = today - chrono::Duration::days(30);
    let recently_changed = row
        .price_changes
        .iter()
        .any(|change| change.effective_on >= since && price_change::is_material(change));
    recently_changed.then(|| t("bills.attention.amount_changed"))
}

/// `bills_installment_progress`: the payment the plan is on, capped at its last.
pub fn installment_progress_label(row: &Row) -> Option<String> {
    let (done, total) = row.installment_progress()?;
    Some(t_with(
        "bills.installment_progress",
        &[
            ("done_plus_one", &(done + 1).min(i64::from(total))),
            ("total", &total),
        ],
    ))
}

/// `bills_autopay_label`: on a live bill, the autopay state.
pub fn autopay_label(row: &Row) -> Option<String> {
    (row.autopay() && row.series_active()).then(|| t("recurring_transactions.pay_action.autopay"))
}

/// `bills_paid_from_label`: the account, only when it tells the rows apart.
pub fn paid_from_label(row: &Row, ctx: Ctx) -> Option<String> {
    let account = row.account_name.as_deref()?;
    ctx.multiple_accounts
        .then(|| t_with("bills.paid_from", &[("account", &account)]))
}

/// `bills_row_subline`: a row's one line of context, in the same order in every section.
pub fn row_subline(row: &Row, suggestion: bool, ctx: Ctx) -> String {
    let attention = attention_reason(row, suggestion, ctx.today).map(Piece::Html);
    let pieces = [
        autopay_label(row).map(Piece::Text),
        attention,
        installment_progress_label(row).map(Piece::Text),
        row.transfer().then(|| Piece::Text(t("bills.debt_payment"))),
        text(frequency_label(row)),
        paid_from_label(row, ctx).map(Piece::Text),
    ];
    safe_join(pieces.into_iter().flatten().collect(), " · ")
}

/// `bills_row_verb` / `bills_drawer_verb`: the one thing a row or drawer offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    ReviewMatch,
    AddPayment,
    Pay,
    FindPayment,
    ManagePayments,
}

impl Verb {
    /// The icon the verb's button carries.
    pub fn icon(self) -> &'static str {
        match self {
            Verb::ReviewMatch => "git-compare",
            Verb::AddPayment => "plus",
            Verb::ManagePayments => "receipt-text",
            Verb::FindPayment => "search",
            Verb::Pay => "credit-card",
        }
    }
}

/// `bills_row_verb`: the row's verb, or `None` when nothing is needed from the user now.
pub fn row_verb(row: &Row, suggestion: bool, today: NaiveDate) -> Option<Verb> {
    if !(row.series_active() && row.scheduled()) {
        return None;
    }
    if suggestion {
        return Some(Verb::ReviewMatch);
    }
    let state = row.derived_state(today);
    if !matches!(state, DerivedState::Due | DerivedState::Overdue) {
        return None;
    }
    if row.partially_paid() {
        return Some(Verb::AddPayment);
    }
    if row.autopay() && state == DerivedState::Due {
        return None;
    }
    if payment_portal(row) {
        Some(Verb::Pay)
    } else {
        Some(Verb::FindPayment)
    }
}

fn payment_portal(row: &Row) -> bool {
    row.series
        .payment_url
        .as_deref()
        .is_some_and(series::valid_payment_url)
}

/// `bills_drawer_verb`: the drawer always offers one, since it is the way to unlink or reopen.
pub fn drawer_verb(row: &Row, suggestion: bool) -> Verb {
    if suggestion {
        Verb::ReviewMatch
    } else if row.partially_paid() {
        Verb::AddPayment
    } else if row.scheduled() {
        Verb::FindPayment
    } else {
        Verb::ManagePayments
    }
}

/// `occurrence_amount_estimated?`: a derived or banded amount is shown as approximate.
pub fn occurrence_amount_estimated(row: &Row) -> bool {
    if row.occurrence.expected_amount.is_some() {
        return false;
    }
    !row.amount_fixed() || series::has_amount_variance(&row.series)
}

/// `entry_bill_allocations`: the allocations that count, for the transaction drawer.
pub fn active_allocations(allocations: &[RecurringAllocation]) -> Vec<&RecurringAllocation> {
    allocations
        .iter()
        .filter(|allocation| allocation.state == kernel::models::AllocationState::Confirmed)
        .collect()
}

/// `paycheck_plan_sections`: the plan split into the bridge, the real periods, and which of the two
/// bridge states applies.
#[derive(Debug, Clone, Default)]
pub struct PlanSections<'a> {
    pub bridge: Option<&'a Period>,
    pub periods: Vec<&'a Period>,
    pub shortfall: Option<&'a Period>,
    pub bridge_note: Option<&'a Period>,
}

/// `paycheck_plan_sections`.
pub fn paycheck_plan_sections(plan: &[Period]) -> PlanSections<'_> {
    if plan.is_empty() {
        return PlanSections::default();
    }
    let bridge = plan.iter().find(|period| period.bridge());
    let shortfall = bridge.filter(|period| period.short());
    let bridge_note = bridge.filter(|period| {
        period.cash_on_hand.is_some() && !period.short() && !period.items.is_empty()
    });
    PlanSections {
        bridge,
        periods: plan.iter().filter(|period| !period.bridge()).collect(),
        shortfall,
        bridge_note,
    }
}

/// The part of a bar a figure fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    Due,
    Reserved,
    Safe,
    Covered,
    Short,
    Left,
}

impl Segment {
    /// The key a segment is named by in the markup.
    pub fn key(self) -> &'static str {
        match self {
            Segment::Due => "due",
            Segment::Reserved => "reserved",
            Segment::Safe => "safe",
            Segment::Covered => "covered",
            Segment::Short => "short",
            Segment::Left => "left",
        }
    }
}

/// `normalize_segments`: percentages summing to exactly 100; the last one takes the remainder.
pub fn normalize_segments(parts: &[(Segment, Decimal)], total: Decimal) -> Vec<(Segment, Decimal)> {
    if total <= Decimal::ZERO {
        return Vec::new();
    }
    let present: Vec<(Segment, Decimal)> = parts
        .iter()
        .filter(|(_, amount)| !round(*amount, 2).is_zero())
        .copied()
        .collect();
    if present.is_empty() {
        return Vec::new();
    }
    let hundred = Decimal::from(100);
    let last = present.len() - 1;
    let mut running = Decimal::ZERO;
    present
        .iter()
        .enumerate()
        .map(|(index, (key, amount))| {
            let percent = if index == last {
                round(hundred - running, 2)
            } else {
                let value = round(*amount / total * hundred, 2);
                running += value;
                value
            };
            (*key, percent)
        })
        .collect()
}

/// `paycheck_allocation_segments`: the bar of a paycheck, or of a short one as covered and short.
pub fn paycheck_allocation_segments(period: &Period) -> Vec<(Segment, Decimal)> {
    if period.income <= Decimal::ZERO {
        return Vec::new();
    }
    if period.short() {
        normalize_segments(
            &[
                (Segment::Covered, period.income),
                (Segment::Short, period.shortfall()),
            ],
            period.obligation_total,
        )
    } else {
        normalize_segments(
            &[
                (Segment::Due, period.due_total),
                (Segment::Reserved, period.reserved_total),
                (Segment::Safe, period.remaining),
            ],
            period.income,
        )
    }
}

/// `paycheck_bridge_segments`: what is due before payday against the cash on hand. Empty for an
/// unknown balance.
pub fn paycheck_bridge_segments(period: &Period) -> Vec<(Segment, Decimal)> {
    let Some(cash) = period.cash_on_hand else {
        return Vec::new();
    };
    let left = period.cash_after_obligations().unwrap_or(Decimal::ZERO);
    normalize_segments(
        &[
            (Segment::Due, period.obligation_total),
            (Segment::Left, left),
        ],
        cash,
    )
}

/// `paycheck_bridge_aria`: the bridge bar in words.
pub fn paycheck_bridge_aria(period: &Period, currency: &str) -> String {
    t_with(
        "bills.paycheck.bridge_allocation_aria",
        &[
            (
                "cash",
                &money_text(period.cash_on_hand.unwrap_or_default(), currency),
            ),
            ("due", &money_text(period.obligation_total, currency)),
            (
                "left",
                &money_text(
                    period.cash_after_obligations().unwrap_or_default(),
                    currency,
                ),
            ),
        ],
    )
}

/// `paycheck_allocation_aria`: the bar of a period in words.
pub fn paycheck_allocation_aria(period: &Period, currency: &str) -> String {
    if period.short() {
        t_with(
            "bills.paycheck.allocation_aria_short",
            &[
                ("income", &money_text(period.income, currency)),
                ("short", &money_text(period.shortfall(), currency)),
            ],
        )
    } else {
        t_with(
            "bills.paycheck.allocation_aria",
            &[
                ("income", &money_text(period.income, currency)),
                ("due", &money_text(period.due_total, currency)),
                ("reserved", &money_text(period.reserved_total, currency)),
                ("safe", &money_text(period.remaining, currency)),
            ],
        )
    }
}

/// `paycheck_period_source`: the trailing half of a period's heading, naming its income.
pub fn paycheck_period_source(period: &Period) -> String {
    if period.bridge() {
        return String::new();
    }
    match period.income_sources.len() {
        0 => String::new(),
        1 => t_with(
            "bills.paycheck.period_source",
            &[("source", &period.income_sources[0])],
        ),
        count => t_with(
            "bills.paycheck.period_source_multiple",
            &[("count", &count)],
        ),
    }
}

/// `paycheck_period_heading`: the date leads, then the income that opens the period.
pub fn paycheck_period_heading(period: &Period) -> String {
    if period.bridge() {
        return t_with(
            "bills.paycheck.before_next_paycheck",
            &[(
                "date",
                &l_date(period.ends_on + chrono::Duration::days(1), "short"),
            )],
        );
    }
    format!(
        "{}{}",
        l_date(period.starts_on, "short"),
        paycheck_period_source(period)
    )
}

/// `paycheck_income_headline`: the pay schedule in one line. `single` is the series name and its
/// cadence when one income series is behind the line.
pub fn paycheck_income_headline(
    single: Option<(&str, &str)>,
    count: usize,
    date: NaiveDate,
    total: Option<&str>,
) -> String {
    let mut parts = vec![match single {
        Some((name, _)) => name.to_string(),
        None => t_with("bills.paycheck.income_source_count", &[("count", &count)]),
    }];
    if let Some((_, cadence)) = single {
        parts.push(cadence.to_string());
    }
    parts.push(t_with(
        "bills.paycheck.next_on",
        &[("date", &l_date(date, "short"))],
    ));
    if let Some(total) = total {
        parts.push(total.to_string());
    }
    parts.join(" · ")
}

/// `paycheck_income_excluded_reason`: why an income series is listed but not planned around.
pub fn paycheck_income_excluded_reason(status: RecurringStatus) -> String {
    if status == RecurringStatus::Active {
        t("bills.paycheck.income_detected")
    } else {
        t("bills.paycheck.income_paused")
    }
}
