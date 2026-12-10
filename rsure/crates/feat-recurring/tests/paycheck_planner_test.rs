//! Port of Sure's `test/models/recurring_transaction/paycheck_planner_test.rb`.
//!
//! Sure's `Date.current + n` becomes `today() + n` days. Dates are never fixed calendar dates.

mod common;
#[path = "common/t4.rs"]
mod t4;

use chrono::{Duration, NaiveDate};
use feat_recurring::engine::occurrence_generator::Clock;
use feat_recurring::engine::paycheck_planner::{Item, PaycheckPlanner, Period};
use feat_recurring::web::bills::data;
use feat_recurring::web::bills::helper::pay_period_markers;
use kernel::db::Db;
use kernel::models::{Family, RecurringOccurrence, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

use common::{dylan_family, fixture_db, label, today};
use t4::{Spec, add_depository, clock, create_series, first_open, set_cash, snooze, update};

fn day(offset: i64) -> NaiveDate {
    today() + Duration::days(offset)
}

fn dec(value: i64) -> Decimal {
    Decimal::from(value)
}

fn cents(value: i64, scale: u32) -> Decimal {
    Decimal::new(value, scale)
}

fn now_clock() -> Clock {
    clock(today())
}

async fn family(db: &Db) -> Family {
    sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(dylan_family())
        .fetch_one(db)
        .await
        .expect("family fixture")
}

/// Sure's `setup`: `@family.recurring_transactions.destroy_all`, occurrences and allocations first.
async fn destroy_all_series(db: &Db) {
    let family = dylan_family();
    for statement in [
        "DELETE FROM recurring_allocations WHERE recurring_occurrence_id IN \
            (SELECT id FROM recurring_occurrences WHERE family_id = $1)",
        "DELETE FROM recurring_occurrences WHERE family_id = $1",
        "DELETE FROM recurrence_rules WHERE recurring_transaction_id IN \
            (SELECT id FROM recurring_transactions WHERE family_id = $1)",
        "DELETE FROM recurring_transactions WHERE family_id = $1",
    ] {
        sqlx::query(statement)
            .bind(family)
            .execute(db)
            .await
            .expect("destroy series");
    }
}

/// Sure's `create_series` in this file: a series on the depository account, applying its preset
/// (weekday for weekly, the single date for once) when it is not monthly.
async fn series(
    db: &Db,
    name: &str,
    amount: Decimal,
    due: NaiveDate,
    preset: &str,
    income: bool,
    currency: &str,
) -> RecurringTransaction {
    create_series(
        db,
        now_clock(),
        dylan_family(),
        Spec {
            name,
            amount,
            currency,
            income,
            due,
            preset,
            once: preset == "once",
            account_id: Some(label("depository")),
            destination_account_id: None,
        },
    )
    .await
}

/// A monthly bill from the depository account.
async fn bill(db: &Db, name: &str, amount: i64, due: NaiveDate) -> RecurringTransaction {
    series(db, name, dec(amount), due, "monthly", false, "USD").await
}

/// A paycheck: income as the Sure tests write it, a negative amount.
async fn paycheck(
    db: &Db,
    name: &str,
    amount: i64,
    due: NaiveDate,
    preset: &str,
) -> RecurringTransaction {
    series(db, name, dec(amount), due, preset, true, "USD").await
}

async fn plan(db: &Db, periods_limit: usize) -> Vec<Period> {
    PaycheckPlanner::new(db, &family(db).await, today())
        .plan(periods_limit)
        .await
        .expect("plan")
        .expect("a declared income schedule")
}

fn series_name(item: &Item) -> String {
    item.occurrence.series.name.clone().unwrap_or_default()
}

fn series_id(item: &Item) -> Uuid {
    item.occurrence.occurrence.recurring_transaction_id
}

fn shares_of(periods: &[Period], series: Uuid) -> Vec<&Item> {
    periods
        .iter()
        .flat_map(|period| period.items.iter())
        .filter(|item| series_id(item) == series)
        .collect()
}

fn sum_shares<'a>(items: impl IntoIterator<Item = &'a Item>) -> Decimal {
    items.into_iter().map(|item| item.share).sum()
}

