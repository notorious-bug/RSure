//! Port of the calendar, history, paycheck and pay-period tests of Sure's
//! `test/controllers/bills_controller_test.rb` (WS-23b, task P2d), with the same fixtures and
//! expectations. The overview, All bills and drawer tests live in `bills_controller_test.rs`.

#[path = "common/p2d.rs"]
mod p2d;
#[path = "common/p3.rs"]
mod p3;

use axum::http::StatusCode;
use chrono::{Datelike, Duration, NaiveDate};
use feat_recurring::engine::paycheck_planner::{PaycheckPlanner, Period};
use feat_recurring::engine::recurrence_rule::RecurrenceRule;
use feat_recurring::engine::series_create;
use feat_recurring::web::bills::paycheck::PLAN_PERIODS;
use kernel::models::{
    BillType, Family, Frequency, OccurrenceStatus, RecurringOccurrence, RecurringStatus,
    RecurringTransaction,
};
use p2d::*;
use p3::{contains_text, count, enable_preview, family_of, has_text, label, nested_count};
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

const ADMIN: &str = "family_admin";

fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// `I18n.t(key)` in the test's locale.
fn t(key: &str) -> String {
    kernel::i18n::t(key)
}

/// `I18n.l(date, format: :short)`.
fn short(date: NaiveDate) -> String {
    kernel::i18n::l_date(date, "short")
}

/// `Date.current.strftime("%B %Y")`-style month label.
fn month_label(date: NaiveDate) -> String {
    date.format("%B %Y").to_string()
}

/// `recurring_occurrence_path(occurrence)`.
fn occurrence_path(occurrence: Uuid) -> String {
    format!("/recurring_occurrences/{occurrence}")
}

/// `series.recurring_occurrences.find_by!(due_on:)`.
async fn occurrence_due_on(bills: &Bills, series: Uuid, due: NaiveDate) -> RecurringOccurrence {
    sqlx::query_as::<_, RecurringOccurrence>(
        "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on = $2",
    )
    .bind(series)
    .bind(due)
    .fetch_one(&*bills.db)
    .await
    .expect("an occurrence due that day")
}

/// The outer HTML of every element matching `selector`.
fn elements(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    document
        .select(&selector)
        .map(|element| element.html())
        .collect()
}

/// Sure's `assert_select "[data-paycheck-bridge] [data-paycheck-item]", text: /.../` on an item:
/// the outer HTML of the first `item` element containing `text`.
fn item_with_text(html: &str, item: &str, text: &str) -> Option<String> {
    elements(html, item)
        .into_iter()
        .find(|element| element.contains(text))
}

struct Setup {
    bills: Bills,
    client: Client,
    family: Uuid,
}

/// Sure's `setup`: the admin with the preview flag, the family's series cleared, and a session.
async fn setup() -> Setup {
    let bills = Bills::new().await;
    enable_preview(&bills.db, ADMIN).await;
    let family = family_of(&bills.db, ADMIN).await;
    bills.clear_series(family).await;
    let client = bills.sign_in(ADMIN).await;
    Setup {
        bills,
        client,
        family,
    }
}

// --- calendar -------------------------------------------------------------------------------------

#[tokio::test]
async fn the_calendar_renders_the_month_grid_with_paid_and_overdue_states() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let first = today.with_day(1).expect("first of month");
    let paid_bill = s
        .bills
        .create_bill(family, "Paid on time", dec("40"), |row| {
            row.expected_day_of_month = 5;
        })
        .await;
    let paid_occurrence =
        occurrence_due_on(&s.bills, paid_bill.id, first + Duration::days(4)).await;
    s.bills.allocate(&paid_occurrence, dec("40")).await;

    let overdue_day = std::cmp::max(today - Duration::days(6), first);
    s.bills
        .create_bill(family, "Still owed", dec("60"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(today, 2);
            row.next_expected_date = overdue_day;
        })
        .await;

    let html = body(s.client.get("/bills?view=calendar").await).await;

    assert!(html.contains("Paid on time"));
    assert!(html.contains("Still owed"));
    assert!(html.contains(&month_label(today)));
}

// The totals and the feed links used to sit loose on the page background, either side of the grid's card.
#[tokio::test]
async fn the_calendar_holds_its_totals_and_its_feed_links_on_the_grids_surface() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("100"), |row| {
            row.expected_day_of_month = 5;
        })
        .await;

    let response = s.client.get("/bills?view=calendar").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(contains_text(
        &html,
        "section.bg-surface-inset h2",
        &t("bills.index.title")
    ));
    assert!(contains_text(
        &html,
        "section.bg-surface-inset div.bg-container p",
        "$100.00"
    ));
    assert!(has_text(
        &html,
        "section.bg-surface-inset div.bg-container a",
        &t("bills.calendar.subscribe_ical")
    ));
    assert!(has_text(
        &html,
        "section.bg-surface-inset div.bg-container button",
        &t("bills.calendar.reset_feed")
    ));
}

// The calendar loads paused bills too, and painted a paused bill's leftover as a red overdue chip.
#[tokio::test]
async fn the_calendar_paints_a_paused_bills_leftover_neutral() {
    let s = setup().await;
    let family = s.family;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + Duration::days(14));
    let late_day = first + Duration::days(4);
    let active = s
        .bills
        .create_bill(family, "Active late", dec("60"), |row| {
            row.expected_day_of_month = late_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late_day;
        })
        .await;
    let paused = s
        .bills
        .create_bill(family, "Paused late", dec("61"), |row| {
            row.expected_day_of_month = late_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late_day;
        })
        .await;
    s.bills.mark_inactive(paused.id).await;
    let active_chip = occurrence_path(occurrence_due_on(&s.bills, active.id, late_day).await.id);
    let paused_chip = occurrence_path(occurrence_due_on(&s.bills, paused.id, late_day).await.id);

    let response = s.client.get("/bills?view=calendar").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(has_chip(&html, "a.text-destructive", &active_chip));
    assert!(has_chip(&html, "a.text-primary", &paused_chip));
    assert!(!has_chip(&html, "a.text-destructive", &paused_chip));
}

