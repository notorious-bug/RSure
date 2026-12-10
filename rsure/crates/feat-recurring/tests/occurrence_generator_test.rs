//! Port of Sure's `test/models/recurring_transaction/occurrence_generator_test.rb`.
//!
//! Sure runs each test under `travel_to` a fixed date. Here `on(m, d)` is day `d` of the month `m`
//! months after the one Sure's August 2026 maps to, so `on(0, 13)` is Sure's `Date.new(2026, 8, 13)`
//! and `on(3, 13)` is its November. The layout relative to the travel date is what the tests check.

mod common;
#[path = "common/t4.rs"]
mod t4;

use chrono::{Datelike, Duration, Months, NaiveDate, Weekday};
use feat_recurring::engine::frequency_preset::PresetInput;
use feat_recurring::engine::occurrence_generator::{Clock, OccurrenceGenerator};
use kernel::db::Db;
use kernel::models::{RecurringOccurrence, RecurringStatus, RecurringTransaction, WeekendAdjust};
use rust_decimal::Decimal;
use uuid::Uuid;

use common::{dylan_family, fixture_db, label};
use t4::{
    allocate, clock, in_month, insert_occurrence, load, load_rules, month_where_day_is,
    occurrence_on, occurrences, save_preset, update,
};

/// Sure's `Date.new(2026, 8 + month_offset, day)`, relative to the current month.
fn on(month_offset: i32, day: u32) -> NaiveDate {
    in_month(month_offset, day)
}

/// The first day of the month `months` after `date`'s month.
fn month_start_after(date: NaiveDate, months: i32) -> NaiveDate {
    let shifted = if months >= 0 {
        date.checked_add_months(Months::new(months as u32))
    } else {
        date.checked_sub_months(Months::new(months.unsigned_abs()))
    }
    .expect("month in range");
    NaiveDate::from_ymd_opt(shifted.year(), shifted.month(), 1).expect("first of month")
}

/// The last day of the month `month_offset` from the current one.
fn month_end(month_offset: i32) -> NaiveDate {
    month_start_after(on(month_offset, 1), 1) - Duration::days(1)
}

fn iso(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

async fn netflix(db: &Db) -> RecurringTransaction {
    load(db, label("netflix_subscription")).await
}

/// Sure's `setup`: the netflix fixture with its occurrences cleared.
async fn setup(db: &Db) -> RecurringTransaction {
    let series = netflix(db).await;
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(series.id)
        .execute(db)
        .await
        .expect("clear occurrences");
    series
}

/// Sure's `Generator.new(series).generate!`.
async fn generate(db: &Db, clock: Clock, series: &RecurringTransaction) -> u64 {
    let rules = load_rules(db, series.id).await;
    let generator = OccurrenceGenerator::new(series, &rules).expect("schedule");
    let mut conn = db.acquire().await.expect("connection");
    generator
        .generate(&mut conn, clock, None)
        .await
        .expect("generate")
}

async fn dues(db: &Db, id: Uuid) -> Vec<NaiveDate> {
    t4::dues(db, id).await
}

fn ids_between(rows: &[RecurringOccurrence], from: NaiveDate, to: NaiveDate) -> Vec<Uuid> {
    rows.iter()
        .filter(|o| o.due_on >= from && o.due_on <= to)
        .map(|o| o.id)
        .collect()
}

#[tokio::test]
async fn generates_the_current_cycle_and_the_horizon_idempotently() {
    let db = fixture_db().await;
    let series = setup(&db).await;
    let clock = clock(on(0, 13));

    let created = generate(&db, clock, &series).await;
    let rows = occurrences(&db, series.id).await;

    // Day-5 monthly bill: the current cycle started on the 5th, so the recently-due occurrence
    // exists alongside the future window.
    assert_eq!(rows.first().expect("rows").due_on, on(0, 5));
    assert!(rows.last().expect("rows").due_on <= on(3, 13));
    assert!(created >= 3);

    assert_eq!(
        generate(&db, clock, &series).await,
        0,
        "second run inserts nothing"
    );
}

#[tokio::test]
async fn the_horizon_always_includes_the_next_occurrence_of_a_slow_cadence() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let input = PresetInput {
        preset: "annual",
        day_of_month: Some(1),
        month_of_year: Some(on(7, 1).month() as i32),
        ..Default::default()
    };
    save_preset(&db, clock(on(0, 13)), series.id, &input).await;

    assert!(
        dues(&db, series.id).await.contains(&on(7, 1)),
        "annual occurrence beyond 90 days must still materialize"
    );
}