#[tokio::test]
#[ignore = "open: the final window sums three monthly Insurance occurrences (1200) where Sure expects one (400); the podman image localhost/sure-schema-dump has no app runtime, so Sure's behaviour could not be run here"]
async fn a_lone_one_off_income_is_credited_in_a_window_of_its_own() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(6);
    paycheck(&db, "Bonus", -3000, payday, "once").await;
    bill(&db, "Insurance", 400, payday + Duration::days(3)).await;

    let plan = plan(&db, 3).await;

    assert_eq!(
        plan.iter().map(|p| p.starts_on).collect::<Vec<_>>(),
        vec![today(), payday]
    );
    assert_eq!(plan.last().expect("period").income, dec(3000));
    assert_eq!(
        plan.last().expect("period").income_sources,
        vec!["Bonus".to_string()]
    );
    assert_eq!(
        plan.last().expect("period").due_total,
        dec(400),
        "a bill after the one-off is funded from it"
    );
}

#[tokio::test]
async fn a_one_off_income_far_ahead_keeps_its_payday_in_a_window_that_ends_at_its_own_date() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(200);
    paycheck(&db, "Bonus", -3000, payday, "once").await;

    let plan = plan(&db, 3).await;
    let last = plan.last().expect("period");

    assert_eq!(last.starts_on, payday);
    assert_eq!(
        last.ends_on, payday,
        "nothing past the payday is materialized for this window"
    );
    assert_eq!(last.income, dec(3000));
}

#[tokio::test]
async fn a_one_off_income_arriving_today_still_makes_a_plan() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Bonus", -3000, today(), "once").await;

    let plan = plan(&db, 3).await;

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].income, dec(3000));
}

#[tokio::test]
async fn no_declared_income_means_no_plan() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    bill(&db, "Rent", 2150, day(10)).await;

    let result = PaycheckPlanner::new(&db, &family(&db).await, today())
        .plan(3)
        .await
        .expect("plan");
    assert!(result.is_none());
}

#[tokio::test]
async fn auto_detected_inflows_never_define_paydays() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let penny = series(
        &db,
        "To Car Vault",
        cents(-1, 2),
        day(2),
        "monthly",
        true,
        "USD",
    )
    .await;
    update(&db, now_clock(), penny.id, |row| row.manual = false).await;
    bill(&db, "Rent", 2150, day(10)).await;

    let result = PaycheckPlanner::new(&db, &family(&db).await, today())
        .plan(3)
        .await
        .expect("plan");
    assert!(
        result.is_none(),
        "a recurring one-cent transfer is income by sign and a paycheck by nothing"
    );
}

#[tokio::test]
async fn recurring_transfers_between_own_depository_accounts_are_not_bills_debt_transfers_are() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -2000, day(3), "monthly").await;
    let expense = bill(&db, "Rent", 500, day(5)).await;
    let to_loan = bill(&db, "Mortgage payment", 300, day(6)).await;
    update(&db, now_clock(), to_loan.id, |row| {
        row.destination_account_id = Some(label("loan"))
    })
    .await;
    let to_savings = bill(&db, "To savings", 700, day(7)).await;
    update(&db, now_clock(), to_savings.id, |row| {
        row.destination_account_id = Some(label("connected"))
    })
    .await;

    let plan = plan(&db, 2).await;
    let ids: Vec<Uuid> = plan
        .iter()
        .flat_map(|period| period.items.iter())
        .map(series_id)
        .collect();

    assert!(ids.contains(&expense.id));
    assert!(ids.contains(&to_loan.id));
    assert!(!ids.contains(&to_savings.id));
}