/// `assert_select "a.<class>[href=?]", path`.
fn has_chip(html: &str, selector: &str, href: &str) -> bool {
    count(html, &format!("{selector}[href=\"{href}\"]")) > 0
}

#[tokio::test]
async fn the_calendar_materializes_a_far_future_month_on_demand() {
    let s = setup().await;
    s.bills
        .create_bill(s.family, "Forward bill", dec("25"), |_| {})
        .await;
    let today = s.bills.today();
    let target = today
        .checked_add_months(chrono::Months::new(6))
        .and_then(|date| date.with_day(1))
        .expect("a month six ahead");

    let html = body(
        s.client
            .get(&format!(
                "/bills?view=calendar&month={}",
                target.format("%Y-%m")
            ))
            .await,
    )
    .await;

    assert!(html.contains("Forward bill"));
}

#[tokio::test]
async fn the_calendar_caps_forward_navigation() {
    let s = setup().await;
    s.bills
        .create_bill(s.family, "Some bill", dec("25"), |_| {})
        .await;
    let today = s.bills.today();
    let beyond = today
        .checked_add_months(chrono::Months::new(30))
        .expect("a month thirty ahead")
        .format("%Y-%m")
        .to_string();

    let html = body(
        s.client
            .get(&format!("/bills?view=calendar&month={beyond}"))
            .await,
    )
    .await;

    let limit_month = today
        .checked_add_months(chrono::Months::new(13))
        .and_then(|date| date.with_day(1))
        .expect("the month thirteen ahead");
    assert!(html.contains(&month_label(limit_month)));
}

// --- pay period markers ---------------------------------------------------------------------------

#[tokio::test]
async fn a_pay_period_marker_totals_the_bills_due_after_the_months_end() {
    let s = setup().await;
    let family = s.family;
    s.bills.travel_to(d(2026, 10, 23));
    for day in [21_u32, 26] {
        let payday = d(2026, 10, day);
        s.bills
            .create_bill_on(
                family,
                &format!("Paycheck {day}"),
                dec("-1840"),
                Some(label("depository")),
                |row| {
                    row.bill_type = kernel::models::BillType::Income;
                    row.manual = true;
                    row.expected_day_of_month = day as i32;
                    row.anchor_date = Some(payday);
                    row.last_occurrence_date = payday;
                    row.next_expected_date = next_month(payday);
                },
            )
            .await;
    }
    s.bills
        .create_bill(family, "Rent", dec("900"), |row| {
            row.expected_day_of_month = 28;
            row.next_expected_date = d(2026, 10, 28);
        })
        .await;
    s.bills
        .create_bill(family, "Power", dec("80"), |row| {
            row.expected_day_of_month = 5;
            row.next_expected_date = d(2026, 11, 5);
        })
        .await;

    let html = body(s.client.get("/bills").await).await;

    let expected = kernel::i18n::t_with(
        "bills.pay_period.due_before_date",
        &[("amount", &"$980.00"), ("date", &short(d(2026, 11, 21)))],
    );
    assert!(html.contains(&expected), "{expected}");
}

/// `date.next_month` (the same day next month, clamped to the month's length).
fn next_month(date: NaiveDate) -> NaiveDate {
    date.checked_add_months(chrono::Months::new(1))
        .expect("a month ahead")
}