#[tokio::test]
async fn regenerate_future_respects_closed_and_allocated_rows() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(0, 13));
    generate(&db, clock, &series).await;

    let paid = occurrence_on(&db, series.id, on(1, 5)).await;
    allocate(&db, &paid, Decimal::from(5), "USD").await;
    let future = occurrence_on(&db, series.id, on(2, 5)).await;

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(20),
            ..Default::default()
        },
    )
    .await;

    let remaining = occurrences(&db, series.id).await;
    let ids: Vec<Uuid> = remaining.iter().map(|o| o.id).collect();
    let remaining_dues: Vec<NaiveDate> = remaining.iter().map(|o| o.due_on).collect();
    assert!(
        ids.contains(&paid.id),
        "allocated rows survive schedule edits"
    );
    assert!(
        !ids.contains(&future.id),
        "unallocated future rows are rebuilt"
    );
    assert!(remaining_dues.contains(&on(0, 20)));
    // 15 days from the paid row is outside the monthly half cycle, so a deliberate move to another
    // week still gets its own occurrence.
    assert!(remaining_dues.contains(&on(1, 20)));
}

#[tokio::test]
async fn converting_a_repeating_bill_to_once_keeps_unpaid_past_occurrences_and_adds_the_one_date() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(3, 13));
    generate(&db, clock, &series).await;

    let past = on(1, 5);
    insert_occurrence(&db, &series, past, past).await;

    let once_on = iso(on(4, 1));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&once_on),
            ..Default::default()
        },
    )
    .await;

    let dues = dues(&db, series.id).await;
    assert!(dues.contains(&past), "an earlier unpaid bill is still owed");
    assert!(
        dues.contains(&on(3, 5)),
        "the overdue occurrence from the old schedule stays"
    );
    assert!(
        dues.contains(&on(4, 1)),
        "the one date is scheduled beside those"
    );
    assert!(
        !dues.contains(&on(4, 5)),
        "later repeating dates are rebuilt away"
    );
}

#[tokio::test]
async fn moving_an_unpaid_one_off_still_replaces_its_past_date() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(3, 13));

    let due = iso(on(3, 1));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&due),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(dues(&db, series.id).await, vec![on(3, 1)]);

    let moved = iso(on(4, 1));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&moved),
            ..Default::default()
        },
    )
    .await;

    assert_eq!(dues(&db, series.id).await, vec![on(4, 1)]);
}

#[tokio::test]
async fn moving_a_one_off_drops_only_its_own_date_and_keeps_overdue_rows_from_the_repeating_schedule()
 {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(3, 13));
    generate(&db, clock, &series).await;
    let overdue = occurrence_on(&db, series.id, on(3, 5)).await;

    let first = iso(on(4, 1));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&first),
            ..Default::default()
        },
    )
    .await;
    let second = iso(on(4, 20));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&second),
            ..Default::default()
        },
    )
    .await;

    let dues = dues(&db, series.id).await;
    assert!(
        dues.contains(&overdue.due_on),
        "the earlier unpaid bill is still owed"
    );
    assert!(
        dues.contains(&on(4, 20)),
        "an old row nearby must not stand in for the new date"
    );
    assert!(
        !dues.contains(&on(4, 1)),
        "the date it moved off is replaced"
    );
}

#[tokio::test]
#[ignore = "needs RecurringTransaction::Allocator#mark_paid! (allocator, T3) and the installment bill type; not ported yet"]
async fn a_one_payment_installment_moved_by_a_day_keeps_its_paid_row_standing_in_for_the_payment() {
}

#[tokio::test]
async fn pausing_an_overdue_one_off_keeps_its_row() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(3, 13));

    let due = iso(on(3, 1));
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "once",
            once_on: Some(&due),
            ..Default::default()
        },
    )
    .await;

    update(&db, clock, series.id, |row| {
        row.status = RecurringStatus::Paused
    })
    .await;

    assert_eq!(dues(&db, series.id).await, vec![on(3, 1)]);
}

#[tokio::test]
async fn pausing_prunes_the_re_generatable_future_and_resuming_rebuilds_it() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(0, 13));
    generate(&db, clock, &series).await;
    assert!(occurrences(&db, series.id).await.len() > 1);

    let future = |dues: &[NaiveDate]| dues.iter().filter(|due| **due >= clock.today).count();

    update(&db, clock, series.id, |row| {
        row.status = RecurringStatus::Paused
    })
    .await;
    assert_eq!(future(&dues(&db, series.id).await), 0);

    update(&db, clock, series.id, |row| {
        row.status = RecurringStatus::Active
    })
    .await;
    assert!(future(&dues(&db, series.id).await) >= 3);
}

