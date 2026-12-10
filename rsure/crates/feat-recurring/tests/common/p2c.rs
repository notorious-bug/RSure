//! Shared builders for the WS-23b bills tests (P2c): in-memory series, occurrences and bill rows for
//! the helper tests (which in Sure build ActiveRecord objects without saving them), and the request
//! helpers the bills controller tests use on top of the P3 harness.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::Request;
use axum::response::Response;
use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use tower::ServiceExt;

use crate::p3::App;
use feat_recurring::engine::paycheck_planner::{Item, Period, PlanOccurrence};
use feat_recurring::web::bills::helper::Ctx;
use feat_recurring::web::bills::row::Row;
use kernel::models::{
    AmountStrategy, BillType, EndMode, OccurrenceStatus, RecurringOccurrence, RecurringPriceChange,
    RecurringStatus, RecurringTransaction, WeekendAdjust,
};
use rust_decimal::Decimal;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::p3::today;

/// A calendar date in the tests.
pub fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid calendar date")
}

/// A fixed timestamp for the in-memory rows.
fn stamp() -> NaiveDateTime {
    today().and_hms_opt(10, 0, 0).expect("a valid time of day")
}

/// The page context of a test: the fixture day and whether the family pays from several accounts.
pub fn ctx(multiple_accounts: bool) -> Ctx {
    Ctx {
        today: today(),
        multiple_accounts,
    }
}

/// The page context at an explicit day (Sure's `travel_to`).
pub fn ctx_on(today: NaiveDate, multiple_accounts: bool) -> Ctx {
    Ctx {
        today,
        multiple_accounts,
    }
}

/// `RecurringTransaction.new(...)`: an active bill of 10 USD, not saved, with `tweak` applied.
pub fn series(tweak: impl FnOnce(&mut RecurringTransaction)) -> RecurringTransaction {
    let mut row = RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: None,
        amount: Decimal::new(1099, 2),
        amount_strategy: AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::new(75, 1),
        anchor_date: None,
        autopay: false,
        bill_type: BillType::Bill,
        cancelled_on: None,
        category_id: None,
        created_at: stamp(),
        currency: "USD".to_owned(),
        dedup_scope: String::new(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: 1,
        family_id: Uuid::nil(),
        holiday_calendar: None,
        last_occurrence_date: today(),
        manual: true,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: json!({}),
        merchant_id: None,
        name: Some("Twitch".to_owned()),
        next_expected_date: today(),
        notes: None,
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: None,
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: stamp(),
        weekend_adjust: WeekendAdjust::None,
    };
    tweak(&mut row);
    row
}

/// An unsaved occurrence of `series` due on `due_on`, with the status and the expected amount the
/// test gives it.
pub fn occurrence(
    series: &RecurringTransaction,
    due_on: NaiveDate,
    status: OccurrenceStatus,
    expected: Option<Decimal>,
) -> RecurringOccurrence {
    RecurringOccurrence {
        id: Uuid::new_v4(),
        closed_at: None,
        closed_source: None,
        created_at: stamp(),
        currency: series.currency.clone(),
        due_on,
        expected_amount: expected,
        family_id: series.family_id,
        notes: None,
        original_due_on: due_on,
        recurring_transaction_id: series.id,
        snoozed_until: None,
        status,
        updated_at: stamp(),
    }
}

/// A bill row of a series and one occurrence. Its expected amount is the occurrence's, else the
/// series' absolute amount; nothing is confirmed yet, and every rate is 1.
pub fn bill_row(series: RecurringTransaction, occurrence: RecurringOccurrence) -> Row {
    let expected = occurrence
        .expected_amount
        .unwrap_or_else(|| series.amount.abs());
    Row {
        occurrence,
        series,
        merchant_name: None,
        account_name: None,
        rules: Vec::new(),
        price_changes: Vec::new(),
        expected,
        confirmed: Decimal::ZERO,
        paid_count: 0,
        converted_expected: Some(expected),
        converted_remaining: Some(expected),
        converted_paid: Some(Decimal::ZERO),
    }
}