// Keyed on the occurrence's own overdue? (grace included), not on a raw past date.
#[tokio::test]
async fn only_an_occurrence_past_its_grace_is_marked_overdue() {
    let s = setup().await;
    let family = s.family;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + Duration::days(14));
    let today = s.bills.today();
    s.bills.set_depository_balance(family, dec("5000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(family, "Late Gym", dec("40"), today - Duration::days(5))
        .await;
    s.bills
        .declare_bill(family, "Grace Water", dec("60"), today - Duration::days(1))
        .await;
    s.bills
        .declare_bill(
            family,
            "Curbside Cuts",
            dec("150"),
            today + Duration::days(2),
        )
        .await;
    s.bills
        .declare_bill(
            family,
            "Next Period Phone",
            dec("70"),
            today + Duration::days(8),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert_eq!(
        3,
        count(&html, "[data-paycheck-bridge] [data-paycheck-item]")
    );
    assert_eq!(
        1,
        count(&html, "[data-paycheck-overdue]"),
        "one row is past its grace; the in-grace, upcoming and next-period rows are not overdue"
    );
    let late_gym = item_with_text(
        &html,
        "[data-paycheck-bridge] [data-paycheck-item]",
        "Late Gym",
    )
    .expect("the late gym row");
    assert!(
        contains_text(
            &late_gym,
            "[data-paycheck-overdue]",
            &t("bills.paycheck.item_overdue")
        ),
        "the late gym row says it is overdue"
    );
}

// --- paycheck -------------------------------------------------------------------------------------

/// `RecurringTransaction::PaycheckPlanner.new(@family, user:).plan`, at the page's three periods.
async fn planned(bills: &Bills, family: Uuid) -> Vec<Period> {
    let row: Family = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family)
        .fetch_one(&*bills.db)
        .await
        .expect("the family");
    PaycheckPlanner::new(&*bills.db, &row, bills.today())
        .plan(PLAN_PERIODS)
        .await
        .expect("a plan")
        .unwrap_or_default()
}

/// `@family.accounts.where(accountable_type: "Depository").update_all(balance:)`.
async fn set_balances(bills: &Bills, family: Uuid, balance: Decimal) {
    bills.set_depository_balance(family, balance).await;
}

/// `ApplicationController.helpers.format_money(Money.new(amount, @family.currency))`.
fn money_string(amount: Decimal) -> String {
    ui::helpers::format_money(Some(&kernel::money::Money::new(amount, "USD"))).unwrap_or_default()
}

/// `series.update_columns(...)`/`update!(manual:)`: a one-column write the page reads.
async fn set_manual(bills: &Bills, series: Uuid, manual: bool) {
    sqlx::query("UPDATE recurring_transactions SET manual = $2 WHERE id = $1")
        .bind(series)
        .bind(manual)
        .execute(&*bills.db)
        .await
        .expect("series updated");
}

/// `declare_scheduled_income` / `declare_weekly_bill`: a series with a recurrence rule. The Ruby
/// builds the occurrences again once the rule exists; here the rule is part of the create, which
/// yields the same occurrences.
async fn declare_with_rule(
    bills: &Bills,
    family: Uuid,
    row: RecurringTransaction,
    rule: RecurrenceRule,
) -> RecurringTransaction {
    let mut row = row;
    row.family_id = family;
    row.id = Uuid::new_v4();
    let rules = [rule.to_row(Uuid::new_v4(), row.id, bills.now())];
    series_create::create(&bills.db, bills.clock(), &mut row, &rules)
        .await
        .expect("series creates");
    row
}

/// The `series` shape `declare_scheduled_income` and `declare_weekly_bill` share.
fn rule_series(
    bills: &Bills,
    name: &str,
    amount: Decimal,
    bill_type: BillType,
    dedup: &str,
) -> RecurringTransaction {
    let today = bills.today();
    RecurringTransaction {
        account_id: Some(label("depository")),
        name: Some(name.to_owned()),
        amount,
        bill_type,
        currency: "USD".to_owned(),
        dedup_scope: dedup.to_owned(),
        status: RecurringStatus::Active,
        manual: true,
        last_occurrence_date: today - Duration::days(7),
        next_expected_date: today,
        expected_day_of_month: i32::try_from(today.day()).unwrap_or(1),
        created_at: bills.now(),
        updated_at: bills.now(),
        ..series(|_| {})
    }
}

/// `declare_scheduled_income(frequency:, weekday:, day_of_month:)`.
async fn declare_scheduled_income(
    bills: &Bills,
    family: Uuid,
    frequency: Frequency,
    weekday: Option<i32>,
    day_of_month: Option<i32>,
) -> RecurringTransaction {
    let mut row = rule_series(
        bills,
        "Payday",
        dec("-1200"),
        BillType::Income,
        "payday--1200",
    );
    if let Some(day) = day_of_month {
        row.expected_day_of_month = day;
    }
    let rule = RecurrenceRule {
        frequency,
        interval: 1,
        day_of_month,
        weekday,
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    };
    declare_with_rule(bills, family, row, rule).await
}

/// `declare_weekly_bill`: a weekly rent of 400 on today's weekday.
async fn declare_weekly_bill(bills: &Bills, family: Uuid) -> RecurringTransaction {
    let row = rule_series(bills, "Rent", dec("400"), BillType::Bill, "rent-400");
    let rule = RecurrenceRule {
        frequency: Frequency::Weekly,
        interval: 1,
        day_of_month: None,
        weekday: Some(bills.today().weekday().num_days_from_sunday() as i32),
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    };
    declare_with_rule(bills, family, row, rule).await
}

/// The text of the first `span` in the row whose link goes to `href`, from the link's nearest
/// `div` (`assert_select("a[href=?]", path).first.ancestors("div").first.at_css("span")`).
fn row_span_text(html: &str, href: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let link = scraper::Selector::parse(&format!("a[href=\"{href}\"]")).ok()?;
    let anchor = document.select(&link).next()?;
    let row = anchor
        .ancestors()
        .filter_map(scraper::ElementRef::wrap)
        .find(|element| element.value().name() == "div")?;
    let span = scraper::Selector::parse("span").ok()?;
    let found = row.select(&span).next()?;
    Some(found.text().collect::<String>().trim().to_string())
}

/// Each allocation bar of the page with the classes of its segments and of the legend swatches of
/// its section, as the Ruby reads them (`bar.css("div")` and `section.css("[data-paycheck-legend-swatch]")`).
fn allocation_bars(html: &str) -> Vec<(Vec<String>, Vec<String>)> {
    let document = scraper::Html::parse_document(html);
    let bar = scraper::Selector::parse("section div.flex[role=img]").expect("a selector");
    let segment = scraper::Selector::parse("div").expect("a selector");
    let swatch = scraper::Selector::parse("[data-paycheck-legend-swatch]").expect("a selector");
    document
        .select(&bar)
        .map(|bar| {
            let segments = bar
                .select(&segment)
                .map(|element| {
                    element
                        .value()
                        .attr("class")
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
            let section = bar
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .find(|element| element.value().name() == "section");
            let swatches = section
                .map(|section| {
                    section
                        .select(&swatch)
                        .map(|element| {
                            element
                                .value()
                                .attr("class")
                                .unwrap_or_default()
                                .split_whitespace()
                                .find(|class| class.starts_with("bg-"))
                                .unwrap_or_default()
                                .to_string()
                        })
                        .collect()
                })
                .unwrap_or_default();
            (segments, swatches)
        })
        .collect()
}

#[tokio::test]
async fn the_paycheck_view_prompts_for_income_then_plans_around_it() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;

    let response = s.client.get("/bills?view=paycheck").await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(
        body(response)
            .await
            .contains(&t("bills.paycheck.empty.title"))
    );

    let payday = s.bills.today() + Duration::days(3);
    s.bills
        .declare_income(family, "Paycheck", dec("-1840"), payday)
        .await;

    let response = s.client.get("/bills?view=paycheck").await;
    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&short(payday)));
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.paycheck.period_source",
        &[("source", &"Paycheck")]
    )));
    assert!(html.contains("Rent"));
    assert!(html.contains(&t("bills.paycheck.safe_after_bills")));
}