#[tokio::test]
async fn a_declared_bills_first_obligation_is_its_anchor_never_a_fabricated_previous_cycle() {
    let db = fixture_db().await;
    let clock = clock(on(0, 13));
    let mut declared = t4::new_row(
        dylan_family(),
        None,
        "Declared rent",
        Decimal::from(2150),
        "USD",
        on(0, 23),
        clock.now,
    );
    declared.expected_day_of_month = 23;
    t4::create(&db, clock, &declared, &[]).await;

    let first = occurrences(&db, declared.id)
        .await
        .into_iter()
        .next()
        .expect("a row");
    assert_eq!(first.due_on, on(0, 23), "no phantom July 23 debt");
}

#[tokio::test]
async fn suggested_series_generate_nothing() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(0, 13));
    update(&db, clock, series.id, |row| {
        row.status = RecurringStatus::Suggested
    })
    .await;
    let series = load(&db, series.id).await;

    assert_eq!(generate(&db, clock, &series).await, 0);
    assert!(occurrences(&db, series.id).await.is_empty());
}

#[tokio::test]
async fn occurrence_identity_is_the_raw_date_so_weekend_adjustment_does_not_fork_rows() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    // Sure travels to Aug 1 2026, where the 15th is a Saturday. Pick a month where that holds.
    let saturday = month_where_day_is(15, Weekday::Sat);
    let clock = clock(month_start_after(saturday, 0));

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(15),
            ..Default::default()
        },
    )
    .await;
    update(&db, clock, series.id, |row| {
        row.weekend_adjust = WeekendAdjust::Before
    })
    .await;
    let series = load(&db, series.id).await;

    // Due Friday the 14th; identity is still the 15th.
    let occurrence = occurrences(&db, series.id)
        .await
        .into_iter()
        .find(|o| o.original_due_on == saturday)
        .expect("occurrence by its raw date");
    assert_eq!(occurrence.due_on, saturday - Duration::days(1));

    assert_eq!(
        generate(&db, clock, &series).await,
        0,
        "adjusted occurrence does not re-insert"
    );
}

// #4300: detection moving a bill's due day by a day regenerates the schedule. The old cycle's row
// survives (paid or past due), and it already is this cycle, so no second occurrence may appear
// beside it.
#[tokio::test]
async fn a_due_day_shift_does_not_add_a_second_occurrence_to_a_paid_cycle() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 16));

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(6),
            ..Default::default()
        },
    )
    .await;
    let paid = occurrence_on(&db, series.id, on(2, 6)).await;
    allocate(&db, &paid, Decimal::from(5), "USD").await;

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(5),
            ..Default::default()
        },
    )
    .await;

    let dues = dues(&db, series.id).await;
    assert!(!dues.contains(&on(2, 5)));
    assert!(dues.contains(&on(3, 5)));
}

#[tokio::test]
async fn a_due_day_shift_does_not_add_a_second_occurrence_beside_an_unpaid_past_due_one() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 16));

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(6),
            ..Default::default()
        },
    )
    .await;
    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(5),
            ..Default::default()
        },
    )
    .await;

    let october: Vec<NaiveDate> = dues(&db, series.id)
        .await
        .into_iter()
        .filter(|due| *due >= on(2, 1) && *due <= month_end(2))
        .collect();
    assert_eq!(october, vec![on(2, 6)]);
}

#[tokio::test]
async fn a_later_due_day_shift_does_not_duplicate_the_cycle_either() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 16));
    // The fixture is already monthly on the 5th, so generating regenerates nothing.
    generate(&db, clock, &series).await;
    let paid = occurrence_on(&db, series.id, on(2, 5)).await;
    allocate(&db, &paid, Decimal::from(5), "USD").await;

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(6),
            ..Default::default()
        },
    )
    .await;

    let dues = dues(&db, series.id).await;
    assert!(!dues.contains(&on(2, 6)));
    assert!(dues.contains(&on(3, 6)));
}

/// A travel day in the current month whose 90-day horizon lands on the first of a month. Sure
/// picks Aug 3 for that: its horizon is Nov 1.
fn travel_day_with_horizon_on_the_first() -> NaiveDate {
    let base = on(0, 1);
    (0..31)
        .map(|offset| base + Duration::days(offset))
        .find(|day| day.month() == base.month() && (*day + Duration::days(90)).day() == 1)
        .expect("a travel day whose horizon lands on the first")
}

