//! Shared support for the WS-23b bills tests (P2c; copied for the P2d view tests in `bills_views_test.rs`).
//!
//! Two halves. The in-memory builders (`series`, `occurrence`, `bill_row`, `period`...) stand in for
//! the ActiveRecord objects Sure's helper tests build without saving them. The request half is the
//! signed-in test app the bills controller tests use: the real clock (the pages read the wall clock,
//! so the tests use today's date too), a `travel_to` seam (see `ClockOverride`), and the bill builders
//! of Sure's `create_bill`, `declare_*` and `settle_past_cycle`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::Extension;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Utc};
use feat_recurring::engine::occurrence_generator::{Clock, OccurrenceGenerator};
use feat_recurring::engine::paycheck_planner::{Item, Period, PlanOccurrence};
use feat_recurring::engine::series_create;
use feat_recurring::web::bills::ClockOverride;
use feat_recurring::web::bills::helper::Ctx;
use feat_recurring::web::bills::row::Row;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{cookie_key, csrf, session_cookie};
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, BillType, EndMode, OccurrenceStatus, RecurringOccurrence, RecurringPriceChange,
    RecurringStatus, RecurringTransaction, Session, WeekendAdjust,
};
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

use crate::p3;

/// The flash cookie's name, as `kernel::auth::flash` writes it.
const FLASH_COOKIE: &str = "_rsure_flash=";

/// A calendar date in the tests.
pub fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid calendar date")
}

/// The clock of the in-memory helper tests: the fixture day (`p3::today`).
fn fixed_stamp() -> NaiveDateTime {
    p3::today()
        .and_hms_opt(10, 0, 0)
        .expect("a valid time of day")
}

// --- In-memory builders (helper tests) ---------------------------------------------------------

/// The page context of a test: the fixture day and whether the family pays from several accounts.
pub fn ctx(multiple_accounts: bool) -> Ctx {
    Ctx {
        today: p3::today(),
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

/// `RecurringTransaction.new(...)`: an active bill of 10.99 USD, not saved, with `tweak` applied.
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
        created_at: fixed_stamp(),
        currency: "USD".to_owned(),
        declared_on: None,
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
        last_occurrence_date: p3::today(),
        manual: true,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: json!({}),
        merchant_id: None,
        name: Some("Twitch".to_owned()),
        next_expected_date: p3::today(),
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
        updated_at: fixed_stamp(),
        weekend_adjust: WeekendAdjust::None,
    };
    tweak(&mut row);
    row
}

/// An unsaved occurrence of `series` due on `due_on` with the status and expected amount given.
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
        created_at: fixed_stamp(),
        currency: series.currency.clone(),
        due_on,
        expected_amount: expected,
        family_id: series.family_id,
        notes: None,
        original_due_on: due_on,
        recurring_transaction_id: series.id,
        snoozed_until: None,
        status,
        updated_at: fixed_stamp(),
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

