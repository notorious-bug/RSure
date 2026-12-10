//! Port of Sure's `test/helpers/bills_helper_test.rb` (WS-23b, task P2c). The helpers are pure: the
//! date-dependent ones take `today` (Sure's `travel_to`), and the rows are built in memory.
//! `money` strings come from the same formatter the pages use.

#[path = "common/p2c.rs"]
mod p2c;
#[path = "common/p3.rs"]
mod p3;

use std::fs;

use chrono::{Duration, NaiveDate};
use feat_recurring::engine::occurrence::DerivedState;
use feat_recurring::web::bills::helper::{self, MonthProgress, PayPeriodMarker, Segment, Verb};
use feat_recurring::web::bills::row::Row;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{BillType, OccurrenceStatus, RecurringStatus};
use p2c::{
    PeriodOptions, bill_row, ctx, occurrence, partial_row, period, price_change, row_on, series,
};
use p3::today;
use rust_decimal::Decimal;
use serde_json::{Value, json};

fn setup() {
    kernel::i18n::ensure_loaded();
}

/// A calendar date in the tests.
fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid calendar date")
}

/// Sure's `assert_match(/word/i, text)`.
fn contains_ci(text: &str, word: &str) -> bool {
    text.to_lowercase().contains(&word.to_lowercase())
}

/// A decimal literal in the tests.
fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// `bills_match_reasons` with the signals as JSON and a currency.
fn reasons(
    signals: &Value,
    expected: Option<&str>,
    actual: Option<&str>,
    due: Option<NaiveDate>,
    paid: Option<NaiveDate>,
) -> Vec<String> {
    helper::match_reasons(
        signals,
        "USD",
        expected.map(dec),
        actual.map(dec),
        due,
        paid,
    )
}

/// A scheduled row of a bill with a given expected amount (`stub_occurrence` in Sure).
fn amount_row(name: &str, amount: &str, due: NaiveDate) -> Row {
    let bill = series(|row| row.name = Some(name.to_owned()));
    let open = occurrence(&bill, due, OccurrenceStatus::Scheduled, Some(dec(amount)));
    bill_row(bill, open)
}

fn marker_keys(markers: &[(uuid::Uuid, PayPeriodMarker)]) -> Vec<uuid::Uuid> {
    markers.iter().map(|(id, _)| *id).collect()
}

#[test]
fn an_upcoming_date_gains_the_year_only_when_it_falls_in_another_one() {
    setup();
    let today = d(2026, 9, 25);

    assert_eq!(
        l_date(d(2026, 10, 5), "short"),
        helper::upcoming_date(d(2026, 10, 5), today)
    );
    assert_eq!(
        l_date(d(2028, 9, 1), "short_with_year"),
        helper::upcoming_date(d(2028, 9, 1), today)
    );
}

#[test]
fn an_all_bills_row_names_its_kind_unless_it_is_a_plain_bill_and_recedes_unless_it_is_live() {
    setup();
    let bill = bill_row(
        series(|row| {
            row.name = Some("Rent".to_owned());
            row.amount = dec("10");
            row.bill_type = BillType::Bill;
        }),
        occurrence(&series(|_| {}), today(), OccurrenceStatus::Scheduled, None),
    );
    let income_series = series(|row| {
        row.name = Some("Salary".to_owned());
        row.bill_type = BillType::Income;
        row.amount = dec("-10");
    });
    let income = bill_row(
        income_series.clone(),
        occurrence(&income_series, today(), OccurrenceStatus::Scheduled, None),
    );
    let ended_series = series(|row| {
        row.name = Some("Old job".to_owned());
        row.bill_type = BillType::Income;
        row.status = RecurringStatus::Ended;
        row.amount = dec("-10");
    });
    let ended = bill_row(
        ended_series.clone(),
        occurrence(&ended_series, today(), OccurrenceStatus::Scheduled, None),
    );

    assert_eq!(
        helper::frequency_label(&bill),
        helper::series_subline(&bill)
    );
    assert_eq!(
        format!(
            "{} · {}",
            t("bills.all.types.income"),
            helper::frequency_label(&income)
        ),
        helper::series_subline(&income)
    );

    assert_eq!("text-primary", helper::series_tone(&bill));
    assert_eq!("text-success", helper::series_amount_tone(&income));
    assert_eq!("text-secondary", helper::series_tone(&ended));
    assert_eq!("text-secondary", helper::series_amount_tone(&ended));
}

// The matcher has always stored WHY it matched something, in match_signals.
#[test]
fn the_signals_behind_an_exact_match_read_as_plain_reasons() {
    setup();
    let found = reasons(
        &json!({ "merchant": 0.40, "amount": 0.30, "date": 0.20, "account": 0.10 }),
        Some("6.44"),
        Some("6.44"),
        Some(d(2026, 7, 31)),
        Some(d(2026, 7, 31)),
    );

    assert_eq!(
        vec![
            t("bills.match.same_merchant"),
            t("bills.match.exact_amount"),
            t("bills.match.due_date"),
        ],
        found
    );
}

#[test]
fn a_recurring_transfers_match_reads_as_a_transfer_to_the_same_account() {
    setup();
    let found = reasons(
        &json!({ "transfer": 0.40, "account": 0.10 }),
        None,
        None,
        None,
        None,
    );

    assert_eq!(vec![t("bills.match.same_transfer")], found);
}