// Two days of one schedule a few days apart are both real occurrences: only a row the current
// schedule no longer produces stands in for a cycle.
#[tokio::test]
async fn a_semimonthly_bill_on_close_days_keeps_both_occurrences() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let first_travel = travel_day_with_horizon_on_the_first();
    let horizon = first_travel + Duration::days(90);
    let horizon_fifth = NaiveDate::from_ymd_opt(horizon.year(), horizon.month(), 5).expect("fifth");

    // On the first run the 90-day horizon ends on the 1st, so the 5th of that month is not generated yet.
    save_preset(
        &db,
        clock(first_travel),
        series.id,
        &PresetInput {
            preset: "semimonthly",
            day_of_month: Some(1),
            second_day_of_month: Some(5),
            ..Default::default()
        },
    )
    .await;
    let after_first = dues(&db, series.id).await;
    assert!(after_first.contains(&horizon));
    assert!(!after_first.contains(&horizon_fifth));

    // Five days later the horizon reaches the 5th, which is added beside the 1st.
    let second = clock(first_travel + Duration::days(5));
    generate(&db, second, &load(&db, series.id).await).await;

    let dues = dues(&db, series.id).await;
    let two_back = month_start_after(horizon, -2);
    for date in [
        two_back,
        NaiveDate::from_ymd_opt(two_back.year(), two_back.month(), 5).expect("fifth"),
        horizon,
        horizon_fifth,
    ] {
        assert!(dues.contains(&date), "{date} should be generated");
    }
    assert_eq!(
        generate(&db, second, &load(&db, series.id).await).await,
        0,
        "steady state inserts nothing"
    );
}

// A kept row stands in for one occurrence, the nearest, not for every occurrence within half a cycle:
// semimonthly days a few days apart are both within reach of it.
#[tokio::test]
async fn a_due_day_shift_on_a_close_semimonthly_bill_keeps_the_other_day() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 3));

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "semimonthly",
            day_of_month: Some(1),
            second_day_of_month: Some(5),
            ..Default::default()
        },
    )
    .await;
    let paid = occurrence_on(&db, series.id, on(2, 1)).await;
    allocate(&db, &paid, Decimal::from(5), "USD").await;
    assert!(dues(&db, series.id).await.contains(&on(2, 5)));

    save_preset(
        &db,
        clock,
        series.id,
        &PresetInput {
            preset: "semimonthly",
            day_of_month: Some(2),
            second_day_of_month: Some(5),
            ..Default::default()
        },
    )
    .await;

    let dues = dues(&db, series.id).await;
    assert!(
        !dues.contains(&on(2, 2)),
        "the kept Oct 1 row already is this occurrence"
    );
    assert!(
        dues.contains(&on(2, 5)),
        "the unchanged second day is rebuilt"
    );
    assert!(dues.contains(&on(3, 2)));
    assert!(dues.contains(&on(3, 5)));
}

// #4300 is reached by a hand edit of the due day too, and the reporter moved it twice (27, then 24,
// then 22). The second edit must not resurrect a row beside the paid cycle either, and the later
// cycles follow the latest day. `update!` of the column is the API's edit.
#[tokio::test]
async fn two_successive_due_day_edits_keep_a_paid_cycle_to_one_occurrence() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 28));

    update(&db, clock, series.id, |row| row.expected_day_of_month = 27).await;
    let paid = occurrence_on(&db, series.id, on(2, 27)).await;
    allocate(&db, &paid, Decimal::from(5), "USD").await;

    update(&db, clock, series.id, |row| row.expected_day_of_month = 24).await;
    assert_eq!(
        ids_between(&occurrences(&db, series.id).await, on(2, 1), month_end(2)),
        vec![paid.id],
        "the first edit adds no Oct 24 row beside the paid Oct 27 one"
    );
    assert!(dues(&db, series.id).await.contains(&on(3, 24)));

    update(&db, clock, series.id, |row| row.expected_day_of_month = 22).await;
    assert_eq!(
        ids_between(&occurrences(&db, series.id).await, on(2, 1), month_end(2)),
        vec![paid.id],
        "the second edit adds no Oct 22 or Oct 24 row beside the paid Oct 27 one"
    );
    let dues = dues(&db, series.id).await;
    assert!(dues.contains(&on(3, 22)));
    assert!(
        !dues.contains(&on(3, 24)),
        "the first edit's future rows are rebuilt on the new day"
    );
}

#[tokio::test]
async fn two_successive_due_day_edits_keep_an_unpaid_past_due_cycle_to_one_occurrence() {
    let db = fixture_db().await;
    let series = netflix(&db).await;
    let clock = clock(on(2, 28));

    update(&db, clock, series.id, |row| row.expected_day_of_month = 27).await;
    let past_due = occurrence_on(&db, series.id, on(2, 27)).await;

    update(&db, clock, series.id, |row| row.expected_day_of_month = 24).await;
    update(&db, clock, series.id, |row| row.expected_day_of_month = 22).await;

    assert_eq!(
        ids_between(&occurrences(&db, series.id).await, on(2, 1), month_end(2)),
        vec![past_due.id]
    );
    let dues = dues(&db, series.id).await;
    assert!(dues.contains(&on(3, 22)));
    assert!(!dues.contains(&on(3, 24)));
}