/// A scheduled row of a bill with 5 already confirmed (a partial payment).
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
        created_at: fixed_stamp(),
        currency: "USD".to_owned(),
        effective_on: p3::today() - Duration::days(5),
        entry_id: None,
        new_amount: new,
        previous_amount: previous,
        recurring_transaction_id: series.id,
        source: kernel::models::PriceChangeSource::Detected,
        updated_at: fixed_stamp(),
    }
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
    let bill = series(|_| {});
    let open = occurrence(&bill, p3::today(), OccurrenceStatus::Scheduled, None);
    Item {
        occurrence: Arc::new(PlanOccurrence {
            occurrence: open,
            series: bill,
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

// --- The signed-in test app (request tests) ----------------------------------------------------

/// The bills test app: a fresh database with Sure's fixtures at the real clock, the feature routes
/// under the sign-in layer, and the `travel_to` seam.
pub struct Bills {
    pub db: TestDb,
    pub state: AppState,
    router: Router,
    travel: ClockOverride,
}

impl Bills {
    /// A fresh database with Sure's fixtures and the application's routes.
    pub async fn new() -> Self {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures_at(&db, Utc::now().naive_utc())
            .await
            .expect("fixtures load");
        let state = test_support::app_state(&db);
        let travel = ClockOverride::default();
        let router = ui::context::layer(feat_recurring::routes(), &state)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .layer(Extension(travel.clone()));
        let router = kernel::auth::protect(router, &state).with_state(state.clone());
        Bills {
            db,
            state,
            router,
            travel,
        }
    }

    /// Sure's `Date.current` at this moment of the test (the travelled day, when one was set).
    pub fn now(&self) -> NaiveDateTime {
        self.travel
            .0
            .read()
            .ok()
            .and_then(|now| *now)
            .unwrap_or_else(|| Utc::now().naive_utc())
    }

    /// `Date.current`.
    pub fn today(&self) -> NaiveDate {
        self.now().date()
    }

    /// Sure's `travel_to(date)`: the pages see `date` from now on, and so does this test.
    pub fn travel_to(&self, date: NaiveDate) -> NaiveDate {
        if let Ok(mut now) = self.travel.0.write() {
            *now = date.and_hms_opt(12, 0, 0);
        }
        date
    }

    /// Sure's `travel_back`.
    pub fn travel_back(&self) {
        if let Ok(mut now) = self.travel.0.write() {
            *now = None;
        }
    }

    /// Signed in as a fixture user (`sign_in users(:name)`), with a new session.
    pub async fn sign_in(&self, user: &str) -> Client {
        let session = Session::create(&self.db, identify(user), None, None, self.now())
            .await
            .expect("session created");
        let jar = SignedCookieJar::new(cookie_key(&self.state.config.secret_key_base))
            .add(session_cookie(session.id));
        let set_cookie = jar.into_response();
        let set_cookie = set_cookie.headers()[header::SET_COOKIE]
            .to_str()
            .expect("cookie header");
        let cookie = set_cookie.split(';').next().unwrap_or_default().to_string();
        let token = csrf::token(&self.state.config.secret_key_base, session.id);
        Client {
            router: self.router.clone(),
            secret: self.state.config.secret_key_base.clone(),
            cookie,
            token,
            flash: Mutex::new(None),
        }
    }

    /// `@family.recurring_transactions.destroy_all` for the family of `user`.
    pub async fn clear_series(&self, family: Uuid) {
        let series: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM recurring_transactions WHERE family_id = $1")
                .bind(family)
                .fetch_all(&*self.db)
                .await
                .expect("series listed");
        for id in series {
            series_create::destroy(&self.db, id)
                .await
                .expect("series destroyed");
        }
    }

    /// The clock the test's writes use (the same day the pages see).
    pub fn clock(&self) -> Clock {
        Clock {
            today: self.today(),
            now: self.now(),
        }
    }

    /// Sure's `family.recurring_transactions.create!` with the defaults of `create_bill`: an
    /// automatic (not manual) active bill on the depository account, due today, last settled a
    /// month ago. `dedup_scope` follows the amount, so same-name bills of other amounts coexist.
    pub async fn create_bill(
        &self,
        family: Uuid,
        name: &str,
        amount: Decimal,
        tweak: impl FnOnce(&mut RecurringTransaction),
    ) -> RecurringTransaction {
        self.create_bill_on(family, name, amount, Some(p3::label("depository")), tweak)
            .await
    }

    /// Like [`Bills::create_bill`], with the account given (`None` for a bill with no account).
    pub async fn create_bill_on(
        &self,
        family: Uuid,
        name: &str,
        amount: Decimal,
        account: Option<Uuid>,
        tweak: impl FnOnce(&mut RecurringTransaction),
    ) -> RecurringTransaction {
        let today = self.today();
        let mut row = RecurringTransaction {
            account_id: account,
            name: Some(name.to_owned()),
            amount,
            dedup_scope: amount.to_string(),
            expected_day_of_month: i32::try_from(today.day()).unwrap_or(1),
            last_occurrence_date: months_before(today, 1),
            next_expected_date: today,
            status: RecurringStatus::Active,
            manual: false,
            family_id: family,
            created_at: self.now(),
            updated_at: self.now(),
            ..series(|_| {})
        };
        row.id = Uuid::new_v4();
        row.family_id = family;
        tweak(&mut row);
        series_create::create(&self.db, self.clock(), &mut row, &[])
            .await
            .expect("series creates");
        row
    }

    /// Sure's `declare_income`: an active, manual income series anchored to a payday.
    pub async fn declare_income(
        &self,
        family: Uuid,
        name: &str,
        amount: Decimal,
        payday: NaiveDate,
    ) -> RecurringTransaction {
        self.create_bill_on(family, name, amount, Some(p3::label("depository")), |row| {
            row.bill_type = BillType::Income;
            row.manual = true;
            row.expected_day_of_month = i32::try_from(payday.day()).unwrap_or(1);
            row.anchor_date = Some(payday);
            row.last_occurrence_date = payday;
            row.next_expected_date = payday;
        })
        .await
    }

    /// Sure's `declare_bill`: an active, manual bill anchored to a due date.
    pub async fn declare_bill(
        &self,
        family: Uuid,
        name: &str,
        amount: Decimal,
        due: NaiveDate,
    ) -> RecurringTransaction {
        self.create_bill_on(family, name, amount, Some(p3::label("depository")), |row| {
            row.manual = true;
            row.expected_day_of_month = i32::try_from(due.day()).unwrap_or(1);
            row.anchor_date = Some(due);
            row.last_occurrence_date = due;
            row.next_expected_date = due;
        })
        .await
    }

    /// A price change recorded on a series (`recurring_price_changes.create!`).
    pub async fn price_change_on(
        &self,
        series: Uuid,
        effective_on: NaiveDate,
        previous: Decimal,
        new: Decimal,
        source: &str,
    ) {
        sqlx::query(
            "INSERT INTO recurring_price_changes \
             (id, recurring_transaction_id, effective_on, previous_amount, new_amount, currency, source, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'USD', $6, $7, $7)",
        )
        .bind(Uuid::new_v4())
        .bind(series)
        .bind(effective_on)
        .bind(previous)
        .bind(new)
        .bind(source)
        .bind(self.now())
        .execute(&*self.db)
        .await
        .expect("price change inserted");
    }

    /// `family.update!(...)`/`accounts.update_all(balance:)`: the family's depository balances.
    pub async fn set_depository_balance(&self, family: Uuid, balance: Decimal) {
        sqlx::query(
            "UPDATE accounts SET balance = $2 WHERE family_id = $1 AND accountable_type = 'Depository'",
        )
        .bind(family)
        .bind(balance)
        .execute(&*self.db)
        .await
        .expect("balances set");
    }

    /// `Account#...` update of a series' status, through the engine (`mark_inactive!`/`mark_active!`).
    pub async fn mark_inactive(&self, series: Uuid) {
        series_create::mark_inactive(&self.db, self.clock(), series)
            .await
            .expect("series paused");
    }

    /// Sure's `RecurringTransaction::OccurrenceGenerator.new(series).generate!`.
    pub async fn regenerate(&self, series: &RecurringTransaction) {
        let rules = Vec::new();
        let generator = OccurrenceGenerator::new(series, &rules).expect("a schedule");
        let mut conn = self.db.acquire().await.expect("connection");
        generator
            .generate(&mut conn, self.clock(), None)
            .await
            .expect("occurrences generated");
    }
}

impl Bills {
    /// `series.occurrences.where(status: scheduled).order(:due_on).first`: the earliest open cycle.
    pub async fn first_open_occurrence_of(&self, series: Uuid) -> RecurringOccurrence {
        sqlx::query_as::<_, RecurringOccurrence>(
            "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 \
             AND status = 'scheduled' ORDER BY due_on LIMIT 1",
        )
        .bind(series)
        .fetch_one(&*self.db)
        .await
        .expect("an open occurrence")
    }

    /// `occurrence.snooze!(until)`: the occurrence is listed at `until` until then.
    pub async fn snooze(&self, occurrence: Uuid, until: NaiveDate) {
        sqlx::query("UPDATE recurring_occurrences SET snoozed_until = $2 WHERE id = $1")
            .bind(occurrence)
            .bind(until)
            .execute(&*self.db)
            .await
            .expect("occurrence snoozed");
    }

    /// `bill.recurring_occurrences.create!(family:, original_due_on: due, due_on: due, currency: "USD")`:
    /// a cycle the bill's own generator did not create (a settled one, or an extra one in a window).
    pub async fn insert_cycle(
        &self,
        series: &RecurringTransaction,
        due: NaiveDate,
    ) -> RecurringOccurrence {
        sqlx::query_as::<_, RecurringOccurrence>(
            "INSERT INTO recurring_occurrences \
             (id, family_id, recurring_transaction_id, original_due_on, due_on, currency, status, \
              created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $4, 'USD', 'scheduled', $5, $5) RETURNING *",
        )
        .bind(Uuid::new_v4())
        .bind(series.family_id)
        .bind(series.id)
        .bind(due)
        .bind(self.now())
        .fetch_one(&*self.db)
        .await
        .expect("past cycle inserted")
    }

    /// `ExchangeRate.create!(from_currency:, to_currency:, date:, rate:)`.
    pub async fn exchange_rate(&self, date: NaiveDate, from: &str, to: &str, rate: Decimal) {
        sqlx::query(
            "INSERT INTO exchange_rates (from_currency, to_currency, rate, date, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $5)",
        )
        .bind(from)
        .bind(to)
        .bind(rate)
        .bind(date)
        .bind(self.now())
        .execute(&*self.db)
        .await
        .expect("exchange rate inserted");
    }

    /// `RecurringTransaction::Allocator.new(occurrence).allocate!(amount:)`, from no entry.
    pub async fn allocate(&self, occurrence: &RecurringOccurrence, amount: Decimal) {
        p3::allocate(
            &self.db,
            occurrence.family_id,
            occurrence.id,
            None,
            Some(amount),
            None,
        )
        .await
        .expect("allocation recorded");
    }

    /// `RecurringTransaction::Allocator.new(occurrence).mark_paid!(paid_on: Date.current)`.
    pub async fn pay(&self, occurrence: &RecurringOccurrence) {
        feat_recurring::engine::allocator::Allocator::new(
            occurrence.family_id,
            occurrence.id,
            self.clock(),
        )
        .mark_paid(&self.db, Some(self.today()))
        .await
        .expect("occurrence paid");
    }

    /// `RecurringOccurrence.find(id)`.
    pub async fn occurrence(&self, id: Uuid) -> RecurringOccurrence {
        sqlx::query_as::<_, RecurringOccurrence>(
            "SELECT * FROM recurring_occurrences WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&*self.db)
        .await
        .expect("occurrence found")
    }

    /// `RecurringTransaction.find(id)`.
    pub async fn series(&self, id: Uuid) -> RecurringTransaction {
        sqlx::query_as::<_, RecurringTransaction>(
            "SELECT * FROM recurring_transactions WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&*self.db)
        .await
        .expect("series found")
    }

    /// `family.entries.delete_all` (through the family's accounts): a family with no history.
    pub async fn clear_entries(&self, family: Uuid) {
        sqlx::query(
            "DELETE FROM entries WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
        )
        .bind(family)
        .execute(&*self.db)
        .await
        .expect("entries deleted");
    }

    /// `bill.recurring_occurrences.delete_all`.
    pub async fn clear_occurrences(&self, series: Uuid) {
        sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
            .bind(series)
            .execute(&*self.db)
            .await
            .expect("occurrences deleted");
    }

    /// `bill.recurring_occurrences.where("due_on > ?", date).delete_all`.
    pub async fn clear_occurrences_after(&self, series: Uuid, date: NaiveDate) {
        sqlx::query(
            "DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on > $2",
        )
        .bind(series)
        .bind(date)
        .execute(&*self.db)
        .await
        .expect("occurrences deleted");
    }

    /// `bill.recurring_occurrences.count`.
    pub async fn occurrence_count(&self, series: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1",
        )
        .bind(series)
        .fetch_one(&*self.db)
        .await
        .expect("occurrences counted")
    }

    /// `family.recurring_occurrences.count`.
    pub async fn occurrence_count_for_family(&self, family: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM recurring_occurrences WHERE family_id = $1")
            .bind(family)
            .fetch_one(&*self.db)
            .await
            .expect("occurrences counted")
    }

    /// `family.recurring_transactions.suggested.count`.
    pub async fn suggested_count(&self, family: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM recurring_transactions WHERE family_id = $1 AND status = 'suggested'",
        )
        .bind(family)
        .fetch_one(&*self.db)
        .await
        .expect("suggestions counted")
    }

    /// `bill.recurring_occurrences.open_status.exists?`.
    pub async fn has_open_occurrence(&self, series: Uuid) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND status = 'scheduled')",
        )
        .bind(series)
        .fetch_one(&*self.db)
        .await
        .expect("open occurrence checked")
    }
}