#[tokio::test]
async fn the_paycheck_view_survives_a_lone_paycheck_landing_today() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let series = s
        .bills
        .declare_income(family, "Paycheck", dec("-1840"), today)
        .await;
    s.bills.clear_occurrences_after(series.id, today).await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(
        body(response)
            .await
            .contains(&t("bills.paycheck.empty.title"))
    );
}

// Due and reserved are separate figures; a combined bills figure must not appear anywhere.
#[tokio::test]
async fn the_paycheck_view_states_due_and_reserved_separately_and_never_their_sum() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let payday = today + Duration::days(3);
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), payday)
        .await;
    s.bills
        .declare_bill(family, "Streaming", dec("20"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(
            family,
            "Insurance",
            dec("1500"),
            payday + Duration::days(31),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.paycheck.due_this_period")));
    assert!(html.contains(&t("bills.paycheck.reserved_ahead")));
    assert!(html.contains(&t("bills.paycheck.safe_after_bills")));

    let paycheck = planned(&s.bills, family)
        .await
        .into_iter()
        .find(|period| period.income > Decimal::ZERO)
        .expect("a paycheck period");
    assert!(paycheck.due_total > Decimal::ZERO);
    assert!(paycheck.reserved_total > Decimal::ZERO);
    assert!(html.contains(&money_string(paycheck.due_total)));
    assert!(html.contains(&money_string(paycheck.reserved_total)));

    // The combined figure has no label left to render under.
    let locale = kernel::i18n::current_locale();
    assert!(!kernel::i18n::has_key(
        &locale,
        "bills.paycheck.bills_that_period"
    ));
    assert!(!kernel::i18n::has_key(
        &locale,
        "bills.paycheck.obligations_line"
    ));
}

// The breakdown is the allocation bar's legend: a period that isn't short gives each figure a swatch
// in its segment's colour, so the bar reads without a second key.
#[tokio::test]
async fn the_paycheck_breakdown_keys_each_figure_to_its_allocation_bar_segment() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let payday = today + Duration::days(3);
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), payday)
        .await;
    s.bills
        .declare_bill(family, "Streaming", dec("20"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(
            family,
            "Insurance",
            dec("1500"),
            payday + Duration::days(31),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let bars = allocation_bars(&body(response).await);
    assert_eq!(2, bars.len());
    for (segments, swatches) in &bars {
        assert_eq!(segments, swatches);
    }
    assert_eq!(vec!["bg-inverse", "bg-subdued", "bg-success"], bars[0].0);
}

// A short period's bar splits into what the paycheck covers and what it is short. Only the
// shortfall is a figure in the breakdown, so only it gets a swatch.
#[tokio::test]
async fn a_short_paycheck_keys_only_its_shortfall_to_the_allocation_bar() {
    let s = setup().await;
    let family = s.family;
    let payday = s.bills.today() + Duration::days(3);
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), payday)
        .await;
    s.bills
        .declare_bill(family, "Rent", dec("2000"), payday + Duration::days(1))
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let bars = allocation_bars(&body(response).await);
    let (segments, swatches) = bars.first().expect("a bar").clone();
    assert_eq!(vec!["bg-subdued", "bg-destructive"], segments);
    assert_eq!(vec!["bg-destructive"], swatches);
}

// The window before the first payday has no income to allocate, so it is reported above the timeline
// as a warning, not drawn as a pay period with an empty paycheck.
#[tokio::test]
async fn the_gap_before_the_first_payday_is_a_banner_not_a_period_in_the_timeline() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("100")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(4))
        .await;
    s.bills
        .declare_bill(
            family,
            "Watson Property",
            dec("2150"),
            today + Duration::days(3),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let plan = planned(&s.bills, family).await;
    let bridge = plan
        .iter()
        .find(|period| period.bridge())
        .expect("a bridge window");

    assert!(html.contains(&t("bills.paycheck.shortfall_label")));
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.paycheck.shortfall_amount",
        &[("amount", &money_string(bridge.shortfall()))]
    )));
    assert!(html.contains(&t("bills.paycheck.shortfall_largest")));
    assert!(html.contains("Watson Property"));
    assert!(html.contains(&t("bills.paycheck.review_plan")));

    // The timeline holds one entry per real paycheck and no empty-paycheck row.
    assert!(plan.iter().filter(|period| !period.bridge()).count() > 0);
    let before_next = kernel::i18n::t_with(
        "bills.paycheck.before_next_paycheck",
        &[("date", &short(bridge.ends_on + Duration::days(1)))],
    );
    assert!(
        !html.contains(&before_next),
        "the leading window is reported by the banner, not drawn as a pay period"
    );
    assert!(
        !html.to_lowercase().contains("set-aside") && !html.to_lowercase().contains("set aside"),
        "nothing on this page asks the user to perform the planner's own bookkeeping"
    );
}

// The strip read the stored next_expected_date while the plan read occurrences, so one series could
// name two different next paydays on one screen.
#[tokio::test]
async fn the_income_strip_names_the_same_payday_the_plan_does() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let payday = today + Duration::days(6);
    let income = s
        .bills
        .declare_income(family, "Frito Lay", dec("-1200"), payday)
        .await;
    sqlx::query("UPDATE recurring_transactions SET next_expected_date = $2 WHERE id = $1")
        .bind(income.id)
        .bind(today - Duration::days(1))
        .execute(&*s.bills.db)
        .await
        .expect("column updated");

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.paycheck.income_next_payday",
        &[("date", &short(payday))]
    )));
    assert!(
        !html.contains(&short(today - Duration::days(1))),
        "the stale column date must not appear anywhere on the page"
    );
}