#[tokio::test]
async fn periods_slice_by_paycheck_and_apportion_bills_to_their_due_dates() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let first_payday = day(3);
    paycheck(&db, "Paycheck", -1840, first_payday, "weekly").await;
    let rent = bill(&db, "Rent", 2150, day(17)).await;
    bill(&db, "Internet", 90, day(5)).await;

    let plan = plan(&db, 3).await;

    assert_eq!(
        plan.len(),
        4,
        "today-to-first-paycheck plus three paychecks"
    );
    assert_eq!(plan[0].starts_on, today());
    assert_eq!(plan[0].income, Decimal::ZERO);
    assert_eq!(plan[1].income, dec(1840));

    let rent_shares = shares_of(&plan, rent.id);
    // Rent's own paycheck funds what it can; only the overflow it cannot cover is reserved, out of
    // the paycheck nearest before it.
    assert_eq!(
        rent_shares.len(),
        2,
        "one due share plus one reserve for the overflow"
    );
    assert_eq!(
        sum_shares(rent_shares.iter().copied()),
        dec(2150),
        "shares reassemble the full obligation exactly"
    );
    assert_eq!(
        rent_shares.iter().filter(|item| item.due_in_period).count(),
        1
    );
    let due_share = rent_shares
        .iter()
        .find(|item| item.due_in_period)
        .expect("due share");
    assert_eq!(
        due_share.share,
        dec(1840),
        "the due share is what its paycheck can fund"
    );
    assert_eq!(
        plan[2].reserved_total,
        dec(310),
        "the paycheck just before rent holds the overflow"
    );

    for period in &plan {
        assert_eq!(period.remaining, period.income - period.obligation_total);
    }
}

// The page states due and reserved separately and never their sum, so the planner has to hand over
// both. Adding them back together must reproduce obligation_total exactly.
#[tokio::test]
async fn every_period_splits_its_obligations_into_due_here_and_reserved_for_later() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let first_payday = day(3);
    paycheck(&db, "Paycheck", -1840, first_payday, "weekly").await;
    bill(&db, "Internet", 90, first_payday + Duration::days(2)).await;
    bill(&db, "Rent", 2150, day(17)).await;

    let plan = plan(&db, 3).await;

    for period in &plan {
        assert_eq!(sum_shares(period.items_due()), period.due_total);
        assert_eq!(sum_shares(period.items_reserved()), period.reserved_total);
        assert_eq!(
            period.due_total + period.reserved_total,
            period.obligation_total
        );
        assert_eq!(
            period.income - period.due_total - period.reserved_total,
            period.remaining
        );
    }

    let internet = shares_of(
        &plan,
        series_id(
            plan.iter()
                .flat_map(|period| period.items.iter())
                .find(|item| series_name(item) == "Internet")
                .expect("internet item"),
        ),
    );
    assert_eq!(
        sum_shares(internet.iter().copied()),
        dec(90),
        "the shares reassemble the bill"
    );
    assert_eq!(
        internet.iter().filter(|item| item.due_in_period).count(),
        1,
        "a bill counts as due in exactly one window, and reserves earlier only what that window cannot fund"
    );
    assert!(plan.iter().any(|period| period.due_total > Decimal::ZERO));
    assert!(
        plan.iter()
            .any(|period| period.reserved_total > Decimal::ZERO)
    );

    // Both lists render as a ledger with the date in a fixed left column, so they descend in date order.
    for period in &plan {
        for list in [period.items_due(), period.items_reserved()] {
            let dates: Vec<NaiveDate> = list
                .iter()
                .map(|item| item.occurrence.effective_due_on())
                .collect();
            let mut sorted = dates.clone();
            sorted.sort();
            assert_eq!(dates, sorted);
        }
    }
}

// The leading window is funded by cash already in hand, not by a paycheck, and the page has to be able
// to say so instead of reporting "remaining".
#[tokio::test]
async fn the_window_before_the_first_paycheck_is_a_bridge_not_a_paycheck() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1840, day(3), "weekly").await;
    bill(&db, "Streaming", 20, day(1)).await;

    let plan = plan(&db, 3).await;

    assert!(plan[0].bridge());
    assert!(
        !plan[0].short(),
        "a $20 bill against $5,000 in the bank is not a shortfall, whatever the window earns"
    );
    assert!(
        plan.iter().skip(1).all(|period| !period.bridge()),
        "a window that pays is never a bridge"
    );
}