/// An occurrence of a fresh bill (`series` tweaked) due on `due_on` with `status`.
pub fn row_on(
    due_on: NaiveDate,
    status: OccurrenceStatus,
    tweak: impl FnOnce(&mut RecurringTransaction),
) -> Row {
    let series = series(tweak);
    let occurrence = occurrence(&series, due_on, status, Some(Decimal::new(1199, 2)));
    bill_row(series, occurrence)
}

/// A scheduled row of a bill, `confirmed` already paid by `paid` (the cached confirmed amount).
pub fn partial_row(due_on: NaiveDate, tweak: impl FnOnce(&mut RecurringTransaction)) -> Row {
    let mut row = row_on(due_on, OccurrenceStatus::Scheduled, tweak);
    row.confirmed = Decimal::new(5, 0);
    row.converted_paid = Some(row.confirmed);
    row.converted_remaining = Some(row.remaining());
    row
}

/// A price change of `series` a few days ago, from `previous` to `new` (`recurring_price_changes`).
pub fn price_change(
    series: &RecurringTransaction,
    previous: Decimal,
    new: Decimal,
) -> RecurringPriceChange {
    RecurringPriceChange {
        id: Uuid::new_v4(),
        created_at: stamp(),
        currency: "USD".to_owned(),
        effective_on: today() - chrono::Duration::days(5),
        entry_id: None,
        new_amount: new,
        previous_amount: previous,
        recurring_transaction_id: series.id,
        source: kernel::models::PriceChangeSource::Detected,
        updated_at: stamp(),
    }
}

/// A GET with no session, against the routes the app serves without sign-in (the calendar feed).
pub async fn anonymous_get(app: &App, path: &str) -> Response {
    let router = ui::context::layer(feat_recurring::public_routes(), &app.state)
        .with_state(app.state.clone());
    router
        .oneshot(
            Request::get(path)
                .body(Body::empty())
                .expect("request built"),
        )
        .await
        .expect("the router answers")
}

/// `user.update!(preferences: ... merge("preview_features_enabled" => value))`.
pub async fn set_preview(db: &Db, user: uuid::Uuid, enabled: bool) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || \
         jsonb_build_object('preview_features_enabled', $2::boolean) WHERE id = $1",
    )
    .bind(user)
    .bind(enabled)
    .execute(db)
    .await
    .expect("preference set");
}

/// A plan period of the paycheck planner, as the helper tests build it (`build_period`).
pub fn period(income: Decimal, due: Decimal, reserved: Decimal, options: PeriodOptions) -> Period {
    let obligations = due + reserved;
    Period {
        starts_on: d(2026, 8, 19),
        ends_on: d(2026, 8, 25),
        income,
        income_sources: options.sources,
        items: (0..options.items).map(|_| plan_item()).collect(),
        due_total: due,
        reserved_total: reserved,
        obligation_total: obligations,
        remaining: income - obligations,
        leading: options.leading,
        is_final: false,
        cash_on_hand: options.cash_on_hand,
    }
}

/// The optional parts of a plan period.
pub struct PeriodOptions {
    pub sources: Vec<String>,
    pub leading: bool,
    pub cash_on_hand: Option<Decimal>,
    /// How many bills the period lists.
    pub items: usize,
}

impl Default for PeriodOptions {
    fn default() -> Self {
        PeriodOptions {
            sources: vec!["Payroll".to_owned()],
            leading: false,
            cash_on_hand: None,
            items: 0,
        }
    }
}

fn plan_item() -> Item {
    let series = series(|_| {});
    let occurrence = occurrence(&series, today(), OccurrenceStatus::Scheduled, None);
    Item {
        occurrence: Arc::new(PlanOccurrence {
            occurrence,
            series,
            merchant_name: None,
            one_off: false,
            confirmed_allocated: Decimal::ZERO,
            last_paid_total: None,
        }),
        share: Decimal::ZERO,
        remaining_total: Decimal::ZERO,
        due_in_period: true,
    }
}