#[test]
fn a_reference_match_is_explained_by_the_reference_alone() {
    setup();
    let mut found = reasons(
        &json!({ "name": 0.35, "reference": "VN 4711", "account": 0.10 }),
        None,
        None,
        None,
        None,
    );
    let mut expected = vec![
        t_with("bills.match.reference", &[("reference", &"VN 4711")]),
        t("bills.match.name_matches"),
    ];
    found.sort();
    expected.sort();

    assert_eq!(expected, found);
}

// signals[:account] is a constant 0.10 on every candidate, so a reason for it never distinguishes.
#[test]
fn the_account_signal_is_never_rendered_as_a_reason() {
    setup();
    let found = reasons(
        &json!({ "merchant": 0.40, "amount": 0.30, "date": 0.20, "account": 0.10 }),
        Some("10"),
        Some("10"),
        Some(today()),
        Some(today()),
    );

    assert!(!contains_ci(&found.join(" "), "account"));
}

#[test]
fn an_inexact_amount_names_the_difference_and_a_nearby_date_names_the_gap() {
    setup();
    let found = reasons(
        &json!({ "name": 0.35, "amount": 0.22, "date": 0.14 }),
        Some("14.99"),
        Some("13.27"),
        Some(d(2026, 7, 31)),
        Some(d(2026, 7, 30)),
    );

    assert!(found.contains(&t("bills.match.name_matches")));
    assert!(found.contains(&t_with("bills.match.amount_off", &[("amount", &"$1.72")])));
    assert!(found.contains(&t_with("bills.match.days_before", &[("count", &1)])));
}

#[test]
fn a_date_after_the_due_date_reads_as_after() {
    setup();
    let found = reasons(
        &json!({ "date": 0.10 }),
        None,
        None,
        Some(d(2026, 7, 31)),
        Some(d(2026, 8, 3)),
    );

    assert_eq!(
        vec![t_with("bills.match.days_after", &[("count", &3)])],
        found
    );
}

// A suggestion's entry FK nullifies rather than cascades, so a signal can have no figures behind it.
#[test]
fn a_signal_with_no_figures_behind_it_is_skipped_rather_than_raising() {
    setup();
    let found = reasons(
        &json!({ "merchant": 0.40, "amount": 0.30, "date": 0.20 }),
        None,
        None,
        None,
        None,
    );

    assert_eq!(vec![t("bills.match.same_merchant")], found);
}

#[test]
fn string_keys_out_of_jsonb_work_the_same_as_symbols() {
    setup();
    let found = reasons(
        &json!({ "merchant": 0.40, "amount": 0.30 }),
        Some("5"),
        Some("5"),
        None,
        None,
    );

    assert_eq!(
        vec![
            t("bills.match.same_merchant"),
            t("bills.match.exact_amount")
        ],
        found
    );
}

#[test]
fn no_signals_at_all_yields_no_reasons() {
    setup();
    assert!(reasons(&Value::Null, None, None, None, None).is_empty());
    assert!(reasons(&json!({}), None, None, None, None).is_empty());
}

// The bar exists to show a paycheck divided three ways.
#[test]
fn a_healthy_period_divides_into_due_reserved_and_safe() {
    setup();
    let plan = period(
        dec("1200"),
        dec("357.48"),
        dec("338.12"),
        PeriodOptions::default(),
    );

    let segments = helper::paycheck_allocation_segments(&plan);
    assert_eq!(
        vec![Segment::Due, Segment::Reserved, Segment::Safe],
        segments.iter().map(|(key, _)| *key).collect::<Vec<_>>()
    );
    assert!((segments[0].1 - dec("29.79")).abs() < dec("0.01"));
}

// Rounding three shares to two places can leave the track a hair short.
#[test]
fn segments_always_add_up_to_exactly_100() {
    setup();
    for (income, due, reserved) in [
        ("1200", "357.48", "338.12"),
        ("1000", "333.33", "333.33"),
        ("999.99", "333.33", "0"),
    ] {
        let plan = period(
            dec(income),
            dec(due),
            dec(reserved),
            PeriodOptions::default(),
        );
        let segments = helper::paycheck_allocation_segments(&plan);
        let total: Decimal = segments.iter().map(|(_, value)| *value).sum();

        assert_eq!(
            Decimal::from(100),
            total,
            "{income}/{due}/{reserved} did not fill the track"
        );
    }
}

// Dividing a short period three ways would draw a safe slice out of money that is not there.
#[test]
fn a_short_period_reads_as_covered_and_short_never_as_safe() {
    setup();
    let plan = period(dec("500"), dec("400"), dec("300"), PeriodOptions::default());

    let segments = helper::paycheck_allocation_segments(&plan);

    assert_eq!(
        vec![Segment::Covered, Segment::Short],
        segments.iter().map(|(key, _)| *key).collect::<Vec<_>>()
    );
    let total: Decimal = segments.iter().map(|(_, value)| *value).sum();
    assert_eq!(Decimal::from(100), total);
    assert!((segments[0].1 - dec("71.43")).abs() < dec("0.01"));
}