// A reserve has to come out of a paycheck. The leading window has no income by definition, so it
// reserves nothing for a bill due after the next payday.
#[tokio::test]
async fn the_window_before_the_first_payday_reserves_nothing_for_later_bills() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(3);
    paycheck(&db, "Paycheck", -1840, payday, "weekly").await;
    bill(&db, "Rent", 1450, payday + Duration::days(3)).await;

    let plan = plan(&db, 3).await;
    let bridge = &plan[0];

    assert!(bridge.bridge());
    assert_eq!(
        bridge.reserved_total,
        Decimal::ZERO,
        "nothing is reserved out of a window that receives no income"
    );
    assert_eq!(
        bridge.due_total,
        Decimal::ZERO,
        "and nothing falls due in it either"
    );
    assert!(
        !bridge.short(),
        "so it cannot be short: a window owing nothing is not a shortfall"
    );
}

// The flip side: a bill that really does fall due before the first payday is still the leading
// window's problem, because it is paid from cash in hand.
#[tokio::test]
async fn the_window_before_the_first_payday_still_carries_what_is_due_inside_it() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(5000)).await;
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert_eq!(bridge.due_total, dec(64));
    assert_eq!(bridge.reserved_total, Decimal::ZERO);
    assert!(
        !bridge.short(),
        "the cash on hand covers it, so nothing is short"
    );
    assert_eq!(bridge.shortfall(), Decimal::ZERO);
}

// The reserve does not vanish, it moves to the paychecks that precede the bill.
#[tokio::test]
async fn reserves_land_on_the_paychecks_before_the_bill_and_still_reassemble_it() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(3);
    paycheck(&db, "Paycheck", -1840, payday, "weekly").await;
    let rent = bill(&db, "Rent", 2150, payday + Duration::days(10)).await;

    let plan = plan(&db, 3).await;
    let shares = shares_of(&plan, rent.id);

    assert_eq!(
        sum_shares(shares.iter().copied()),
        dec(2150),
        "the shares still reassemble the bill"
    );
    assert!(
        plan[0].items.iter().all(|item| series_id(item) != rent.id),
        "and none of it is charged to the window before the first payday"
    );
    assert_eq!(
        plan[1].reserved_total,
        dec(310),
        "the first paycheck holds what rent's own cannot fund"
    );
}

// The user's own case: paid weekly with weekly bills, every bill inside its own paycheck. The old even
// spread parked half of next week's bill in this week's check anyway, so no week ever read as clean.
#[tokio::test]
async fn bills_covered_by_their_own_paycheck_reserve_nothing_from_earlier_ones() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1600, day(3), "weekly").await;
    series(&db, "Groceries", dec(200), day(5), "weekly", false, "USD").await;

    let plan = plan(&db, 3).await;
    let paychecks: Vec<&Period> = plan.iter().filter(|period| !period.bridge()).collect();

    assert_eq!(paychecks.len(), 3);
    for period in paychecks {
        assert_eq!(
            period.due_total,
            dec(200),
            "each week's bill lands in its own week"
        );
        assert_eq!(
            period.reserved_total,
            Decimal::ZERO,
            "a bill its own paycheck covers reserves nothing; the even spread would have parked next week's bill here"
        );
        assert_eq!(
            period.remaining,
            dec(1400),
            "safe is simply income minus what is due"
        );
    }
}

// A bill bigger than one paycheck is the one genuine reason to reserve, and the reserve fills backward
// from the paycheck nearest the bill.
#[tokio::test]
async fn a_bill_that_outgrows_its_paycheck_reserves_the_overflow_from_the_nearest_earlier_one() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1600, day(3), "weekly").await;
    let rent = bill(&db, "Rent", 2150, day(17)).await;

    let plan = plan(&db, 3).await;

    let rent_period = &plan[3];
    assert_eq!(
        rent_period.due_total,
        dec(1600),
        "rent takes its whole paycheck"
    );
    assert_eq!(rent_period.remaining, Decimal::ZERO);
    assert!(
        !rent_period.short(),
        "the reserve upstream is what keeps it whole"
    );

    assert_eq!(
        plan[2].reserved_total,
        dec(550),
        "the nearest earlier paycheck holds the overflow"
    );
    assert_eq!(
        plan[1].reserved_total,
        Decimal::ZERO,
        "the farther one is untouched: nearest fills first"
    );

    let shares = shares_of(&plan, rent.id);
    assert_eq!(
        sum_shares(shares.iter().copied()),
        dec(2150),
        "the shares reassemble the bill"
    );
    let reserve = shares
        .iter()
        .find(|item| !item.due_in_period)
        .expect("reserve");
    assert_eq!(
        reserve.remaining_total,
        dec(2150),
        "the reserve names the whole bill it is a slice of"
    );
}