/// `n.months.ago` from `date`.
pub fn months_before(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(chrono::Months::new(months))
        .expect("month in range")
}

/// `date.days.ago` / `from_now` helpers, as the tests write them.
pub fn plus_days(date: NaiveDate, days: i64) -> NaiveDate {
    date + Duration::days(days)
}

/// A GET without a session, against the routes the app serves without sign-in (the calendar feed).
pub async fn anonymous_get(state: &AppState, path: &str) -> Response {
    ui::context::layer(feat_recurring::public_routes(), state)
        .with_state(state.clone())
        .oneshot(
            Request::get(path)
                .body(Body::empty())
                .expect("request built"),
        )
        .await
        .expect("the router answers")
}

/// `user.update!(preferences: ... merge("preview_features_enabled" => value))`.
pub async fn set_preview(db: &Db, user: Uuid, enabled: bool) {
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

/// A signed-in browser: the session cookie, the CSRF token, and the flash the last response left.
pub struct Client {
    router: Router,
    secret: String,
    cookie: String,
    token: String,
    /// The `_rsure_flash` cookie pair of the last response that set one.
    flash: Mutex<Option<String>>,
}

impl Client {
    fn cookie_header(&self) -> String {
        match self.flash.lock().expect("flash lock").as_deref() {
            Some(flash) => format!("{}; {flash}", self.cookie),
            None => self.cookie.clone(),
        }
    }

    fn remember_flash(&self, response: &Response) {
        for value in response.headers().get_all(header::SET_COOKIE) {
            let Ok(value) = value.to_str() else { continue };
            if !value.starts_with(FLASH_COOKIE) {
                continue;
            }
            let pair = value.split(';').next().unwrap_or_default();
            let cleared = pair == FLASH_COOKIE;
            *self.flash.lock().expect("flash lock") = (!cleared).then(|| pair.to_string());
        }
    }

    async fn run(&self, request: Request<Body>) -> Response {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        self.remember_flash(&response);
        response
    }

    /// `get path`.
    pub async fn get(&self, path: &str) -> Response {
        self.get_with(path, &[]).await
    }

    /// `get path, headers: { "Turbo-Frame" => "drawer" }`.
    pub async fn get_frame(&self, path: &str) -> Response {
        self.get_with(path, &[("Turbo-Frame", "drawer")]).await
    }

    /// A GET with extra request headers.
    pub async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::get(path).header(header::COOKIE, self.cookie_header());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::empty()).expect("request built"))
            .await
    }

    /// `post path, params:` (form-encoded, with the authenticity token).
    pub async fn post(&self, path: &str, form: &str) -> Response {
        self.send(Method::POST, path, form, &[]).await
    }

    /// `patch path, params:`.
    pub async fn patch(&self, path: &str, form: &str) -> Response {
        self.send(Method::PATCH, path, form, &[]).await
    }

    /// `delete path`.
    pub async fn delete(&self, path: &str) -> Response {
        self.send(Method::DELETE, path, "", &[]).await
    }

    /// Sends `method` with `form` (URL-encoded pairs) and the authenticity token, with extra headers.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        form: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        let body = if form.is_empty() {
            format!("authenticity_token={}", self.token)
        } else {
            format!("authenticity_token={}&{form}", self.token)
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.run(request.body(Body::from(body)).expect("request built"))
            .await
    }

    /// The flash the last response left, as Sure's `flash` (`notice` and `alert`).
    pub fn flash(&self) -> Option<Flash> {
        let pair = self.flash.lock().expect("flash lock").clone()?;
        let value = pair.strip_prefix(FLASH_COOKIE)?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("_rsure_flash={value}")
                .parse()
                .expect("cookie header value"),
        );
        let jar = SignedCookieJar::from_headers(&headers, cookie_key(&self.secret));
        let (_, flash) = flash::take(jar);
        Some(flash)
    }

    /// `flash[:alert]`.
    pub fn alert(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.alert)
    }

    /// `flash[:notice]`.
    pub fn notice(&self) -> Option<String> {
        self.flash().and_then(|flash| flash.notice)
    }
}

/// The response body as text.
pub async fn body(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body read");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

/// The `Location` header of a redirect.
pub fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .expect("location header")
        .to_string()
}

/// The response status.
pub fn status(response: &Response) -> StatusCode {
    response.status()
}

/// Form-encodes `pairs` as a browser submits them.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", p3::encode(key), p3::encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}