// The schedule was a bare disclosure; it is a card now, like the pulse on the overview.
#[tokio::test]
async fn the_income_schedule_sits_on_a_card() {
    let s = setup().await;
    s.bills
        .declare_income(
            s.family,
            "Frito Lay",
            dec("-1200"),
            s.bills.today() + Duration::days(6),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(contains_text(
        &html,
        "details.bg-container.rounded-xl.shadow-border-xs > summary",
        &t("bills.paycheck.income_section_title")
    ));
}

// An auto-detected inflow sat in the list looking exactly like a real payday source.
#[tokio::test]
async fn income_the_planner_cannot_use_says_so() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(3))
        .await;
    let detected = s
        .bills
        .declare_income(
            family,
            "To Car Vault",
            dec("-0.01"),
            today + Duration::days(2),
        )
        .await;
    set_manual(&s.bills, detected.id, false).await;
    // Something to cover, or the page is the all-clear state and no period renders a heading.
    s.bills
        .declare_bill(family, "Streaming", dec("20"), today + Duration::days(5))
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.paycheck.income_detected")));
    assert!(html.contains(&short(today + Duration::days(3))));
    assert!(
        html.contains(&kernel::i18n::t_with(
            "bills.paycheck.period_source",
            &[("source", &"Frito Lay")]
        )),
        "the declared source heads the period, so the detected one two days earlier cannot have sliced it"
    );
}

// Four cards each saying "nothing due" is not a better way to say that everything is covered.
#[tokio::test]
async fn an_income_schedule_with_nothing_to_cover_renders_one_state_not_empty_cards() {
    let s = setup().await;
    s.bills
        .declare_income(
            s.family,
            "Frito Lay",
            dec("-1200"),
            s.bills.today() + Duration::days(3),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.paycheck.all_clear.title")));
    assert!(!html.contains(&t("bills.paycheck.reserved_ahead")));
}

#[tokio::test]
async fn the_paycheck_view_lists_declared_income_with_an_edit_affordance() {
    let s = setup().await;
    let family = s.family;
    let payday = s.bills.today() + Duration::days(3);
    let income = s
        .bills
        .declare_income(family, "Paycheck", dec("-1840"), payday)
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.paycheck.income_section_title")));
    assert!(html.contains(&format!("/recurring_transactions/{}/edit", income.id)));
    assert!(
        html.contains(&format!("/bills/{}", income.id)),
        "income opens the same drawer as bills for pause and delete"
    );
}

#[tokio::test]
async fn weekly_income_marks_pay_periods_inside_the_month() {
    let s = setup().await;
    let family = s.family;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + Duration::days(9));
    let weekday = s.bills.today().weekday().num_days_from_sunday() as i32;
    declare_scheduled_income(&s.bills, family, Frequency::Weekly, Some(weekday), None).await;
    declare_weekly_bill(&s.bills, family).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(
        has_due_before(&html),
        "a weekly paycheck should mark its period inside the month"
    );
}

#[tokio::test]
async fn monthly_income_leaves_the_month_undivided() {
    let s = setup().await;
    let family = s.family;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + Duration::days(9));
    let day = s.bills.today().day() as i32;
    declare_scheduled_income(&s.bills, family, Frequency::Monthly, None, Some(day)).await;
    declare_weekly_bill(&s.bills, family).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(
        !has_due_before(&html),
        "one paycheck a month does not subdivide the month, so nothing should be marked"
    );
}

#[tokio::test]
async fn no_declared_income_leaves_the_month_undivided() {
    let s = setup().await;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + Duration::days(9));
    declare_weekly_bill(&s.bills, s.family).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(!has_due_before(&html));
}

/// `/due before [A-Z][a-z]{2} \d+/`: a pay-period marker in the page.
fn has_due_before(html: &str) -> bool {
    let needle = "due before ";
    html.match_indices(needle).any(|(at, _)| {
        let rest = &html[at + needle.len()..];
        let mut chars = rest.chars();
        let month_ok = matches!(chars.next(), Some(c) if c.is_ascii_uppercase())
            && matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
            && matches!(chars.next(), Some(c) if c.is_ascii_lowercase());
        month_ok
            && rest[3..]
                .strip_prefix(' ')
                .is_some_and(|day| day.starts_with(|c: char| c.is_ascii_digit()))
    })
}

// The bridge is filtered out of the timeline, and only a shortfall earned a banner, so a bill due
// before payday that the cash comfortably covered appeared nowhere on the page built to answer what
// is due before payday.
#[tokio::test]
async fn a_covered_bridge_window_still_shows_what_is_due_before_payday() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("5000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(
            family,
            "Curbside Cuts",
            dec("150"),
            today + Duration::days(2),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.paycheck.bridge_label")));
    assert!(html.contains("Curbside Cuts"));
    assert!(
        !html.contains(&t("bills.paycheck.shortfall_label")),
        "the cash covers it, so nothing is short"
    );
}

#[tokio::test]
async fn a_covered_bridge_is_never_rendered_as_a_timeline_row() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("5000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(
            family,
            "Curbside Cuts",
            dec("150"),
            today + Duration::days(2),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        !html.contains("-$150.00"),
        "a timeline row prints income minus obligations, which is a deficit on a window that earns nothing"
    );
}

// The strip printed a name and an amount only, so a bill due last week and the same bill next month
// read as one entry listed twice. Its rows also opened the bill drawer while the same bill in a
// period card opened the occurrence drawer.
#[tokio::test]
async fn the_covered_bridge_shows_each_bills_due_date_and_opens_its_occurrence() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("5000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    let due = today + Duration::days(2);
    let bill = s
        .bills
        .declare_bill(family, "Curbside Cuts", dec("150"), due)
        .await;
    let occurrence = occurrence_due_on(&s.bills, bill.id, due).await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let items = elements(&html, "[data-paycheck-bridge] [data-paycheck-item]");
    assert_eq!(1, items.len());
    let item = &items[0];
    assert!(has_text(item, "[data-paycheck-item-date]", &short(due)));
    assert!(has_text(
        item,
        &format!(
            "a[href=\"{}\"][data-turbo-frame=drawer]",
            occurrence_path(occurrence.id)
        ),
        "Curbside Cuts"
    ));
}