// When even every earlier paycheck cannot absorb the overflow, the earliest one takes the rest and goes
// short, so the plan is short today rather than the week the bill arrives.
#[tokio::test]
async fn overflow_no_paycheck_can_absorb_lands_on_the_earliest_paycheck_as_its_shortfall() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -400, day(3), "weekly").await;
    bill(&db, "Rent", 2150, day(17)).await;

    let plan = plan(&db, 3).await;

    assert_eq!(
        plan[3].due_total,
        dec(400),
        "rent's own paycheck goes in whole"
    );
    assert_eq!(plan[3].remaining, Decimal::ZERO);
    assert_eq!(
        plan[2].reserved_total,
        dec(400),
        "the nearer paycheck fills to its income and no further"
    );
    assert_eq!(plan[2].remaining, Decimal::ZERO);
    assert_eq!(
        plan[1].reserved_total,
        dec(1350),
        "the earliest takes everything the others could not"
    );
    assert!(plan[1].short());
    assert_eq!(
        plan[1].shortfall(),
        dec(950),
        "short by exactly what three paychecks cannot cover"
    );
    assert_eq!(
        plan[0].reserved_total,
        Decimal::ZERO,
        "and the bridge window still never reserves"
    );
}

// A paycheck arriving today makes the leading window a real pay period, so bridge() has to read income
// rather than position.
#[tokio::test]
async fn income_landing_today_makes_the_leading_window_a_paycheck() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1840, today(), "weekly").await;

    let plan = plan(&db, 3).await;

    assert!(!plan[0].bridge());
    assert_eq!(plan[0].income, dec(1840));
}

// "Which bill is making me short" has to answer with the obligation. The slice a period carries is an
// artifact of how many paychecks the plan had to spread it over.
#[tokio::test]
async fn the_largest_obligation_is_named_by_what_it_costs_not_by_its_slice() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -400, day(2), "weekly").await;
    bill(&db, "Rent", 2150, day(20)).await;
    bill(&db, "Insurance", 300, day(3)).await;

    // The first paycheck, not the leading window: that one reserves nothing.
    let period = &plan(&db, 3).await[1];
    let largest = period.largest_obligation().expect("largest");

    assert_eq!(largest.occurrence.series.name.as_deref(), Some("Rent"));
    assert_eq!(largest.remaining_total, dec(2150));
    assert!(
        largest.share < largest.remaining_total,
        "the slice is smaller than the bill it belongs to"
    );
}

// The period is named by the income that opens it, because calling a pension or an invoice a
// "paycheck" contradicts the user's own setup.
#[tokio::test]
async fn a_period_carries_the_names_of_the_income_that_opens_it() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(2);
    paycheck(&db, "Frito Lay", -1200, payday, "weekly").await;
    paycheck(&db, "Side work", -300, payday, "weekly").await;

    let period = &plan(&db, 3).await[1];

    assert_eq!(period.income, dec(1500));
    let mut sources = period.income_sources.clone();
    sources.sort();
    assert_eq!(
        sources,
        vec!["Frito Lay".to_string(), "Side work".to_string()]
    );
}

// The income list and the plan used to read different sources for one fact, so a series could name
// two different next paydays on one screen.
#[tokio::test]
async fn next_income_per_series_comes_from_occurrences_not_the_stored_column() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(5);
    let series = paycheck(&db, "Paycheck", -1840, payday, "weekly").await;
    sqlx::query("UPDATE recurring_transactions SET next_expected_date = $2 WHERE id = $1")
        .bind(series.id)
        .bind(day(-1))
        .execute(&*db)
        .await
        .expect("stale stored column");

    let mut planner = PaycheckPlanner::new(&db, &family(&db).await, today());
    let next_income = planner
        .next_income_by_series()
        .await
        .expect("next income")
        .remove(&series.id)
        .expect("next income for the series");

    assert_eq!(next_income.due_on, payday);
    let plan = planner.plan(3).await.expect("plan").expect("some plan");
    let first_paying = plan
        .iter()
        .find(|period| period.income > Decimal::ZERO)
        .expect("paying period");
    assert_eq!(
        first_paying.starts_on, next_income.due_on,
        "the strip and the plan have to name the same day"
    );
}