#[test]
fn a_window_with_no_income_has_no_bar_at_all() {
    setup();
    let plan = period(
        dec("0"),
        dec("28.71"),
        dec("695.62"),
        PeriodOptions::default(),
    );

    assert!(helper::paycheck_allocation_segments(&plan).is_empty());
}

// The covered bridge earns nothing, so its bar measures the window's bills against the cash on hand.
#[test]
fn a_covered_bridge_divides_its_cash_into_due_and_left() {
    setup();
    let plan = period(
        dec("0"),
        dec("150"),
        dec("0"),
        PeriodOptions {
            leading: true,
            cash_on_hand: Some(dec("5000")),
            ..PeriodOptions::default()
        },
    );

    let segments = helper::paycheck_bridge_segments(&plan);
    assert_eq!(
        vec![Segment::Due, Segment::Left],
        segments.iter().map(|(key, _)| *key).collect::<Vec<_>>()
    );
    assert_eq!(dec("3.00"), segments[0].1);
    assert_eq!(dec("97.00"), segments[1].1);
}

// Unknown is not zero: with no balance there is nothing to divide.
#[test]
fn a_bridge_with_an_unknown_balance_has_no_bar() {
    setup();
    let plan = period(
        dec("0"),
        dec("150"),
        dec("0"),
        PeriodOptions {
            leading: true,
            ..PeriodOptions::default()
        },
    );

    assert!(helper::paycheck_bridge_segments(&plan).is_empty());
}

#[test]
fn a_zero_part_is_dropped_rather_than_drawn_as_a_hairline() {
    setup();
    let plan = period(
        dec("1200"),
        dec("0"),
        dec("338.12"),
        PeriodOptions::default(),
    );

    assert_eq!(
        vec![Segment::Reserved, Segment::Safe],
        helper::paycheck_allocation_segments(&plan)
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>()
    );
}

// "Paycheck" is an assumption. A declared income series can be a pension or an invoice.
#[test]
fn a_period_is_headed_by_the_income_that_opens_it() {
    setup();
    let plan = period(
        dec("1200"),
        dec("0"),
        dec("0"),
        PeriodOptions {
            sources: vec!["Frito Lay".to_owned()],
            ..PeriodOptions::default()
        },
    );

    assert_eq!(
        format!("{} · Frito Lay", l_date(plan.starts_on, "short")),
        helper::paycheck_period_heading(&plan),
        "the date leads, because the timeline is read down its date anchors"
    );
}

#[test]
fn two_sources_on_one_day_are_counted_not_merged_into_one_name() {
    setup();
    let plan = period(
        dec("1400"),
        dec("0"),
        dec("0"),
        PeriodOptions {
            sources: vec!["Frito Lay".to_owned(), "Side work".to_owned()],
            ..PeriodOptions::default()
        },
    );

    assert!(contains_ci(
        &helper::paycheck_period_heading(&plan),
        "2 income sources"
    ));
}

// A cycle settled after its due date stayed "overdue" forever in the first version of this label.
#[test]
fn a_settled_cycle_is_not_overdue() {
    setup();
    let row = row_on(today() - Duration::days(20), OccurrenceStatus::Paid, |_| {});

    let label = helper::occurrence_due_label(&row, today());

    assert!(contains_ci(&label, "was due"));
    assert!(
        !contains_ci(&label, "overdue"),
        "a paid cycle cannot also be late"
    );
}

#[test]
fn skipped_and_missed_cycles_read_the_same_way() {
    setup();
    for status in [OccurrenceStatus::Skipped, OccurrenceStatus::Missed] {
        let row = row_on(today() - Duration::days(20), status, |_| {});

        assert!(
            !contains_ci(&helper::occurrence_due_label(&row, today()), "overdue"),
            "a {status:?} cycle is closed, so it is not still running late"
        );
    }
}

#[test]
fn an_open_cycle_past_its_due_date_is_still_overdue() {
    setup();
    let row = row_on(
        today() - Duration::days(20),
        OccurrenceStatus::Scheduled,
        |_| {},
    );

    assert!(
        contains_ci(&helper::occurrence_due_label(&row, today()), "overdue"),
        "the overdue case must survive: that is the one the label exists for"
    );
}