// Keyed on the occurrence's own overdue? (grace included), not on a raw past date.
#[tokio::test]
async fn the_covered_bridge_lists_five_bills_and_folds_the_rest_away() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("50000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    for index in 0..7 {
        s.bills
            .declare_bill(
                family,
                &format!("Bill {index}"),
                dec(&(100 + index).to_string()),
                today + Duration::days(1 + (index % 3)),
            )
            .await;
    }

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert_eq!(
        7,
        nested_count(&html, "[data-paycheck-bridge]", "[data-paycheck-item]")
    );
    assert_eq!(
        2,
        nested_count(
            &html,
            "[data-paycheck-bridge]",
            "details [data-paycheck-item]"
        )
    );
    assert!(contains_text(
        &html,
        "[data-paycheck-bridge] details summary",
        &kernel::i18n::t_with("bills.paycheck.bridge_show_more", &[("count", &2_i64)])
    ));
}

#[tokio::test]
async fn the_covered_bridge_reports_what_is_left_after_its_bills() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("5000")).await;
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(5))
        .await;
    s.bills
        .declare_bill(
            family,
            "Curbside Cuts",
            dec("150"),
            today + Duration::days(2),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let plan = planned(&s.bills, family).await;
    let bridge = plan
        .iter()
        .find(|period| period.bridge())
        .expect("a bridge window");
    let left = kernel::i18n::t_with(
        "bills.paycheck.bridge_left",
        &[(
            "amount",
            &money_string(bridge.cash_after_obligations().expect("a known balance")),
        )],
    );

    assert!(has_text(&html, "[data-paycheck-bridge] *", &left));
    assert_eq!(
        1,
        nested_count(&html, "[data-paycheck-bridge]", "[role=img][aria-label]")
    );
    assert!(
        !html.contains(&t("bills.paycheck.review_plan")),
        "the covered strip sits inside the plan, so a link back to the plan goes nowhere new"
    );
}

// The income plan files a bill snoozed past payday under that payday.
#[tokio::test]
async fn the_income_plan_files_a_bill_snoozed_past_payday_under_that_payday() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    set_balances(&s.bills, family, dec("0")).await;
    sqlx::query("UPDATE accounts SET balance = $2 WHERE id = $1")
        .bind(label("depository"))
        .bind(dec("100"))
        .execute(&*s.bills.db)
        .await
        .expect("balance set");
    s.bills
        .declare_income(family, "Frito Lay", dec("-1200"), today + Duration::days(3))
        .await;
    let power = s
        .bills
        .declare_bill(family, "Power Co", dec("120"), today - Duration::days(6))
        .await;
    let occurrence = s.bills.first_open_occurrence_of(power.id).await;
    s.bills
        .snooze(occurrence.id, today + Duration::days(7))
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(!html.contains(&t("bills.paycheck.shortfall_label")));
    let row = row_span_text(&html, &occurrence_path(occurrence.id)).expect("the snoozed row");
    assert_eq!(short(today + Duration::days(7)), row);
}

/// Sure's `the paycheck view offers its AI chips only with a plan`: the chips and the review button
/// are AI-only.
#[tokio::test]
#[ignore = "out of scope (AI): the paycheck view's AI chips and the review button"]
async fn the_paycheck_view_offers_its_ai_chips_only_with_a_plan() {}

// The income plan half of the eyebrow test; the overview half is in bills_controller_test.rs.
#[tokio::test]
async fn the_income_plan_labels_things_with_one_eyebrow_style() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;
    s.bills
        .declare_income(
            family,
            "Paycheck",
            dec("-1840"),
            s.bills.today() + Duration::days(3),
        )
        .await;

    let response = s.client.get("/bills?view=paycheck").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(count(&html, "main .uppercase") >= 1);
    assert_eq!(
        0,
        count(&html, "main [class~='tracking-wide']"),
        "the income plan still tracks an eyebrow"
    );
}

// --- the drawer's history frame -------------------------------------------------------------------

/// What the drawer's lazy frame fetches (`get_bill_history`).
async fn history_frame(client: &Client, bill: Uuid) -> String {
    let frame = format!("history_recurring_transaction_{bill}");
    let response = client
        .get_with(
            &format!("/bills/{bill}?display=history"),
            &[("Turbo-Frame", frame.as_str())],
        )
        .await;
    assert_eq!(StatusCode::OK, status(&response));
    body(response).await
}

/// `assert_select selector, text: text` counted: the elements whose text is exactly `text`.
fn count_text(html: &str, selector: &str, text: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    let wanted = text.split_whitespace().collect::<Vec<_>>().join(" ");
    document
        .select(&selector)
        .filter(|element| {
            element
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                == wanted
        })
        .count()
}

/// `bills.bank_reference`/`reference_only`/`matcher_hints` writes: Sure keeps these in the
/// `matcher_hints` JSON, so a test merges the keys it sets.
async fn merge_hints(bills: &Bills, series: Uuid, hints: serde_json::Value) {
    let current: serde_json::Value =
        sqlx::query_scalar("SELECT matcher_hints FROM recurring_transactions WHERE id = $1")
            .bind(series)
            .fetch_one(&*bills.db)
            .await
            .expect("hints read");
    let mut merged = current.as_object().cloned().unwrap_or_default();
    for (key, value) in hints.as_object().cloned().unwrap_or_default() {
        merged.insert(key, value);
    }
    sqlx::query("UPDATE recurring_transactions SET matcher_hints = $2 WHERE id = $1")
        .bind(series)
        .bind(serde_json::Value::Object(merged))
        .execute(&*bills.db)
        .await
        .expect("hints written");
}