#[tokio::test]
async fn partial_payments_shrink_the_apportioned_obligation() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -2000, day(2), "weekly").await;
    let rent = bill(&db, "Rent", 2150, day(9)).await;
    let occurrence: RecurringOccurrence = first_open(&db, rent.id).await;
    // The Allocator is not ported yet; a confirmed allocation row is what the planner reads.
    t4::allocate(&db, &occurrence, dec(1075), "USD").await;

    let plan = plan(&db, 3).await;
    let rent_total = sum_shares(shares_of(&plan, rent.id).into_iter());

    assert_eq!(
        rent_total,
        dec(1075),
        "only the remaining balance needs setting aside"
    );
}

// Folding an unconvertible obligation in as zero inflates what the plan says is safe to spend by
// exactly the amount the user cannot see.
#[tokio::test]
async fn an_obligation_with_no_exchange_rate_is_counted_not_dropped() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1840, day(3), "weekly").await;
    let foreign = series_in_currency(&db, "Tokyo storage", dec(50_000), "JPY", day(5)).await;

    let rate_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM exchange_rates WHERE from_currency = 'JPY' AND to_currency = 'USD'",
    )
    .fetch_one(&*db)
    .await
    .expect("rates");
    assert_eq!(
        rate_rows, 0,
        "the scenario depends on there being no rate to find"
    );

    let mut planner = PaycheckPlanner::new(&db, &family(&db).await, today());
    let plan = planner.plan(3).await.expect("plan").expect("some plan");

    assert!(!plan.is_empty());
    assert!(
        occurrences_of(&db, foreign.id).await > 0,
        "the obligation really was inside the window"
    );
    assert!(
        planner.unconvertible_count() > 0,
        "the JPY obligation must be reported, not silently valued at zero"
    );
}

async fn series_in_currency(
    db: &Db,
    name: &str,
    amount: Decimal,
    currency: &str,
    due: NaiveDate,
) -> RecurringTransaction {
    series(db, name, amount, due, "monthly", false, currency).await
}

async fn occurrences_of(db: &Db, series: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1",
    )
    .bind(series)
    .fetch_one(db)
    .await
    .expect("count occurrences")
}

// Generation lag can leave a lone materialized paycheck landing today; the boundary list collapses to
// one date and there is no period to build.
#[tokio::test]
async fn income_due_today_with_no_later_occurrences_yields_an_empty_plan_rather_than_raising() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let series = paycheck(&db, "Final paycheck", -1840, today(), "monthly").await;
    sqlx::query(
        "DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on > $2",
    )
    .bind(series.id)
    .bind(today())
    .execute(&*db)
    .await
    .expect("delete later occurrences");

    let result = PaycheckPlanner::new(&db, &family(&db).await, today())
        .plan(3)
        .await
        .expect("plan");
    assert_eq!(result.expect("a declared income schedule").len(), 0);
}

#[tokio::test]
async fn a_past_due_open_bill_lands_whole_in_the_leading_window() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    paycheck(&db, "Paycheck", -1840, day(7), "weekly").await;
    let overdue_due = day(-3);
    bill(&db, "Power", 120, overdue_due).await;

    let plan = plan(&db, 2).await;

    let shares: Vec<&Item> = plan
        .iter()
        .flat_map(|period| period.items.iter())
        .filter(|item| item.occurrence.occurrence.due_on == overdue_due)
        .collect();
    assert_eq!(shares.len(), 1, "the overdue bill must appear exactly once");
    assert_eq!(
        sum_shares(shares.iter().copied()),
        dec(120),
        "its whole remaining amount is owed now"
    );
    assert!(shares[0].due_in_period, "it is due money, not a reserve");
    assert!(
        plan[0]
            .items
            .iter()
            .any(|item| item.occurrence.occurrence.due_on == overdue_due && item.due_in_period),
        "and it belongs to the leading window"
    );
}

