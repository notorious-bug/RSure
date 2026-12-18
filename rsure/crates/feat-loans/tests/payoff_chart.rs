//! Port of Sure's `test/models/loan/payoff_chart_test.rb`: the payload the loan balance chart draws and
//! the accessible description it quotes.
//!
//! Sure's `Date.new(2027, 1, 15)` is kept as the pinned day, and its relative dates are taken from it.
//! "building the payload does not repeat its lookups per scheduled payment" counts SQL statements and
//! is in `payoff_chart_statements.rs`, a binary of its own so no other test's queries are counted.
mod common;

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Display;
use std::path::Path;

use chrono::{Datelike, Duration, Months, NaiveDate};
use common::*;
use feat_loans::engine::amortization_schedule::{AmortizationSchedule, Payment};
use feat_loans::engine::payoff_chart::{
    ChartPeriod, PayoffChart, PayoffChartPayload, Point, SERIES, WINDOW_KEYS,
};
use feat_loans::loan::Loan;
use kernel::db::Db;
use kernel::i18n;
use kernel::money::round;
use kernel::period::Period;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserializer as _;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use uuid::Uuid;

/// Sure's `@today`.
fn pinned_today() -> NaiveDate {
    date(2027, 1, 15)
}

/// `I18n.t(key)` in English.
fn en(key: &str) -> String {
    i18n::ensure_loaded();
    i18n::t_in("en", key)
}

/// `I18n.t(key, **args)` in English.
fn en_with(key: &str, args: &[(&str, &dyn Display)]) -> String {
    i18n::ensure_loaded();
    i18n::t_in_with("en", key, args)
}

/// `I18n.l(date, format: :long)` in English.
fn long_en(date: NaiveDate) -> String {
    i18n::ensure_loaded();
    i18n::l_date_in("en", date, "long")
}

/// `Period.new(key: "all_time", start_date: Date.new(2020, 1, 1), end_date: @today)`.
fn all_time() -> ChartPeriod {
    ChartPeriod::new(Some("all_time"), date(2020, 1, 1), pinned_today())
}

/// Each bounded window the loan chart offers, with the start the shared period gives it on `@today`.
fn window_starts() -> Vec<(&'static str, NaiveDate)> {
    let today = pinned_today();
    vec![
        (
            "current_month",
            today.with_day(1).expect("the first of the month"),
        ),
        ("last_90_days", today - Duration::days(90)),
        ("current_year", date(2027, 1, 1)),
        ("last_365_days", today - Duration::days(365)),
        ("last_5_years", months_before(today, 60)),
        ("last_10_years", months_before(today, 120)),
    ]
}

fn months_before(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(Months::new(months))
        .expect("a date in range")
}

/// `payload.keys`: the top-level keys of a serialized object, in the order they are written.
fn keys_in_order(json: &str) -> Vec<String> {
    struct Keys;
    impl<'de> Visitor<'de> for Keys {
        type Value = Vec<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<String>, A::Error> {
            let mut keys = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                keys.push(key);
                map.next_value::<IgnoredAny>()?;
            }
            Ok(keys)
        }
    }
    serde_json::Deserializer::from_str(json)
        .deserialize_map(Keys)
        .expect("a JSON object")
}

fn payload_keys(payload: &PayoffChartPayload) -> Vec<String> {
    keys_in_order(&serde_json::to_string(payload).expect("the payload serializes"))
}

fn account_of(loan: &Loan) -> Uuid {
    loan.account.as_ref().expect("the loan has an account").id
}

fn balance_of(loan: &Loan) -> Decimal {
    loan.account
        .as_ref()
        .and_then(|account| account.balance)
        .expect("the account has a balance")
}

fn to_f64(value: Decimal) -> f64 {
    value.to_f64().expect("a decimal converts to a float")
}

fn schedule_of(loan: &Loan) -> AmortizationSchedule {
    loan.amortization_schedule().expect("the loan amortises")
}

/// `loan.reload`: the loan of `account`, read again from the database.
async fn reload(db: &Db, account: Uuid) -> Loan {
    load_loan(db, dylan_family(), account).await
}

/// `Loan::PayoffChart.new(loan, as_of:, period:).payload`, expecting a payload.
async fn chart_payload(
    db: &Db,
    loan: &Loan,
    as_of: NaiveDate,
    period: Option<&ChartPeriod>,
) -> PayoffChartPayload {
    chart_payload_or_none(db, loan, as_of, period)
        .await
        .expect("the chart has a payload")
}

async fn chart_payload_or_none(
    db: &Db,
    loan: &Loan,
    as_of: NaiveDate,
    period: Option<&ChartPeriod>,
) -> Option<PayoffChartPayload> {
    i18n::ensure_loaded();
    let mut chart = PayoffChart::new(loan, as_of, "en");
    if let Some(period) = period {
        chart = chart.with_period(period);
    }
    chart.payload(db).await.expect("the payload builds")
}

/// `Account.create!(..., accountable: Loan.new(...))` with its opening valuation, then
/// `record_balances`: a 500,000 mortgage at 6% from 2026-01-01.
async fn build_loan_with(db: &Db, rate_type: &str, term_months: i32) -> Loan {
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(term_months),
        rate_type: Some(rate_type.to_string()),
        start_date: Some(date(2026, 1, 1)),
        ..LoanAttrs::default()
    };
    let account =
        create_loan_account_with(db, dylan_family(), "Loan", "USD", dec("500000"), &attrs).await;
    add_entry(
        db,
        account,
        "USD",
        &opening_anchor(date(2026, 1, 1), dec("500000")),
    )
    .await;
    record_balances(db, account, date(2026, 1, 1), date(2026, 6, 30), None).await;
    reload(db, account).await
}