#[tokio::test]
async fn the_drawer_says_which_payment_note_identifies_the_bill_only_when_one_is_set() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Strom", dec("80"), |_| {})
        .await;
    let line = t_with_reference("VN 4711");

    let html = history_frame(&s.client, bill.id).await;
    assert_eq!(
        0,
        count_containing(&html, "p.text-xs.text-secondary", &line)
    );

    merge_hints(&s.bills, bill.id, json!({ "bank_reference": "VN 4711" })).await;
    let html = history_frame(&s.client, bill.id).await;
    assert_eq!(1, count_text(&html, "p.text-xs.text-secondary", &line));
}

#[tokio::test]
async fn a_reference_only_bills_drawer_shows_the_reference_line_and_no_name_pill_or_name_rules() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Strom", dec("80"), |_| {})
        .await;
    merge_hints(
        &s.bills,
        bill.id,
        json!({
            "name_aliases": ["EXAMPLE"],
            "bank_reference": "VN 4711",
            "reference_only": true,
        }),
    )
    .await;

    let html = history_frame(&s.client, bill.id).await;

    assert_eq!(
        1,
        count_text(
            &html,
            "p.text-xs.text-secondary",
            &kernel::i18n::t_with(
                "bills.detail.rule_reference_only",
                &[("reference", &"VN 4711")]
            ),
        )
    );
    assert_eq!(
        0,
        count_text(
            &html,
            "p.text-xs.text-secondary",
            &kernel::i18n::t_with("bills.detail.rule_aliases", &[("names", &"EXAMPLE")]),
        )
    );
    assert_eq!(0, count_text(&html, "span", "Strom"));
}

#[tokio::test]
async fn the_drawer_names_the_detected_bill_only_when_it_differs_from_the_bills_name() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Netflix", dec("15"), |_| {})
        .await;
    merge_hints(&s.bills, bill.id, json!({ "detected_name": "NETFLIX.COM" })).await;
    let line = kernel::i18n::t_with("bills.detail.rule_detected", &[("name", &"NETFLIX.COM")]);

    let html = history_frame(&s.client, bill.id).await;
    assert_eq!(1, count_text(&html, "p.text-xs.text-secondary", &line));

    sqlx::query("UPDATE recurring_transactions SET name = $2 WHERE id = $1")
        .bind(bill.id)
        .bind("NETFLIX.COM")
        .execute(&*s.bills.db)
        .await
        .expect("name updated");
    let html = history_frame(&s.client, bill.id).await;
    assert_eq!(0, count_text(&html, "p.text-xs.text-secondary", &line));
}

/// `I18n.t("bills.detail.rule_reference", reference:)`.
fn t_with_reference(reference: &str) -> String {
    kernel::i18n::t_with("bills.detail.rule_reference", &[("reference", &reference)])
}

/// `assert_select selector, text: /text/` counted: the elements whose text contains `text`.
fn count_containing(html: &str, selector: &str, text: &str) -> usize {
    count_text_by(html, selector, |element_text| element_text.contains(text))
}

fn count_text_by(html: &str, selector: &str, matches: impl Fn(&str) -> bool) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    document
        .select(&selector)
        .filter(|element| {
            let text = element.text().collect::<Vec<_>>().join(" ");
            matches(&text.split_whitespace().collect::<Vec<_>>().join(" "))
        })
        .count()
}

#[tokio::test]
async fn the_drawer_loads_the_bills_history_and_analytics_lazily() {
    // The drawer half (the lazy frame's src and the aggregates waiting for it) is in
    // bills_controller_test.rs; this is the history frame's contents.
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let past = s
        .bills
        .insert_cycle(&bill, months_before(s.bills.today(), 2))
        .await;
    s.bills.allocate(&past, dec("78.50")).await;

    let html = history_frame(&s.client, bill.id).await;

    assert!(html.contains(&format!("id=\"history_recurring_transaction_{}\"", bill.id)));
    assert!(html.contains(&t("bills.detail.history")));
    assert!(html.contains(&t("bills.detail.ytd")));
    assert!(html.contains("$78.50"));
}

// The average sat beside per-year totals that are sums of real payments. Expected $80 twice, really
// charged $76 and $78: the average is $77, a figure that appears nowhere if the estimates are averaged.
#[tokio::test]
async fn bill_analytics_average_what_was_charged_not_what_was_expected() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    for (months_ago, charged) in [(3, dec("76")), (2, dec("78"))] {
        let due = months_before(s.bills.today(), months_ago);
        let occurrence = s.bills.insert_cycle(&bill, due).await;
        s.bills.allocate(&occurrence, charged).await;
        assert_eq!(
            OccurrenceStatus::Paid,
            s.bills.occurrence(occurrence.id).await.status,
            "each charge is inside tolerance and should settle the cycle"
        );
    }

    let html = history_frame(&s.client, bill.id).await;

    assert!(html.contains("$77.00"));
}

// History names what paid each cycle: the payment when there was one, a count when it took several.
// A match still waiting on review paid nothing, so it is neither named nor counted.
#[tokio::test]
async fn history_names_what_paid_each_settled_cycle() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let single = s
        .bills
        .insert_cycle(&bill, months_before(s.bills.today(), 3))
        .await;
    let split = s
        .bills
        .insert_cycle(&bill, months_before(s.bills.today(), 2))
        .await;
    let autopay = p3::entry(
        &s.bills.db,
        label("depository"),
        single.due_on,
        dec("80"),
        "POWER CO AUTOPAY",
        None,
        None,
    )
    .await;
    p3::allocate(
        &s.bills.db,
        family,
        single.id,
        Some(autopay.id),
        Some(dec("80")),
        None,
    )
    .await
    .expect("the payment allocated");
    let refund = p3::entry(
        &s.bills.db,
        label("depository"),
        single.due_on,
        dec("80"),
        "POWER CO REFUND",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, single.id, refund.id).await;
    s.bills.allocate(&split, dec("40")).await;
    s.bills.allocate(&split, dec("40")).await;
    for occurrence in [&single, &split] {
        assert_eq!(
            OccurrenceStatus::Paid,
            s.bills.occurrence(occurrence.id).await.status,
            "both cycles must be settled to be history"
        );
    }

    let html = history_frame(&s.client, bill.id).await;

    let paid = t("recurring_occurrences.history_status.paid");
    assert!(has_text(&html, "p", &format!("{paid} · POWER CO AUTOPAY")));
    assert!(has_text(
        &html,
        "p",
        &format!(
            "{paid} · {}",
            kernel::i18n::t_with("bills.detail.payment_count", &[("count", &2_i64)])
        )
    ));
    assert!(
        !html.contains("POWER CO REFUND"),
        "a pending match paid nothing"
    );
}