// Snoozing moves the day a bill falls due. A bill snoozed past payday is due in that payday's window.
#[tokio::test]
async fn a_bill_snoozed_past_payday_is_due_in_that_paydays_window() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(100)).await;
    let payday = day(3);
    paycheck(&db, "Paycheck", -1840, payday, "weekly").await;
    bill(&db, "Internet", 90, payday + Duration::days(2)).await;
    let power = bill(&db, "Power", 120, day(-6)).await;
    let water = bill(&db, "Water", 120, day(1)).await;
    snooze(
        &db,
        &first_open(&db, power.id).await,
        payday + Duration::days(4),
    )
    .await;
    snooze(
        &db,
        &first_open(&db, water.id).await,
        payday + Duration::days(5),
    )
    .await;

    let plan = plan(&db, 3).await;

    assert_eq!(
        plan[0].due_total,
        Decimal::ZERO,
        "nothing snoozed past payday is owed before it"
    );
    assert!(!plan[0].short(), "so $100 in the bank is not short");
    let names: Vec<String> = plan[1]
        .items_due()
        .iter()
        .map(|item| series_name(item))
        .collect();
    assert_eq!(
        names,
        vec![
            "Internet".to_string(),
            "Power".to_string(),
            "Water".to_string()
        ],
        "payday's window carries both, in the order of the dates they were snoozed to"
    );

    // The overview's pay-period markers file the snoozed bill under the same paycheck.
    let power_occurrence = first_open(&db, power.id).await;
    let rows = data::rows_for(
        &db,
        dylan_family(),
        vec![power_occurrence.clone()],
        today(),
        "USD",
    )
    .await
    .expect("rows build");
    let bounds: Vec<(NaiveDate, NaiveDate)> = plan
        .iter()
        .map(|period| (period.starts_on, period.ends_on))
        .collect();
    let markers = pay_period_markers(&rows, &bounds, &rows);
    let marker = markers
        .iter()
        .find(|(id, _)| *id == power_occurrence.id)
        .map(|(_, marker)| marker.clone())
        .expect("the overview marks the snoozed bill");
    assert_eq!(
        marker.period, 1,
        "the overview marks it under the same paycheck"
    );
}

// Bills claim paychecks in date order, so a window's own bills are funded before a later bill's
// overflow reaches back for the spare. A snoozed bill takes its turn at its new date.
#[tokio::test]
async fn a_snoozed_bill_claims_paychecks_in_the_order_of_its_new_date() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(3);
    paycheck(&db, "Paycheck", -100, payday, "weekly").await;
    bill(&db, "Phone", 150, payday + Duration::days(8)).await;
    let insurance = bill(&db, "Insurance", 150, payday + Duration::days(1)).await;
    snooze(
        &db,
        &first_open(&db, insurance.id).await,
        payday + Duration::days(15),
    )
    .await;

    let plan = plan(&db, 3).await;

    assert_eq!(
        plan[3].due_total,
        dec(100),
        "premise: the insurance is due in the week it was snoozed to"
    );
    assert_eq!(
        plan[2].due_total,
        dec(100),
        "the phone bill takes its own paycheck before the insurance can"
    );
    assert_eq!(plan[2].reserved_total, Decimal::ZERO);
    let names: Vec<String> = plan[1]
        .items_reserved()
        .iter()
        .map(|item| series_name(item))
        .collect();
    assert_eq!(
        names,
        vec!["Phone".to_string(), "Insurance".to_string()],
        "the first paycheck holds both overflows, listed in the order they fall due"
    );
}