/// `build_loan` with its defaults: a fixed loan over 24 months.
async fn build_loan(db: &Db) -> Loan {
    build_loan_with(db, "fixed", 24).await
}

/// `on_contract_loan`: the schedule's balance on `@today`, recorded as the account's balance and history.
async fn on_contract_loan(db: &Db) -> Loan {
    let loan = build_loan(db).await;
    let account = account_of(&loan);
    let scheduled = scheduled_balance_at(&loan, pinned_today());
    set_balance(db, account, scheduled).await;
    record_balances(
        db,
        account,
        date(2026, 1, 1),
        pinned_today(),
        Some(scheduled),
    )
    .await;
    reload(db, account).await
}

/// `older_loan`: a 360-month mortgage drawn down in 2016 and added to the app in 2024.
async fn older_loan(db: &Db) -> Loan {
    let origination = date(2016, 1, 1);
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(360),
        rate_type: Some("fixed".to_string()),
        start_date: Some(origination),
        ..LoanAttrs::default()
    };
    let account =
        create_loan_account_with(db, dylan_family(), "Old Loan", "USD", dec("500000"), &attrs)
            .await;
    add_entry(
        db,
        account,
        "USD",
        &opening_anchor(origination, dec("500000")),
    )
    .await;
    let scheduled = scheduled_balance_at(&reload(db, account).await, pinned_today());
    set_balance(db, account, scheduled).await;
    record_balances(
        db,
        account,
        date(2024, 1, 1),
        pinned_today(),
        Some(scheduled),
    )
    .await;
    reload(db, account).await
}

/// `scheduled_balance_at`: the ending balance of the last payment on or before `date`.
fn scheduled_balance_at(loan: &Loan, date: NaiveDate) -> Decimal {
    let schedule = schedule_of(loan);
    schedule
        .payments()
        .iter()
        .rev()
        .find(|payment| payment.date <= date)
        .expect("a payment on or before the date")
        .ending_balance
        .amount()
}

async fn set_balance(db: &Db, account: Uuid, balance: Decimal) {
    sqlx::query("UPDATE accounts SET balance = $2 WHERE id = $1")
        .bind(account)
        .bind(balance)
        .execute(db)
        .await
        .expect("the balance is set");
}

async fn set_currency(db: &Db, account: Uuid, currency: &str) {
    sqlx::query("UPDATE accounts SET currency = $2 WHERE id = $1")
        .bind(account)
        .bind(currency)
        .execute(db)
        .await
        .expect("the currency is set");
}

/// `account.balances.create!(date:, balance:, currency: "USD", start_cash_balance: balance,
/// flows_factor: -1)`: a liability's recorded balance.
async fn insert_liability_balance(db: &Db, account: Uuid, date: NaiveDate, balance: Decimal) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, currency, start_cash_balance, flows_factor, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $3, -1, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(balance)
    .execute(db)
    .await
    .expect("a balance row");
}

/// `LedgerTestingHelper`-style `record_balances`: one row a month from `from`, following the
/// schedule, then the closing balance on `through` when given.
async fn record_balances(
    db: &Db,
    account: Uuid,
    from: NaiveDate,
    through: NaiveDate,
    closing: Option<Decimal>,
) {
    sqlx::query("DELETE FROM balances WHERE account_id = $1")
        .bind(account)
        .execute(db)
        .await
        .expect("the balances are cleared");
    let loan = reload(db, account).await;
    let schedule = loan.amortization_schedule();
    let rows: &[Payment] = schedule
        .as_ref()
        .map_or(&[], |schedule| schedule.payments());
    let opening = rows
        .iter()
        .rev()
        .find(|payment| payment.date <= from)
        .map_or(dec("500000"), |payment| payment.ending_balance.amount());
    insert_liability_balance(db, account, from, opening).await;
    for row in rows
        .iter()
        .filter(|payment| payment.date > from && payment.date <= through)
    {
        insert_liability_balance(db, account, row.date, row.ending_balance.amount()).await;
    }
    if let Some(closing) = closing {
        insert_liability_balance(db, account, through, closing).await;
    }
}

/// The description's sentence saying each payment's tooltip splits it into principal and interest.
fn composition_sentence() -> String {
    en_with(
        "UI.account.chart.loan.aria_composition",
        &[
            (
                "principal",
                &en("loans.tabs.schedule.principal") as &dyn Display,
            ),
            (
                "interest",
                &en("loans.tabs.schedule.interest") as &dyn Display,
            ),
        ],
    )
}

fn interest_share_clause(rows: &[Payment]) -> String {
    en_with(
        "UI.account.chart.loan.aria_interest_share",
        &[
            ("first", &interest_percent(&rows[..12]) as &dyn Display),
            (
                "last",
                &interest_percent(&rows[rows.len() - 12..]) as &dyn Display,
            ),
        ],
    )
}

/// The interest share of a run of payments, as the description quotes it.
fn interest_percent(rows: &[Payment]) -> i64 {
    let interest: Decimal = rows.iter().map(|row| row.interest.amount()).sum();
    let paid = interest
        + rows
            .iter()
            .map(|row| row.principal.amount())
            .sum::<Decimal>();
    round(interest / paid * Decimal::from(100), 0)
        .to_i64()
        .expect("a percentage fits an integer")
}

/// The top-level keys of a payload with no extra projection, in Sure's order.
const PAYLOAD_KEYS: [&str; 17] = [
    "today",
    "locale",
    "currency",
    "currency_precision",
    "domain_start",
    "domain_end",
    "actual",
    "scheduled",
    "projected",
    "visible",
    "scheduled_payoff_date",
    "projected_payoff_date",
    "months_saved",
    "interest_saved",
    "balloon",
    "labels",
    "aria_description",
];