// History is the only list of cycles older than this month, and the payment drawer it points into is
// the only place a payment can be unlinked. Rows were static text, so a past payment was a dead end.
#[tokio::test]
async fn every_settled_cycle_in_history_opens_the_payment_drawer_for_its_own_cycle() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let today = s.bills.today();
    let paid = s.bills.insert_cycle(&bill, months_before(today, 2)).await;
    let skipped = s.bills.insert_cycle(&bill, months_before(today, 3)).await;
    feat_recurring::engine::occurrence::skip(&s.bills.db, family, skipped.id, s.bills.clock())
        .await
        .expect("cycle skipped");
    let missed = s.bills.insert_cycle(&bill, months_before(today, 4)).await;
    feat_recurring::engine::occurrence::close(
        &s.bills.db,
        family,
        missed.id,
        OccurrenceStatus::Missed,
        "user",
        s.bills.clock(),
    )
    .await
    .expect("cycle missed");
    s.bills.allocate(&paid, dec("78.50")).await;
    assert_eq!(
        OccurrenceStatus::Paid,
        s.bills.occurrence(paid.id).await.status
    );

    let html = history_frame(&s.client, bill.id).await;

    for occurrence in [&paid, &skipped, &missed] {
        let link = format!(
            "a[data-turbo-frame=drawer][href=\"{}\"]",
            occurrence_path(occurrence.id)
        );
        let anchors = elements(&html, &link);
        let first = anchors
            .first()
            .unwrap_or_else(|| panic!("a link to {}", occurrence.id));
        assert!(has_text(first, "p", &l_long(occurrence.due_on)));
        assert_eq!(1, count(first, "svg"));
    }
}

fn l_long(date: NaiveDate) -> String {
    kernel::i18n::l_date(date, "long")
}

// The drawer's visited-bill tests: a bill visited directly opens over whichever bills view it names.
#[tokio::test]
async fn a_bill_visited_directly_opens_over_whichever_bills_view_it_names() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let src = format!(
        "/bills/{}?display=drawer&occurrence={}",
        bill.id, occurrence.id
    );

    for view in ["all", "calendar", "paycheck"] {
        let response = s
            .client
            .get(&format!(
                "/bills/{}?view={view}&occurrence={}",
                bill.id, occurrence.id
            ))
            .await;

        assert_eq!(StatusCode::OK, status(&response), "{view}");
        let html = body(response).await;
        assert!(has_frame_src(&html, &src), "{view} opens the drawer");
    }
}

// Folding the page into a drawer and a history frame must delete none of it, and neither may repeat
// the other.
#[tokio::test]
async fn the_drawer_and_its_history_keep_every_section_once() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |row| {
            row.notes = Some("Account 4821".to_owned());
        })
        .await;
    let past_due = months_before(today, 2);
    let past = s.bills.insert_cycle(&bill, past_due).await;
    let entry = p3::entry(
        &s.bills.db,
        label("depository"),
        past_due,
        dec("78.50"),
        "POWER CO AUTOPAY",
        None,
        None,
    )
    .await;
    p3::allocate(
        &s.bills.db,
        family,
        past.id,
        Some(entry.id),
        Some(dec("78.50")),
        None,
    )
    .await
    .expect("the payment allocated");
    s.bills
        .price_change_on(
            bill.id,
            months_before(today, 3),
            dec("70"),
            dec("80"),
            "detected",
        )
        .await;

    let drawer = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;
    let history = history_frame(&s.client, bill.id).await;

    let everything = [
        "overview",
        "rules",
        "history_title",
        "average",
        "annualized",
        "ytd",
        "upcoming",
        "history",
        "notes",
        "last_account",
        "key_metrics",
        "price_changes",
    ];
    let both = format!("{drawer}{history}");
    let homeless: Vec<&str> = everything
        .iter()
        .copied()
        .filter(|key| !both.contains(&t(&format!("bills.detail.{key}"))))
        .collect();
    assert!(
        homeless.is_empty(),
        "folding the page in must not delete any of it: {homeless:?}"
    );

    let twice: Vec<&str> = everything
        .iter()
        .copied()
        .filter(|key| {
            let text = t(&format!("bills.detail.{key}"));
            drawer.contains(&text) && history.contains(&text)
        })
        .collect();
    assert!(
        twice.is_empty(),
        "the summary and the history must not repeat each other: {twice:?}"
    );

    assert!(history.contains("POWER CO AUTOPAY"));
    assert!(history.contains("$78.50"));
    assert!(history.contains("Account 4821"));

    // Collapsible: the overview opens, the rest wait for a click.
    assert!(has_text(
        &history,
        "details[open] > summary",
        &t("bills.detail.overview")
    ));
    for key in ["upcoming", "history", "notes"] {
        assert!(
            has_text(
                &history,
                "details:not([open]) > summary",
                &t(&format!("bills.detail.{key}"))
            ),
            "{key} is collapsed"
        );
    }
}

/// `assert_select "turbo-frame#drawer[src=?]", path`.
fn has_frame_src(html: &str, src: &str) -> bool {
    count(html, &format!("turbo-frame#drawer[src=\"{src}\"]")) > 0
}