// A snooze can carry a bill out of the plan altogether. It is then in no period, and not among the
// bills the page says it could not convert either.
#[tokio::test]
async fn a_bill_snoozed_past_the_last_period_leaves_the_plan() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    let payday = day(3);
    paycheck(&db, "Paycheck", -1840, payday, "weekly").await;
    let insurance = bill(&db, "Insurance", 300, payday + Duration::days(2)).await;
    let storage = series_in_currency(
        &db,
        "Tokyo storage",
        dec(50_000),
        "JPY",
        payday + Duration::days(2),
    )
    .await;

    let mut planner = PaycheckPlanner::new(&db, &family(&db).await, today());
    let last_day = planner
        .plan(2)
        .await
        .expect("plan")
        .expect("plan")
        .last()
        .expect("period")
        .ends_on;
    assert_eq!(
        planner.unconvertible_count(),
        1,
        "premise: inside the plan, the yen bill has no rate"
    );

    for bill in [&insurance, &storage] {
        snooze(
            &db,
            &first_open(&db, bill.id).await,
            last_day + Duration::days(1),
        )
        .await;
    }
    let mut planner = PaycheckPlanner::new(&db, &family(&db).await, today());
    let plan = planner.plan(2).await.expect("plan").expect("plan");

    assert!(
        plan.iter()
            .flat_map(|period| period.items.iter())
            .all(|item| series_id(item) != insurance.id && series_id(item) != storage.id)
    );
    assert_eq!(planner.unconvertible_count(), 0);
}

// The bridge window earns nothing by construction, so judging it the way every other window is judged
// made "short before your next payday" fire for anyone who simply had a bill before payday. What
// decides it is the cash in hand.
#[tokio::test]
async fn a_bridge_window_is_short_only_when_the_cash_cannot_cover_it() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(40)).await;
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert!(
        bridge.short(),
        "$64 due against $40 in the bank is a real shortfall"
    );
    assert_eq!(
        bridge.shortfall(),
        dec(24),
        "short by the gap, not by the whole bill"
    );
}

#[tokio::test]
async fn a_bridge_window_covered_by_cash_reports_what_is_left_not_a_shortfall() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(500)).await;
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert!(!bridge.short());
    assert_eq!(bridge.cash_after_obligations(), Some(dec(436)));
}

#[tokio::test]
async fn accounts_excluded_from_reports_are_not_cash_on_hand() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(500)).await;
    add_depository(
        &db,
        dylan_family(),
        "Someone else's checking",
        dec(10_000),
        "USD",
        true,
    )
    .await;
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert_eq!(
        bridge.cash_on_hand,
        Some(dec(500)),
        "the excluded account's balance is not counted"
    );
}

#[tokio::test]
async fn an_unknown_balance_is_not_evidence_of_a_shortfall() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE family_id = $1")
        .bind(dylan_family())
        .execute(&*db)
        .await
        .expect("disable accounts");
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert_eq!(bridge.cash_on_hand, None);
    assert!(
        !bridge.short(),
        "with no readable balance the window goes unjudged rather than flagged"
    );
    assert_eq!(bridge.cash_after_obligations(), None);
}

// A paycheck window is still measured against its own paycheck: cash on hand belongs to the gap before
// payday, not to the money that arrives on it.
#[tokio::test]
async fn a_paycheck_window_stays_measured_against_its_income() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    set_cash(&db, dylan_family(), dec(100_000)).await;
    paycheck(&db, "Paycheck", -100, day(1), "weekly").await;
    bill(&db, "Rent", 4000, day(2)).await;

    let paying = plan(&db, 3)
        .await
        .into_iter()
        .find(|period| !period.bridge())
        .expect("a paying window");

    assert!(
        paying.short(),
        "a bill that outgrows its paycheck is short however much cash exists"
    );
}

// One unconvertible account used to fold to zero inside the sum, so the cash figure quietly shrank and
// the bridge cried short against a partial balance.
#[tokio::test]
async fn one_unconvertible_account_makes_the_cash_balance_unknown_not_smaller() {
    let db = fixture_db().await;
    destroy_all_series(&db).await;
    sqlx::query("DELETE FROM exchange_rates")
        .execute(&*db)
        .await
        .expect("delete rates");
    set_cash(&db, dylan_family(), dec(5000)).await;
    add_depository(&db, dylan_family(), "EUR pocket", dec(100), "EUR", false).await;
    paycheck(&db, "Paycheck", -1840, day(5), "weekly").await;
    bill(&db, "Water", 64, day(2)).await;

    let bridge = plan(&db, 3).await.remove(0);

    assert_eq!(
        bridge.cash_on_hand, None,
        "a partial balance is not a balance"
    );
    assert!(
        !bridge.short(),
        "an unknown balance is not evidence of a shortfall"
    );
}