/// The keys of the `labels` hash, in Sure's order.
const LABEL_KEYS: [&str; 9] = [
    "actual",
    "scheduled",
    "projected",
    "principal",
    "interest",
    "interest_share",
    "principal_share",
    "today",
    "interactive_chart",
];

/// Sure: test/models/loan/payoff_chart_test.rb: "carries the recorded balance, the original schedule and the projection"
#[tokio::test]
async fn carries_the_recorded_balance_the_original_schedule_and_the_projection() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, today, None).await;

    assert!(payload.actual.len() > 1);
    assert!(payload.scheduled.len() > 1);
    assert!(payload.projected.len() > 1);
    assert_eq!(vec!["actual", "scheduled", "projected"], payload.visible);
    assert_eq!(today, payload.today);
    assert_eq!("USD", payload.currency);
    assert!(
        !payload_keys(&payload).contains(&"accelerated".to_string()),
        "the what-if left this tranche (#100 decision 10)"
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the scheduled series is the schedule, opening at origination with the full principal"
#[tokio::test]
async fn the_scheduled_series_is_the_schedule_opening_at_origination_with_the_full_principal() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, today, None).await;
    let schedule = schedule_of(&loan);
    let rows: BTreeMap<NaiveDate, &Payment> = schedule
        .payments()
        .iter()
        .map(|row| (row.date, row))
        .collect();

    assert_eq!(
        loan.origination_date().expect("an origination"),
        payload.scheduled[0].date
    );
    assert_eq!(to_f64(schedule.principal()), payload.scheduled[0].balance);
    for point in payload.scheduled.iter().skip(1) {
        assert_eq!(
            to_f64(rows[&point.date].ending_balance.amount()),
            point.balance,
            "the scheduled point on {} must be the schedule's own row",
            point.date
        );
    }
    assert_eq!(
        schedule.payoff_date().expect("a payoff date"),
        payload.scheduled.last().expect("a last point").date
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the projection opens at today's real balance"
#[tokio::test]
async fn the_projection_opens_at_today_s_real_balance() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, today, None).await;

    assert_eq!(today, payload.projected[0].date);
    assert_eq!(to_f64(balance_of(&loan)), payload.projected[0].balance);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the actual series runs from the window's start to today, in the loan's currency"