// derived_state only calls a cycle overdue once its grace has run out.
#[test]
fn a_cycle_inside_its_grace_period_is_not_labelled_overdue() {
    setup();
    let row = row_on(
        today() - Duration::days(1),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    assert_eq!(
        DerivedState::Due,
        row.derived_state(today()),
        "precondition: still inside grace"
    );

    let label = helper::occurrence_due_label(&row, today());

    assert!(!contains_ci(&label, "overdue"));
    assert!(contains_ci(&label, "due"));
}

// An every-2-years bill's current cycle can be a year or more out.
#[test]
fn a_cycle_due_in_another_year_names_the_year() {
    setup();
    let on = d(2026, 9, 25);
    let later = row_on(d(2028, 9, 1), OccurrenceStatus::Scheduled, |_| {});
    let soon = row_on(d(2026, 10, 5), OccurrenceStatus::Scheduled, |_| {});

    assert!(
        helper::occurrence_due_label(&later, on)
            .contains(&l_date(d(2028, 9, 1), "short_with_year"))
    );
    assert!(helper::occurrence_due_label(&soon, on).contains(&l_date(d(2026, 10, 5), "short")));
    assert!(!helper::occurrence_due_label(&soon, on).contains("2026"));
}

#[test]
fn a_cycle_past_its_grace_is_still_labelled_overdue() {
    setup();
    let row = row_on(
        today() - Duration::days(30),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    assert_eq!(
        DerivedState::Overdue,
        row.derived_state(today()),
        "precondition: grace exhausted"
    );

    assert!(contains_ci(
        &helper::occurrence_due_label(&row, today()),
        "overdue"
    ));
}

// --- What a bill row says ---

// First true wins. A paused bill's leftover reads Paused, and lateness outranks a price change.
#[test]
fn a_row_gives_the_first_reason_that_applies_paused_first() {
    setup();
    let mut row = row_on(
        today() - Duration::days(30),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    row.price_changes = vec![price_change(&row.series, dec("10"), dec("12"))];
    row.confirmed = dec("5");

    row.series.status = RecurringStatus::Inactive;
    assert_eq!(
        t("bills.attention.paused"),
        helper::attention_reason(&row, true, today()).unwrap_or_default()
    );

    row.series.status = RecurringStatus::Active;
    assert_eq!(
        Some(t("bills.attention.needs_review")),
        helper::attention_reason(&row, true, today())
    );
    assert_eq!(
        Some(t("bills.attention.partial")),
        helper::attention_reason(&row, false, today())
    );

    row.confirmed = Decimal::ZERO;
    assert_eq!(
        Some(format!(
            "<span class=\"text-destructive\">{}</span>",
            t_with("bills.attention.overdue", &[("count", &30)])
        )),
        helper::attention_reason(&row, false, today())
    );
}

// The notices file anything under a tenth as a smaller change, so the row holds the same line.
#[test]
fn amount_changed_needs_a_shift_of_a_tenth_or_more() {
    setup();
    let mut row = row_on(
        today() + Duration::days(5),
        OccurrenceStatus::Scheduled,
        |_| {},
    );

    row.price_changes = vec![price_change(&row.series, dec("100"), dec("109.99"))];
    assert_eq!(
        None,
        helper::attention_reason(&row, false, today()),
        "just under a tenth"
    );

    row.price_changes = vec![price_change(&row.series, dec("100"), dec("110"))];
    assert_eq!(
        Some(t("bills.attention.amount_changed")),
        helper::attention_reason(&row, false, today()),
        "a tenth"
    );
}

// One order in every section, and the line truncates from the end, so the facts you can do without
// come last.
#[test]
fn a_rows_subline_reads_autopay_reason_progress_debt_payment_schedule_account() {
    setup();
    let mut row = row_on(
        today() + Duration::days(5),
        OccurrenceStatus::Scheduled,
        |series| {
            series.autopay = true;
            series.bill_type = BillType::Installment;
            series.end_mode = kernel::models::EndMode::AfterCount;
            series.end_after_count = Some(12);
            series.destination_account_id = Some(uuid::Uuid::new_v4());
        },
    );
    row.price_changes = vec![price_change(&row.series, dec("10"), dec("12"))];
    row.account_name = Some("Credit Card".to_owned());
    let facts = [
        t("bills.attention.amount_changed"),
        t_with(
            "bills.installment_progress",
            &[("done_plus_one", &1), ("total", &12)],
        ),
        t("bills.debt_payment"),
        helper::frequency_label(&row),
        t_with("bills.paid_from", &[("account", &"Credit Card")]),
    ];

    assert_eq!(
        std::iter::once(t("recurring_transactions.pay_action.autopay"))
            .chain(facts.iter().cloned())
            .collect::<Vec<_>>()
            .join(" · "),
        helper::row_subline(&row, false, ctx(true))
    );

    // A paused bill isn't charging, so it drops Autopay.
    row.series.status = RecurringStatus::Inactive;
    let mut expected = vec![t("bills.attention.paused")];
    expected.extend(facts[1..].iter().cloned());
    assert_eq!(
        expected.join(" · "),
        helper::row_subline(&row, false, ctx(true))
    );
}

// A plan settled in full still lists its last row this month, which read "Payment 13 of 12".
#[test]
fn installment_progress_stops_at_the_plans_last_payment() {
    setup();
    let mut plan = row_on(today(), OccurrenceStatus::Scheduled, |series| {
        series.bill_type = BillType::Installment;
        series.end_after_count = Some(12);
    });
    plan.paid_count = 4;
    assert_eq!(
        Some(t_with(
            "bills.installment_progress",
            &[("done_plus_one", &5), ("total", &12)]
        )),
        helper::installment_progress_label(&plan)
    );
    plan.paid_count = 12;
    assert_eq!(
        Some(t_with(
            "bills.installment_progress",
            &[("done_plus_one", &12), ("total", &12)]
        )),
        helper::installment_progress_label(&plan)
    );

    let no_plan = row_on(today(), OccurrenceStatus::Scheduled, |_| {});
    assert_eq!(None, helper::installment_progress_label(&no_plan));
}

// The red sits on the overdue reason, not the whole line.
#[test]
fn only_the_overdue_reason_is_red() {
    setup();
    let mut row = row_on(
        today() - Duration::days(30),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    let reason = t_with("bills.attention.overdue", &[("count", &30)]);

    assert!(
        helper::row_subline(&row, false, ctx(false))
            .contains(&format!("<span class=\"text-destructive\">{reason}</span>"))
    );

    assert!(
        helper::row_subline(&row, true, ctx(false)).contains(&t("bills.attention.needs_review"))
    );
    assert!(!helper::row_subline(&row, true, ctx(false)).contains("text-destructive"));

    row.confirmed = dec("5");
    assert!(helper::row_subline(&row, false, ctx(false)).contains(&t("bills.attention.partial")));
    assert!(!helper::row_subline(&row, false, ctx(false)).contains("text-destructive"));
    row.confirmed = Decimal::ZERO;

    row.series.status = RecurringStatus::Inactive;
    assert!(!helper::row_subline(&row, false, ctx(false)).contains("text-destructive"));
}

// The drawer, the bill's page and the payment drawer print this label; a paused bill's must not say overdue.
#[test]
fn a_leftover_of_a_bill_that_isnt_active_leads_with_the_bills_status_not_overdue() {
    setup();
    for status in [RecurringStatus::Inactive, RecurringStatus::Ended] {
        let mut row = row_on(
            today() - Duration::days(30),
            OccurrenceStatus::Scheduled,
            |_| {},
        );
        row.series.status = status;
        let label = helper::occurrence_due_label(&row, today());
        let key = format!("recurring_transactions.status.{}", status.as_str());

        assert!(label.starts_with(&t(&key)), "{label}");
        assert!(label.contains(&helper::upcoming_date(
            today() - Duration::days(30),
            today()
        )));
        assert!(!contains_ci(&label, "overdue"));
    }
}

// The rail is 56px wide, so "Jan 03, 2027" wrapped mid-date there.
#[test]
fn the_rail_puts_another_years_date_on_two_lines() {
    setup();
    let on = d(2026, 10, 16);
    let next_year = row_on(d(2027, 1, 3), OccurrenceStatus::Scheduled, |_| {});
    let this_year = row_on(d(2026, 11, 3), OccurrenceStatus::Scheduled, |_| {});

    let rail = helper::rail_date(&next_year, on);
    assert!(rail.starts_with(&l_date(d(2027, 1, 3), "short")), "{rail}");
    assert!(rail.contains("<span class=\"block text-subdued\">2027</span>"));
    assert_eq!(
        l_date(d(2026, 11, 3), "short"),
        helper::rail_date(&this_year, on)
    );
}

// derived_state, the overdue count and Next up all judge a snoozed bill by the date it was snoozed to.
#[test]
fn a_snoozed_row_shows_the_date_it_was_snoozed_to() {
    setup();
    let on = d(2026, 12, 28);
    let mut row = row_on(on, OccurrenceStatus::Scheduled, |_| {});
    row.occurrence.snoozed_until = Some(d(2027, 1, 4));

    assert_eq!(
        l_date(d(2027, 1, 4), "short_with_year"),
        helper::row_date(&row, on)
    );
    let rail = helper::rail_date(&row, on);
    assert!(rail.starts_with(&l_date(d(2027, 1, 4), "short")), "{rail}");
    assert!(rail.contains("<span class=\"block text-subdued\">2027</span>"));
}

// Missing keys fall back to English silently, so every locale must carry the keys the rows use.
#[test]
fn every_locale_with_row_reasons_has_paused_a_bare_partial_and_a_bare_debt_payment() {
    setup();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../locales/bills");
    let mut locales: Vec<String> = fs::read_dir(dir)
        .expect("the bills locale folder")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".yml").map(str::to_string)
        })
        .collect();
    locales.sort();
    assert!(locales.contains(&"en".to_string()));

    for locale in &locales {
        for key in [
            "bills.attention.paused",
            "bills.attention.partial",
            "bills.debt_payment",
        ] {
            let value = kernel::i18n::t_in(locale, key);
            assert!(
                !value.is_empty() && value != key,
                "{locale} is missing {key}"
            );
        }
        let partial = kernel::i18n::t_in(locale, "bills.attention.partial");
        assert!(
            !partial.contains("%{"),
            "{locale}'s Partial still interpolates"
        );
        let debt = kernel::i18n::t_in(locale, "bills.debt_payment");
        assert!(
            !debt.starts_with(|c: char| c.is_whitespace() || c == '·'),
            "{locale}'s Debt payment still leads with a separator"
        );
    }
}

// --- Prepared-data helpers ---

#[test]
fn pay_period_markers_land_on_the_first_row_of_each_period_with_its_summed_total() {
    setup();
    let period = (d(2026, 9, 1), d(2026, 9, 14));
    let rows = [
        amount_row("Rent", "2150", d(2026, 9, 2)),
        amount_row("Power", "80", d(2026, 9, 10)),
        amount_row("Later", "10", d(2026, 9, 20)),
    ];

    let markers = helper::pay_period_markers(&rows, &[period], &rows);

    assert_eq!(vec![rows[0].occurrence.id], marker_keys(&markers));
    assert_eq!(dec("2230"), markers[0].1.due_total);
    assert_eq!(0, markers[0].1.period);
}

// The list is in rail order, so a bill snoozed into the next pay period sits under that period's marker.
#[test]
fn a_snoozed_rows_pay_period_is_the_one_it_was_snoozed_into() {
    setup();
    let this_week = (d(2026, 9, 15), d(2026, 9, 21));
    let next_week = (d(2026, 9, 22), d(2026, 9, 28));
    let mut gym = amount_row("Gym", "40", d(2026, 9, 17));
    gym.occurrence.snoozed_until = Some(d(2026, 9, 24));
    let rows = [
        amount_row("Rent", "900", d(2026, 9, 16)),
        gym,
        amount_row("Power", "80", d(2026, 9, 25)),
    ];

    let markers = helper::pay_period_markers(&rows, &[this_week, next_week], &rows);

    assert_eq!(
        vec![rows[0].occurrence.id, rows[1].occurrence.id],
        marker_keys(&markers)
    );
    assert_eq!(dec("900"), markers[0].1.due_total);
    assert_eq!(dec("120"), markers[1].1.due_total);
}

#[test]
fn a_pay_period_running_past_the_month_counts_the_bills_due_after_it() {
    setup();
    let period = (d(2026, 10, 26), d(2026, 11, 20));
    let rent = amount_row("Rent", "900", d(2026, 10, 28));
    let counted = [
        rent.clone(),
        amount_row("Power", "80", d(2026, 11, 5)),
        amount_row("Gym", "40", d(2026, 11, 25)),
    ];

    let markers = helper::pay_period_markers(std::slice::from_ref(&rent), &[period], &counted);

    assert_eq!(vec![rent.occurrence.id], marker_keys(&markers));
    assert_eq!(dec("980"), markers[0].1.due_total);
}

// The conversion into the family currency happens when the rows are loaded (`data::rows_for`); a
// row with no rate arrives with no converted amount and is left out of the total.
#[test]
fn a_pay_period_total_converts_each_bill_into_the_family_currency_and_leaves_out_one_with_no_rate()
{
    setup();
    let period = (d(2026, 10, 26), d(2026, 11, 20));
    let rent = amount_row("Rent", "900", d(2026, 10, 28));
    let mut gym = amount_row("Gym", "40", d(2026, 11, 2));
    gym.converted_expected = Some(dec("80"));
    let mut tax = amount_row("Tax", "500", d(2026, 11, 9));
    tax.converted_expected = None;
    let counted = [rent.clone(), gym, tax];

    let markers = helper::pay_period_markers(std::slice::from_ref(&rent), &[period], &counted);

    assert_eq!(dec("980"), markers[0].1.due_total);
}

#[test]
fn no_pay_periods_means_no_markers() {
    setup();
    let rows = [amount_row("Rent", "1", today())];

    assert!(helper::pay_period_markers(&rows, &[], &rows).is_empty());
}

#[test]
fn month_progress_divides_paid_overdue_and_upcoming_out_of_one_total() {
    setup();
    let progress: MonthProgress = helper::month_progress(dec("50"), dec("50"), dec("25"));

    assert_eq!(dec("100"), progress.total);
    assert_eq!(dec("50"), progress.paid_pct);
    assert_eq!(dec("25"), progress.overdue_pct);
    assert_eq!(dec("25"), progress.upcoming_pct);
}

#[test]
fn an_empty_month_draws_no_bar() {
    setup();
    let progress = helper::month_progress(Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);

    assert_eq!(Decimal::ZERO, progress.total);
    assert_eq!(Decimal::ZERO, progress.paid_pct);
}

#[test]
fn overdue_money_never_claims_more_of_the_bar_than_what_remains() {
    setup();
    let progress = helper::month_progress(dec("80"), dec("20"), dec("500"));

    assert_eq!(dec("20"), progress.overdue_pct);
    assert_eq!(Decimal::ZERO, progress.upcoming_pct);
}

#[test]
fn matcher_hints_strip_blanks_and_cast_the_tolerance() {
    setup();
    let hinted = series(|row| {
        row.matcher_hints =
            json!({ "name_aliases": ["PEPSICO", ""], "learned_tolerance_pct": "7.5" });
    });

    let hints = helper::matcher_hints(&hinted);

    assert_eq!(vec!["PEPSICO".to_string()], hints.aliases);
    assert_eq!(dec("7.5"), hints.learned_pct);
}

#[test]
fn matcher_hints_expose_the_detected_name_when_one_was_stored() {
    setup();
    let hinted = series(|row| row.matcher_hints = json!({ "detected_name": "NETFLIX.COM" }));

    assert_eq!(
        Some("NETFLIX.COM".to_string()),
        helper::matcher_hints(&hinted).detected_name
    );
}

#[test]
fn matcher_hints_expose_the_bank_reference_when_one_was_stored() {
    setup();
    let with = series(|row| row.matcher_hints = json!({ "bank_reference": "VN 4711" }));
    let without = series(|row| row.matcher_hints = json!({}));

    assert_eq!(
        Some("VN 4711".to_string()),
        helper::matcher_hints(&with).reference
    );
    assert_eq!(None, helper::matcher_hints(&without).reference);
}

#[test]
fn matcher_hints_report_reference_only_only_when_a_reference_is_set() {
    setup();
    let both = series(|row| {
        row.matcher_hints = json!({ "bank_reference": "VN 4711", "reference_only": true });
    });
    let flag_alone = series(|row| row.matcher_hints = json!({ "reference_only": true }));

    assert!(helper::matcher_hints(&both).reference_only);
    assert!(!helper::matcher_hints(&flag_alone).reference_only);
}

#[test]
fn matcher_hints_leave_the_detected_name_none_when_none_was_stored() {
    setup();
    let hinted = series(|row| row.matcher_hints = json!({}));

    assert_eq!(None, helper::matcher_hints(&hinted).detected_name);
}

#[test]
fn matcher_hints_hide_the_detected_name_for_merchant_backed_bills() {
    setup();
    let hinted = series(|row| {
        row.merchant_id = Some(uuid::Uuid::new_v4());
        row.matcher_hints = json!({ "detected_name": "NETFLIX.COM" });
    });

    assert_eq!(None, helper::matcher_hints(&hinted).detected_name);
}

#[test]
fn plan_sections_split_the_bridge_from_the_timeline_and_pick_the_warning_state() {
    setup();
    let short_bridge = period(
        dec("0"),
        dec("400"),
        dec("0"),
        PeriodOptions {
            leading: true,
            cash_on_hand: Some(dec("100")),
            ..PeriodOptions::default()
        },
    );
    let regular = period(
        dec("1200"),
        dec("300"),
        dec("100"),
        PeriodOptions::default(),
    );
    let plan = [short_bridge.clone(), regular.clone()];

    let sections = helper::paycheck_plan_sections(&plan);

    assert_eq!(1, sections.periods.len());
    assert_eq!(regular.income, sections.periods[0].income);
    assert_eq!(
        short_bridge.obligation_total,
        sections
            .shortfall
            .map(|p| p.obligation_total)
            .unwrap_or_default()
    );
    assert!(sections.bridge_note.is_none());
}

#[test]
fn a_covered_bridge_with_items_becomes_the_quiet_note_not_the_warning() {
    setup();
    let covered = period(
        dec("0"),
        dec("50"),
        dec("0"),
        PeriodOptions {
            leading: true,
            cash_on_hand: Some(dec("500")),
            items: 1,
            ..PeriodOptions::default()
        },
    );
    let plan = [covered.clone()];

    let sections = helper::paycheck_plan_sections(&plan);

    assert!(sections.shortfall.is_none());
    assert!(sections.bridge_note.is_some());
}

#[test]
fn a_bridge_with_unknown_cash_renders_neither_cash_dependent_state() {
    setup();
    let unknown = period(
        dec("0"),
        dec("50"),
        dec("0"),
        PeriodOptions {
            leading: true,
            items: 1,
            ..PeriodOptions::default()
        },
    );
    let plan = [unknown];

    let sections = helper::paycheck_plan_sections(&plan);

    assert!(sections.shortfall.is_none());
    assert!(sections.bridge_note.is_none());
}

#[test]
fn no_plan_yields_empty_sections() {
    setup();
    let sections = helper::paycheck_plan_sections(&[]);

    assert!(sections.periods.is_empty());
    assert!(sections.bridge.is_none());
    assert!(sections.shortfall.is_none());
    assert!(sections.bridge_note.is_none());
}

// --- The row's one verb: present only when the bill needs you now. ---

#[test]
fn a_paused_bills_leftover_row_offers_no_verb_even_overdue() {
    setup();
    let leftover = row_on(
        today() - Duration::days(10),
        OccurrenceStatus::Scheduled,
        |series| {
            series.status = RecurringStatus::Inactive;
        },
    );
    assert_eq!(
        DerivedState::Overdue,
        leftover.derived_state(today()),
        "precondition: past its grace"
    );

    assert_eq!(None, helper::row_verb(&leftover, false, today()));
    assert_eq!(None, helper::row_verb(&leftover, true, today()));
}

#[test]
fn a_settled_row_offers_no_verb_even_with_a_pending_match() {
    setup();
    for status in [
        OccurrenceStatus::Paid,
        OccurrenceStatus::Skipped,
        OccurrenceStatus::Missed,
    ] {
        let row = row_on(today() - Duration::days(10), status, |_| {});
        assert_eq!(
            None,
            helper::row_verb(&row, false, today()),
            "a {status:?} row has nothing left to chase"
        );
    }
    // Needs review still asks about the match; the row doesn't.
    let paid = row_on(today() - Duration::days(10), OccurrenceStatus::Paid, |_| {});
    assert_eq!(None, helper::row_verb(&paid, true, today()));
}

#[test]
fn a_pending_match_is_reviewed_whatever_the_date() {
    setup();
    let upcoming = row_on(
        today() + Duration::days(20),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    assert_eq!(
        DerivedState::Upcoming,
        upcoming.derived_state(today()),
        "precondition: outside its window"
    );

    assert_eq!(
        Some(Verb::ReviewMatch),
        helper::row_verb(&upcoming, true, today())
    );
}

#[test]
fn a_partial_row_inside_its_window_offers_add_payment() {
    setup();
    for due in [today(), today() - Duration::days(10)] {
        let row = partial_row(due, |_| {});
        assert_eq!(
            Some(Verb::AddPayment),
            helper::row_verb(&row, false, today()),
            "due {due}"
        );
    }
}

#[test]
fn a_partial_row_outside_its_window_offers_no_verb() {
    setup();
    let row = partial_row(today() + Duration::days(20), |_| {});

    assert_eq!(None, helper::row_verb(&row, false, today()));
}

#[test]
fn an_autopay_bill_on_schedule_offers_no_verb_portal_or_not() {
    setup();
    for due in [today(), today() + Duration::days(20)] {
        for payment_url in [None, Some("https://pay.example.com")] {
            let row = row_on(due, OccurrenceStatus::Scheduled, |series| {
                series.autopay = true;
                series.payment_url = payment_url.map(str::to_string);
            });
            assert_eq!(
                None,
                helper::row_verb(&row, false, today()),
                "due {due}, portal {payment_url:?}"
            );
        }
    }
}

#[test]
fn a_pending_match_or_a_partial_payment_outranks_autopay() {
    setup();
    let autopay = |series: &mut kernel::models::RecurringTransaction| {
        series.autopay = true;
        series.payment_url = Some("https://pay.example.com".to_owned());
    };
    let pending = row_on(today(), OccurrenceStatus::Scheduled, autopay);
    assert_eq!(
        Some(Verb::ReviewMatch),
        helper::row_verb(&pending, true, today())
    );

    let partial = partial_row(today(), autopay);
    assert_eq!(
        Some(Verb::AddPayment),
        helper::row_verb(&partial, false, today())
    );
}

// Overdue means the charge autopay promised never showed up.
#[test]
fn an_autopay_bill_past_its_grace_is_chased_like_any_other() {
    setup();
    let with_portal = row_on(
        today() - Duration::days(10),
        OccurrenceStatus::Scheduled,
        |series| {
            series.autopay = true;
            series.payment_url = Some("https://pay.example.com".to_owned());
        },
    );
    let without = row_on(
        today() - Duration::days(10),
        OccurrenceStatus::Scheduled,
        |series| {
            series.autopay = true;
        },
    );

    assert_eq!(
        Some(Verb::Pay),
        helper::row_verb(&with_portal, false, today())
    );
    assert_eq!(
        Some(Verb::FindPayment),
        helper::row_verb(&without, false, today())
    );
}

#[test]
fn a_bill_inside_its_window_offers_pay_with_a_portal_and_find_payment_without_one() {
    setup();
    for due in [today(), today() - Duration::days(10)] {
        let with_portal = row_on(due, OccurrenceStatus::Scheduled, |series| {
            series.payment_url = Some("https://pay.example.com".to_owned());
        });
        let without = row_on(due, OccurrenceStatus::Scheduled, |_| {});

        assert_eq!(
            Some(Verb::Pay),
            helper::row_verb(&with_portal, false, today()),
            "due {due}"
        );
        assert_eq!(
            Some(Verb::FindPayment),
            helper::row_verb(&without, false, today()),
            "due {due}"
        );
    }
}

#[test]
fn an_upcoming_bill_offers_no_verb_pay_included() {
    setup();
    let with_portal = row_on(
        today() + Duration::days(20),
        OccurrenceStatus::Scheduled,
        |series| {
            series.payment_url = Some("https://pay.example.com".to_owned());
        },
    );
    let without = row_on(
        today() + Duration::days(20),
        OccurrenceStatus::Scheduled,
        |_| {},
    );

    assert_eq!(None, helper::row_verb(&with_portal, false, today()));
    assert_eq!(None, helper::row_verb(&without, false, today()));
}

// The drawer is the only way into unlinking a payment, reopening a cycle or paying by hand.
#[test]
fn the_drawer_always_offers_a_verb() {
    setup();
    let paid = row_on(today() - Duration::days(10), OccurrenceStatus::Paid, |_| {});
    let upcoming = row_on(
        today() + Duration::days(20),
        OccurrenceStatus::Scheduled,
        |_| {},
    );
    let autopay = row_on(today(), OccurrenceStatus::Scheduled, |series| {
        series.autopay = true;
        series.payment_url = Some("https://pay.example.com".to_owned());
    });
    let portal = row_on(today(), OccurrenceStatus::Scheduled, |series| {
        series.payment_url = Some("https://pay.example.com".to_owned());
    });
    let leftover = row_on(
        today() - Duration::days(10),
        OccurrenceStatus::Scheduled,
        |series| {
            series.status = RecurringStatus::Inactive;
        },
    );
    let partial = partial_row(today() + Duration::days(20), |_| {});

    assert_eq!(Verb::ManagePayments, helper::drawer_verb(&paid, false));
    assert_eq!(Verb::ReviewMatch, helper::drawer_verb(&upcoming, true));
    assert_eq!(Verb::AddPayment, helper::drawer_verb(&partial, false));
    for (label, row) in [
        ("upcoming", &upcoming),
        ("autopay", &autopay),
        ("portal", &portal),
        ("paused", &leftover),
    ] {
        assert_eq!(
            Verb::FindPayment,
            helper::drawer_verb(row, false),
            "{label}"
        );
    }
}