#[tokio::test]
async fn the_actual_series_runs_from_the_window_s_start_to_today_in_the_loan_s_currency() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;

    let whole_life = chart_payload(&db, &loan, today, Some(&all_time())).await;
    assert_eq!(today, whole_life.actual.last().expect("a last point").date);
    assert!(whole_life.actual[0].date >= loan.origination_date().expect("an origination"));

    let window_start = today - Duration::days(90);
    let ninety_days = ChartPeriod::new(Some("last_90_days"), window_start, today);
    let clipped = chart_payload(&db, &loan, today, Some(&ninety_days)).await;
    assert_eq!(window_start, clipped.actual[0].date);
    assert_eq!(today, clipped.actual.last().expect("a last point").date);
    assert!(
        clipped
            .actual
            .iter()
            .all(|point| point.date >= window_start && point.date <= today)
    );

    assert_eq!("USD", clipped.currency);
    assert_eq!(
        to_f64(balance_of(&loan)),
        whole_life.actual.last().expect("a last point").balance,
        "the recorded balance is read in the loan's own currency, so no exchange rate applies"
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the domain is the whole life under All and the picked period otherwise, clamped at origination"
#[tokio::test]
async fn the_domain_is_the_whole_life_under_all_and_the_picked_period_otherwise_clamped_at_origination()
 {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let start = loan.origination_date().expect("an origination");
    let whole_life_end = schedule_of(&loan)
        .payoff_date()
        .expect("a payoff date")
        .max(
            loan.payoff_projection(today, None, "monthly")
                .expect("a projection")
                .payoff_date()
                .expect("a projected payoff"),
        );

    let whole_life = chart_payload(&db, &loan, today, Some(&all_time())).await;
    assert_eq!(start, whole_life.domain_start);
    assert_eq!(whole_life_end, whole_life.domain_end);

    for (key, window_start) in window_starts() {
        let period = ChartPeriod::new(Some(key), window_start, today);
        let windowed = chart_payload(&db, &loan, today, Some(&period)).await;
        let expected_start = window_start.max(start);
        assert_eq!(
            expected_start, windowed.domain_start,
            "{key} must open on {expected_start}"
        );
        assert_eq!(
            today, windowed.domain_end,
            "{key} must end today, where the period does"
        );
    }
}

/// Sure: test/models/loan/payoff_chart_test.rb: "forward series are visible under All alone"
#[tokio::test]
async fn forward_series_are_visible_under_all_alone() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;

    for (key, window_start) in window_starts() {
        let period = ChartPeriod::new(Some(key), window_start, today);
        let windowed = chart_payload(&db, &loan, today, Some(&period)).await;
        assert_eq!(vec!["actual", "scheduled"], windowed.visible, "{key}");
        assert!(
            windowed.projected.len() > 1,
            "the series is still in the payload; only its legend entry is withheld"
        );
    }

    let whole_life = chart_payload(&db, &loan, today, Some(&all_time())).await;
    assert!(whole_life.visible.contains(&"projected"));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "an older loan whose history starts after origination draws recorded balances under every window"
#[tokio::test]
async fn an_older_loan_whose_history_starts_after_origination_draws_recorded_balances_under_every_window()
 {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = older_loan(&db).await;
    let first_recorded = date(2024, 1, 1);
    let origination = loan.origination_date().expect("an origination");

    for (key, window_start) in window_starts() {
        let period = ChartPeriod::new(Some(key), window_start, today);
        let payload = chart_payload(&db, &loan, today, Some(&period)).await;

        assert_eq!(window_start.max(origination), payload.domain_start, "{key}");
        assert_eq!(today, payload.domain_end, "{key}");
        assert_eq!(
            window_start.max(first_recorded),
            payload.actual[0].date,
            "{key}: the recorded series starts where the window or the history does, whichever is later"
        );
        assert_eq!(
            today,
            payload.actual.last().expect("a last point").date,
            "{key}"
        );
        assert_eq!(
            vec!["actual", "scheduled"],
            payload.visible,
            "{key}: both the recorded balance and the contract draw a line"
        );
    }

    let whole_life = chart_payload(&db, &loan, today, Some(&all_time())).await;
    assert_eq!(origination, whole_life.domain_start);
    assert_eq!(first_recorded, whole_life.actual[0].date);
    assert_eq!(vec!["actual", "scheduled", "projected"], whole_life.visible);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a saved period the loan chart does not offer shows the loan's whole life"
#[tokio::test]
async fn a_saved_period_the_loan_chart_does_not_offer_shows_the_loan_s_whole_life() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let whole_life = chart_payload(&db, &loan, today, Some(&all_time())).await;

    for key in ["last_7_days", "last_30_days", "current_week", "last_month"] {
        let period = ChartPeriod::new(Some(key), today - Duration::days(30), today);
        let payload = chart_payload(&db, &loan, today, Some(&period)).await;
        assert_eq!(
            (whole_life.domain_start, whole_life.domain_end),
            (payload.domain_start, payload.domain_end),
            "{key} is not a loan window, so the chart shows the whole life"
        );
    }
}

/// Sure: test/models/loan/payoff_chart_test.rb: "every loan window is a shared period key"
#[test]
fn every_loan_window_is_a_shared_period_key() {
    let missing: Vec<&str> = WINDOW_KEYS
        .iter()
        .copied()
        .filter(|key| !Period::PRESET_KEYS.contains(key))
        .collect();
    assert!(
        missing.is_empty(),
        "loan chart windows must use Period::PERIODS keys"
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the projection is drawn when it overlaps the schedule and withheld only when it cannot run"
#[tokio::test]
async fn the_projection_is_drawn_when_it_overlaps_the_schedule_and_withheld_only_when_it_cannot_run()
 {
    let db = fixture_db().await;
    let today = pinned_today();
    let on_track_loan = on_contract_loan(&db).await;
    let on_track = chart_payload(&db, &on_track_loan, today, None).await;
    assert!(on_track.projected.len() > 1);
    assert!(on_track.visible.contains(&"projected"));

    let cleared = build_loan(&db).await;
    set_balance(&db, account_of(&cleared), Decimal::ZERO).await;
    let cleared = reload(&db, account_of(&cleared)).await;
    let paid_off = chart_payload(&db, &cleared, today, None).await;
    assert!(paid_off.projected.is_empty());
    assert!(!paid_off.visible.contains(&"projected"));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a loan originated today renders a valid payload with no exception"
#[tokio::test]
async fn a_loan_originated_today_renders_a_valid_payload_with_no_exception() {
    let db = fixture_db().await;
    let today = pinned_today();
    // Sure creates this inside `travel_to(@today)`; the port's insert takes the date as given and
    // runs no validation, so no clock is involved.
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(24),
        rate_type: Some("fixed".to_string()),
        start_date: Some(today),
        ..LoanAttrs::default()
    };
    let account = create_loan_account_with(
        &db,
        dylan_family(),
        "New Loan",
        "USD",
        dec("500000"),
        &attrs,
    )
    .await;
    insert_liability_balance(&db, account, today, dec("500000")).await;

    let loan = reload(&db, account).await;
    let payload = chart_payload(&db, &loan, today, Some(&all_time())).await;

    assert_eq!(today, payload.scheduled[0].date);
    assert_eq!(today, payload.domain_start);
    assert!(payload.actual.len() <= 1);
    assert!(
        !payload.visible.contains(&"actual"),
        "one point is not a line"
    );
    assert!(payload.visible.contains(&"projected"));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "no payload at all for a loan with no schedule"
#[tokio::test]
async fn no_payload_at_all_for_a_loan_with_no_schedule() {
    let db = fixture_db().await;
    let loan = build_loan_with(&db, "", 24).await;

    assert!(
        chart_payload_or_none(&db, &loan, pinned_today(), None)
            .await
            .is_none()
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a loan with no recorded balances yet draws no actual series and does not raise"
#[tokio::test]
async fn a_loan_with_no_recorded_balances_yet_draws_no_actual_series_and_does_not_raise() {
    let db = fixture_db().await;
    let loan = build_loan(&db).await;
    sqlx::query("DELETE FROM balances WHERE account_id = $1")
        .bind(account_of(&loan))
        .execute(&*db)
        .await
        .expect("the balances are cleared");

    let loan = reload(&db, account_of(&loan)).await;
    let payload = chart_payload(&db, &loan, pinned_today(), None).await;

    assert!(payload.actual.is_empty());
    assert!(payload.scheduled.len() > 1);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description names the balance and each payoff date separately"
#[tokio::test]
async fn the_accessible_description_names_the_balance_and_each_payoff_date_separately() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, today, None).await;
    let schedule = schedule_of(&loan);
    let projection = loan
        .payoff_projection(today, None, "monthly")
        .expect("a projection");

    assert!(
        payload
            .aria_description
            .contains(&projection.current_balance().format())
    );
    assert!(
        payload
            .aria_description
            .contains(&long_en(schedule.payoff_date().expect("a payoff date")))
    );
    assert!(payload.aria_description.contains(&long_en(
        projection.payoff_date().expect("a projected payoff")
    )));
    assert!(!payload.aria_description.contains(&en_with(
        "UI.account.chart.loan.aria_actual_history_starts",
        &[(
            "date",
            &long_en(loan.origination_date().expect("an origination")) as &dyn Display
        )],
    )));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description says each scheduled payment's tooltip splits principal and interest"
#[tokio::test]
async fn the_accessible_description_says_each_scheduled_payment_s_tooltip_splits_principal_and_interest()
 {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), None).await;

    let composition = composition_sentence();
    let principal_at = composition
        .find("Principal")
        .expect("the composition names the principal");
    assert!(
        composition[principal_at..].contains("Interest"),
        "the composition names the principal before the interest"
    );
    assert!(payload.aria_description.contains(&composition));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description does not mention the split for a window past the last scheduled payment"
#[tokio::test]
async fn the_accessible_description_does_not_mention_the_split_for_a_window_past_the_last_scheduled_payment()
 {
    let db = fixture_db().await;
    let loan = build_loan(&db).await;
    let as_of = schedule_of(&loan).payoff_date().expect("a payoff date") + Duration::days(45);
    let window = ChartPeriod::new(
        Some("current_month"),
        as_of.with_day(1).expect("a month start"),
        as_of,
    );

    let payload = chart_payload(&db, &loan, as_of, Some(&window)).await;

    let in_window: Vec<&Point> = payload
        .scheduled
        .iter()
        .filter(|point| {
            point.principal.is_some()
                && point.date >= payload.domain_start
                && point.date <= payload.domain_end
        })
        .collect();
    assert!(
        in_window.is_empty(),
        "the window must hold no scheduled payment for this test to mean anything"
    );
    assert!(!payload.aria_description.contains(&composition_sentence()));

    let whole_life = chart_payload(&db, &loan, as_of, None).await;
    assert!(
        whole_life
            .aria_description
            .contains(&composition_sentence())
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description mentions the split for a window starting on the final repayment"
#[tokio::test]
async fn the_accessible_description_mentions_the_split_for_a_window_starting_on_the_final_repayment()
 {
    let db = fixture_db().await;
    let loan = build_loan(&db).await;
    let final_date = schedule_of(&loan).payoff_date().expect("a payoff date");
    let as_of = final_date + Duration::days(5);
    let window = ChartPeriod::new(Some("current_month"), final_date, as_of);

    let payload = chart_payload(&db, &loan, as_of, Some(&window)).await;

    assert_eq!(
        final_date,
        payload.scheduled.last().expect("a last point").date,
        "the final repayment must sit on the window's start"
    );
    assert!(payload.aria_description.contains(&composition_sentence()));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description mentions the split for a window between two payments"
#[tokio::test]
async fn the_accessible_description_mentions_the_split_for_a_window_between_two_payments() {
    let db = fixture_db().await;
    let loan = build_loan(&db).await;
    let schedule = schedule_of(&loan);
    let dates: Vec<NaiveDate> = schedule
        .payments()
        .iter()
        .map(|payment| payment.date)
        .collect();
    let gap_start = dates[5] + Duration::days(1);
    let gap_end = dates[6] - Duration::days(1);
    let window = ChartPeriod::new(Some("current_month"), gap_start, gap_end);

    let payload = chart_payload(&db, &loan, gap_end, Some(&window)).await;

    let in_gap: Vec<&Point> = payload
        .scheduled
        .iter()
        .filter(|point| point.date >= gap_start && point.date <= gap_end)
        .collect();
    assert!(
        in_gap.is_empty(),
        "the window must hold no scheduled point for this test to mean anything"
    );
    assert!(payload.aria_description.contains(&composition_sentence()));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description dates recorded history when it starts after origination"
#[tokio::test]
async fn the_accessible_description_dates_recorded_history_when_it_starts_after_origination() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let first_recorded_date = loan
        .origination_date()
        .expect("an origination")
        .checked_add_months(Months::new(6))
        .expect("a date in range");
    sqlx::query("DELETE FROM balances WHERE account_id = $1 AND date < $2")
        .bind(account_of(&loan))
        .bind(first_recorded_date)
        .execute(&*db)
        .await
        .expect("the early balances are cleared");

    let loan = reload(&db, account_of(&loan)).await;
    let payload = chart_payload(&db, &loan, pinned_today(), None).await;

    assert_eq!(first_recorded_date, payload.actual[0].date);
    assert!(payload.aria_description.contains(&en_with(
        "UI.account.chart.loan.aria_actual_history_starts",
        &[("date", &long_en(first_recorded_date) as &dyn Display)],
    )));
}

/// The keys under `UI.account.chart.loan` in one of the shared component locale files.
fn chart_loan_keys(file: &str, locale: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../locales/shared/components")
        .join(file);
    let text = std::fs::read_to_string(&path).expect("the locale file reads");
    let document: serde_json::Value =
        serde_saphyr::from_str(&text).expect("the locale file parses");
    let mut keys: Vec<String> = document[locale]["UI"]["account"]["chart"]["loan"]
        .as_object()
        .expect("the loan chart translations are a hash")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

/// Sure: test/models/loan/payoff_chart_test.rb: "German loan chart translations cover the English chart keys"
#[test]
fn german_loan_chart_translations_cover_the_english_chart_keys() {
    let english = chart_loan_keys("en.yml", "en");
    let german = chart_loan_keys("de.yml", "de");

    assert_eq!(english, german);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload carries a localized interactive chart role description"
#[tokio::test]
async fn the_payload_carries_a_localized_interactive_chart_role_description() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;

    let english = chart_payload(&db, &loan, today, None).await;
    assert_eq!("interactive chart", english.labels.interactive_chart);

    i18n::ensure_loaded();
    let german = PayoffChart::new(&loan, today, "de")
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload");
    assert_eq!("interaktives Diagramm", german.labels.interactive_chart);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the description says so when the contract no longer pays the loan off"
#[tokio::test]
async fn the_description_says_so_when_the_contract_no_longer_pays_the_loan_off() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = build_loan(&db).await;
    set_balance(&db, account_of(&loan), dec("400000")).await;
    let loan = reload(&db, account_of(&loan)).await;

    let payload = chart_payload(&db, &loan, today, None).await;

    assert_eq!(None, payload.projected_payoff_date);
    assert!(
        payload
            .aria_description
            .contains(&en("UI.account.chart.loan.no_payoff"))
    );
    // The balloon travels with the payload for the notice; on a loan that does pay off it is nil, so a
    // card is never quoted a figure of zero.
    assert!(payload.balloon.expect("a balloon is quoted") > 0.0);
    let on_contract = on_contract_loan(&db).await;
    assert!(
        chart_payload(&db, &on_contract, today, None)
            .await
            .balloon
            .is_none()
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "without an extra projection the payload is unchanged"
#[tokio::test]
async fn without_an_extra_projection_the_payload_is_unchanged() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert_eq!(["actual", "scheduled", "projected"], SERIES);
    assert_eq!(PAYLOAD_KEYS.to_vec(), payload_keys(&payload));
    assert_eq!(vec!["actual", "scheduled", "projected"], payload.visible);
    assert_eq!(
        LABEL_KEYS.to_vec(),
        keys_in_order(&serde_json::to_string(&payload.labels).expect("the labels serialize"))
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "an extra projection draws its own line, named in the legend and the description"
#[tokio::test]
async fn an_extra_projection_draws_its_own_line_named_in_the_legend_and_the_description() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    let projection = loan
        .payoff_projection(today, None, "monthly")
        .expect("a projection");
    let extra = loan
        .payoff_projection(today, Some(dec("5000")), "monthly")
        .expect("an extra projection");
    let all = all_time();

    i18n::ensure_loaded();
    let payload = PayoffChart::new(&loan, today, "en")
        .with_period(&all)
        .with_projection(&projection)
        .with_extra_projection(&extra)
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload");

    assert_eq!(
        Point {
            date: today,
            balance: to_f64(projection.current_balance().amount()),
            principal: None,
            interest: None,
        },
        payload.extra.as_ref().expect("an extra series")[0],
        "the extra line opens at today's balance, as the projection does"
    );
    assert_eq!(
        extra.payoff_date().expect("an extra payoff"),
        payload
            .extra
            .as_ref()
            .expect("an extra series")
            .last()
            .expect("a last point")
            .date
    );
    assert_eq!(
        Some(Some(extra.payoff_date().expect("an extra payoff"))),
        payload.extra_payoff_date
    );
    assert!(payload.visible.contains(&"extra"));
    assert_eq!(
        Some(en("UI.account.chart.loan.extra")),
        payload.labels.extra
    );
    assert!(payload.aria_description.contains(&en_with(
        "UI.account.chart.loan.aria_extra_payoff",
        &[(
            "date",
            &long_en(extra.payoff_date().expect("an extra payoff")) as &dyn Display
        )],
    )));
    // The other series do not move for it.
    let plain = PayoffChart::new(&loan, today, "en")
        .with_period(&all)
        .with_projection(&projection)
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload");
    assert_eq!(plain.projected, payload.projected);
    assert_eq!(plain.scheduled, payload.scheduled);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the description says so when even the extra does not pay the loan off"
#[tokio::test]
async fn the_description_says_so_when_even_the_extra_does_not_pay_the_loan_off() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = build_loan(&db).await;
    set_balance(&db, account_of(&loan), dec("400000")).await;
    let loan = reload(&db, account_of(&loan)).await;
    let extra = loan
        .payoff_projection(today, Some(dec("10")), "monthly")
        .expect("an extra projection");

    i18n::ensure_loaded();
    let payload = PayoffChart::new(&loan, today, "en")
        .with_extra_projection(&extra)
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload");

    // The key is present and nil: the extra is drawn, but it does not clear the loan.
    assert_eq!(Some(None), payload.extra_payoff_date);
    assert!(payload.aria_description.contains(&en_with(
        "UI.account.chart.loan.aria_extra_payoff",
        &[(
            "date",
            &en("UI.account.chart.loan.no_payoff") as &dyn Display
        )],
    )));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload carries no data table rows"
#[tokio::test]
async fn the_payload_carries_no_data_table_rows() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert!(
        !payload_keys(&payload).contains(&"rows".to_string()),
        "nothing renders table rows, so the payload must not build them"
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the actual series never starts before origination, whatever the window"
#[tokio::test]
async fn the_actual_series_never_starts_before_origination_whatever_the_window() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    insert_liability_balance(&db, account_of(&loan), date(2025, 12, 1), dec("0")).await;
    let five_years = ChartPeriod::new(Some("last_5_years"), months_before(today, 60), today);
    let origination = loan.origination_date().expect("an origination");

    let loan = reload(&db, account_of(&loan)).await;
    for (key, period) in [("all_time", all_time()), ("last_5_years", five_years)] {
        let payload = chart_payload(&db, &loan, today, Some(&period)).await;

        assert_eq!(
            origination, payload.actual[0].date,
            "the first recorded point is origination, not the pre-origination row ({key})"
        );
        assert!(payload.actual.iter().all(|point| point.date >= origination));
    }
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the projected series ends on the projected payoff date"
#[tokio::test]
async fn the_projected_series_ends_on_the_projected_payoff_date() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert_eq!(
        payload.projected_payoff_date,
        Some(payload.projected.last().expect("a last point").date)
    );
    assert_eq!(
        payload.scheduled_payoff_date,
        Some(payload.scheduled.last().expect("a last point").date)
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload carries the request locale for the tooltip"
#[tokio::test]
async fn the_payload_carries_the_request_locale_for_the_tooltip() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;

    assert_eq!("en", chart_payload(&db, &loan, today, None).await.locale);
    i18n::ensure_loaded();
    let german = PayoffChart::new(&loan, today, "de")
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload");
    assert_eq!("de", german.locale);
}

// Skipped: "building the payload does not repeat its lookups per scheduled payment" counts the SQL
// statements a payload runs, through ActiveSupport::Notifications. The port has no statement counter
// to hook, so the test has no equivalent and is not substituted.

/// Sure: test/models/loan/payoff_chart_test.rb: "each scheduled payment point carries the payment's principal and interest"
#[tokio::test]
async fn each_scheduled_payment_point_carries_the_payment_s_principal_and_interest() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;
    let schedule = schedule_of(&loan);
    let rows: BTreeMap<NaiveDate, &Payment> = schedule
        .payments()
        .iter()
        .map(|row| (row.date, row))
        .collect();

    let payments: Vec<&Point> = payload.scheduled.iter().skip(1).collect();
    assert_eq!(rows.len(), payments.len());
    for point in payments {
        let row = rows[&point.date];
        assert_eq!(
            Some(to_f64(row.principal.amount())),
            point.principal,
            "principal on {}",
            point.date
        );
        assert_eq!(
            Some(to_f64(row.interest.amount())),
            point.interest,
            "interest on {}",
            point.date
        );
        let split = point.principal.expect("a principal") + point.interest.expect("an interest");
        assert!(
            (to_f64(row.payment.amount()) - split).abs() <= 0.005,
            "the split on {} must add up to the payment",
            point.date
        );
    }
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the split on a long loan is interest-heavy at the start and principal-heavy at the end"
#[tokio::test]
async fn the_split_on_a_long_loan_is_interest_heavy_at_the_start_and_principal_heavy_at_the_end() {
    let db = fixture_db().await;
    let loan = older_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;
    let payments: Vec<&Point> = payload.scheduled.iter().skip(1).collect();
    let first = payments[0];
    let last = payments[payments.len() - 1];

    assert!(first.interest.expect("an interest") > first.principal.expect("a principal"));
    assert!(last.principal.expect("a principal") > last.interest.expect("an interest"));
    assert!(first.interest.expect("an interest") > last.interest.expect("an interest"));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the opening point, the projection and the recorded balance carry no split"
#[tokio::test]
async fn the_opening_point_the_projection_and_the_recorded_balance_carry_no_split() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert!(payload.scheduled[0].principal.is_none());
    assert!(payload.scheduled[0].interest.is_none());
    for (key, points) in [
        ("projected", &payload.projected),
        ("actual", &payload.actual),
    ] {
        assert!(
            !points.is_empty(),
            "{key} must have points for this to mean anything"
        );
        assert!(
            points
                .iter()
                .all(|point| point.principal.is_none() && point.interest.is_none()),
            "the {key} series must not carry a split"
        );
    }
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload carries the loan currency's precision for the split"
#[tokio::test]
async fn the_payload_carries_the_loan_currency_s_precision_for_the_split() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = on_contract_loan(&db).await;
    assert_eq!(
        2,
        chart_payload(&db, &loan, today, None)
            .await
            .currency_precision
    );

    set_currency(&db, account_of(&loan), "JPY").await;
    let loan = reload(&db, account_of(&loan)).await;
    assert_eq!(
        0,
        chart_payload(&db, &loan, today, None)
            .await
            .currency_precision
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload labels the split with the schedule table's own words"
#[tokio::test]
async fn the_payload_labels_the_split_with_the_schedule_table_s_own_words() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), None).await;

    assert_eq!(
        en("loans.tabs.schedule.principal"),
        payload.labels.principal
    );
    assert_eq!(en("loans.tabs.schedule.interest"), payload.labels.interest);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the accessible description names the interest share of the first and final year's repayments"
#[tokio::test]
async fn the_accessible_description_names_the_interest_share_of_the_first_and_final_year_s_repayments()
 {
    let db = fixture_db().await;
    let loan = older_loan(&db).await;
    let schedule = schedule_of(&loan);
    let rows = schedule.payments();
    let first = interest_percent(&rows[..12]);
    let last = interest_percent(&rows[rows.len() - 12..]);
    assert!(
        first > last,
        "a long loan front-loads interest, or this cannot tell first from last"
    );

    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert!(payload.aria_description.contains(&en_with(
        "UI.account.chart.loan.aria_interest_share",
        &[
            ("first", &first as &dyn Display),
            ("last", &last as &dyn Display)
        ],
    )));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a schedule of 23 payments quotes one interest share, and one of 24 quotes two"
#[tokio::test]
async fn a_schedule_of_23_payments_quotes_one_interest_share_and_one_of_24_quotes_two() {
    let db = fixture_db().await;
    let today = pinned_today();
    let short = build_loan_with(&db, "fixed", 23).await;
    let long = build_loan_with(&db, "fixed", 24).await;
    let short_schedule = schedule_of(&short);
    let long_schedule = schedule_of(&long);
    let short_rows = short_schedule.payments();
    let long_rows = long_schedule.payments();
    assert_eq!([23, 24], [short_rows.len(), long_rows.len()]);

    let all = all_time();
    let short_description = PayoffChart::new(&short, today, "en")
        .with_period(&all)
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload")
        .aria_description;
    let long_description = PayoffChart::new(&long, today, "en")
        .with_period(&all)
        .payload(&db)
        .await
        .expect("the payload builds")
        .expect("the chart has a payload")
        .aria_description;
    assert!(short_description.contains(&en_with(
        "UI.account.chart.loan.aria_interest_share_overall",
        &[("share", &interest_percent(short_rows) as &dyn Display)],
    )));
    assert!(!short_description.contains(&en_with(
        "UI.account.chart.loan.aria_interest_share",
        &[
            (
                "first",
                &interest_percent(&short_rows[..12]) as &dyn Display
            ),
            (
                "last",
                &interest_percent(&short_rows[short_rows.len() - 12..]) as &dyn Display
            ),
        ],
    )));
    assert!(long_description.contains(&en_with(
        "UI.account.chart.loan.aria_interest_share",
        &[
            ("first", &interest_percent(&long_rows[..12]) as &dyn Display),
            (
                "last",
                &interest_percent(&long_rows[long_rows.len() - 12..]) as &dyn Display
            ),
        ],
    )));
    assert!(!long_description.contains(&en_with(
        "UI.account.chart.loan.aria_interest_share_overall",
        &[("share", &interest_percent(long_rows) as &dyn Display)],
    )));
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload's keys and series are unchanged by the shading"
#[tokio::test]
async fn the_payload_s_keys_and_series_are_unchanged_by_the_shading() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), Some(&all_time())).await;

    assert_eq!(PAYLOAD_KEYS.to_vec(), payload_keys(&payload));
    assert_eq!(["actual", "scheduled", "projected"], SERIES);
}

/// Sure: test/models/loan/payoff_chart_test.rb: "the payload labels the two shares for the legend"
#[tokio::test]
async fn the_payload_labels_the_two_shares_for_the_legend() {
    let db = fixture_db().await;
    let loan = on_contract_loan(&db).await;
    let payload = chart_payload(&db, &loan, pinned_today(), None).await;

    assert_eq!(
        en("UI.account.chart.loan.interest_share"),
        payload.labels.interest_share
    );
    assert_eq!(
        en("UI.account.chart.loan.principal_share"),
        payload.labels.principal_share
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a series with one point inside and a neighbour outside is visible"
#[tokio::test]
async fn a_series_with_one_point_inside_and_a_neighbour_outside_is_visible() {
    let db = fixture_db().await;
    let today = pinned_today();
    let loan = build_loan(&db).await;
    let schedule = schedule_of(&loan);
    let rows = schedule.payments();
    let final_date = rows[rows.len() - 1].date;
    assert!(
        rows[rows.len() - 2].date < final_date - Duration::days(1),
        "the final payment's neighbour must sit outside the window"
    );

    let entering = ChartPeriod::new(
        Some("current_month"),
        final_date - Duration::days(1),
        final_date + Duration::days(5),
    );
    let payload = chart_payload(&db, &loan, today, Some(&entering)).await;
    assert_eq!(
        [final_date - Duration::days(1), final_date],
        [
            payload.domain_start,
            payload.scheduled.last().expect("a last point").date
        ]
    );
    assert!(
        payload.visible.contains(&"scheduled"),
        "the final repayment enters the window and ends inside it"
    );
    assert!(
        payload
            .aria_description
            .contains(&interest_share_clause(rows))
    );

    let touching = ChartPeriod::new(
        Some("current_month"),
        final_date,
        final_date + Duration::days(5),
    );
    let payload = chart_payload(&db, &loan, today, Some(&touching)).await;
    assert!(
        !payload.visible.contains(&"scheduled"),
        "a series that ends on the window's start draws nothing in it"
    );
    assert!(
        !payload
            .aria_description
            .contains(&interest_share_clause(rows))
    );

    let origination = loan.origination_date().expect("an origination");
    let leaving = ChartPeriod::new(
        Some("current_month"),
        origination,
        origination + Duration::days(10),
    );
    let payload = chart_payload(&db, &loan, today, Some(&leaving)).await;
    assert_eq!(
        1,
        payload
            .scheduled
            .iter()
            .filter(
                |point| point.date >= origination && point.date <= origination + Duration::days(10)
            )
            .count()
    );
    assert!(
        payload.visible.contains(&"scheduled"),
        "the opening point starts inside the window and the line leaves it"
    );
}

/// Sure: test/models/loan/payoff_chart_test.rb: "a single point inside the domain is not visible"
#[tokio::test]
async fn a_single_point_inside_the_domain_is_not_visible() {
    let db = fixture_db().await;
    let today = pinned_today();
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(24),
        rate_type: Some("fixed".to_string()),
        start_date: Some(today - Duration::days(10)),
        ..LoanAttrs::default()
    };
    let account =
        create_loan_account_with(&db, dylan_family(), "Loan", "USD", dec("500000"), &attrs).await;
    insert_liability_balance(&db, account, today, dec("500000")).await;

    let loan = reload(&db, account).await;
    let payload = chart_payload(&db, &loan, today, Some(&all_time())).await;

    assert_eq!(
        vec![today],
        payload
            .actual
            .iter()
            .map(|point| point.date)
            .collect::<Vec<_>>()
    );
    assert!(payload.domain_start < today);
    assert!(payload.domain_end > today);
    assert!(
        !payload.visible.contains(&"actual"),
        "one point is not a line"
    );
}

