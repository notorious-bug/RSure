//! Port of Sure's `test/models/recurring_transaction/identifier_test.rb`, same fixtures and
//! expectations. Dates are today-relative as in Sure; each Sure `test "..."` is a `fn` with the same
//! words.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use chrono::{Datelike, Duration, NaiveDate};
use common::{label, today};
use feat_recurring::engine::frequency_preset::PresetInput;
use feat_recurring::engine::identifier::Sign;
use feat_recurring::engine::identifier::{calculate_expected_day, days_cluster_together};
use feat_recurring::engine::schedule::Schedule;
use feat_recurring::engine::series as rules;
use kernel::models::{BillType, RecurringStatus};
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use t7::{
    Series, account, beginning_of_month_ago, charge, clock_on, day_of_month_ago, family_series,
    family_series_count, fixture, food_and_drink, identifier, identifier_on, months_ago,
    name_pattern, name_pattern_entries, reload, series, series_on, start,
};
use uuid::Uuid;

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

/// The captured statements with whitespace squeezed and lower-cased, as Sure's `capture_sql_queries`
/// squishes them.
fn squished(statements: &[String]) -> Vec<String> {
    statements
        .iter()
        .map(|sql| {
            sql.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        })
        .collect()
}

/// Per-pattern lookups of a series by name: `SELECT ... FROM recurring_transactions WHERE ... name = ... LIMIT`.
fn recurring_lookups_by_name(statements: &[String]) -> Vec<String> {
    squished(statements)
        .into_iter()
        .filter(|sql| {
            sql.starts_with("select")
                && sql.contains("from recurring_transactions where")
                && sql.contains("name = ")
                && sql.contains("limit")
        })
        .collect()
}

async fn accountable_type(db: &kernel::db::Db, account_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT accountable_type FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("account exists")
}

/// The first series of the family whose name is `name`, as `@family.recurring_transactions.first`.
async fn first_named(
    db: &kernel::db::Db,
    name: &str,
) -> Option<kernel::models::RecurringTransaction> {
    family_series(db)
        .await
        .into_iter()
        .find(|row| row.name.as_deref() == Some(name))
}

#[tokio::test]
async fn investment_account_activity_is_not_offered_as_a_bill_or_an_income_source() {
    // Brokerage and retirement feeds deliver dividends, reinvestments and payroll contributions as
    // plain Transaction rows, monthly and tightly clustered -- the exact shape the detector looks for.
    let db = start().await;
    let investment = fixture("investment");
    assert_eq!(
        accountable_type(&db, investment).await.as_deref(),
        Some("Investment")
    );

    for i in 0..3 {
        let date = months_ago(i as u32 + 1);
        // A monthly dividend reinvestment: looks exactly like a subscription.
        charge(
            &db,
            investment,
            date,
            dec("7.24"),
            "REINVESTMENT FIDELITY US BOND INDEX",
            None,
            None,
        )
        .await;
        // A payroll 401k contribution: an inflow, so it reads as recurring income.
        charge(
            &db,
            investment,
            date,
            dec("-437.50"),
            "LEGAL & GENERAL S&P DC CIT",
            None,
            None,
        )
        .await;
    }

    // Crypto is excluded by the same constant. Without its own entries the test would still pass if
    // "Crypto" were dropped from the excluded types.
    let crypto = fixture("crypto");
    assert_eq!(
        accountable_type(&db, crypto).await.as_deref(),
        Some("Crypto")
    );
    for i in 0..3 {
        let date = months_ago(i as u32 + 1);
        charge(
            &db,
            crypto,
            date,
            dec("12.50"),
            "EXCHANGE TRADING FEE",
            None,
            None,
        )
        .await;
        charge(
            &db,
            crypto,
            date,
            dec("-60.00"),
            "STAKING REWARD",
            None,
            None,
        )
        .await;
    }

    let ident = identifier(&db);
    let bill_names: Vec<Option<String>> = ident
        .candidate_patterns(Sign::Outflow, 2)
        .await
        .expect("candidates")
        .into_iter()
        .map(|pattern| pattern.name)
        .collect();
    assert!(!bill_names.contains(&Some("REINVESTMENT FIDELITY US BOND INDEX".into())));
    assert!(!bill_names.contains(&Some("EXCHANGE TRADING FEE".into())));

    let income_names: Vec<Option<String>> = ident
        .income_source_candidates(90, 2)
        .await
        .expect("income candidates")
        .into_iter()
        .map(|candidate| candidate.name)
        .collect();
    assert!(!income_names.contains(&Some("LEGAL & GENERAL S&P DC CIT".into())));
    assert!(!income_names.contains(&Some("STAKING REWARD".into())));

    // And the automatic pipeline does not create series for them either.
    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);
}

#[tokio::test]
async fn candidate_patterns_offers_undeclared_recurring_shapes_and_skips_claimed_junk_and_wrong_sign_ones()
 {
    let db = start().await;
    let account = account();
    let food = Some(food_and_drink());

    // An undeclared recurring charge: two occurrences on the same day.
    for i in 0..2 {
        charge(
            &db,
            account,
            months_ago(i as u32 + 1),
            dec("45.00"),
            "City Water",
            None,
            food,
        )
        .await;
    }
    // A recurring deposit: inflow, so an income candidate only.
    for i in 0..2 {
        charge(
            &db,
            account,
            months_ago(i as u32 + 1),
            dec("-1840.00"),
            "ACME PAYROLL",
            None,
            food,
        )
        .await;
    }
    // A penny sweep recurs but is never worth offering.
    for i in 0..2 {
        charge(
            &db,
            account,
            months_ago(i as u32 + 1),
            dec("0.01"),
            "To Car Vault",
            None,
            food,
        )
        .await;
    }
    // An already-declared charge must not be re-offered.
    for i in 0..2 {
        charge(
            &db,
            account,
            months_ago(i as u32 + 1),
            dec("90.00"),
            "Internet Co",
            None,
            food,
        )
        .await;
    }
    series(
        &db,
        Series::new("Internet Co", dec("90.00"), 15)
            .manual()
            .last(months_ago(1))
            .next(today() + Duration::days(30))
            .count(0)
            .status(RecurringStatus::Active),
    )
    .await;

    let ident = identifier(&db);
    let bill_names: Vec<Option<String>> = ident
        .candidate_patterns(Sign::Outflow, 2)
        .await
        .expect("candidates")
        .into_iter()
        .map(|pattern| pattern.name)
        .collect();
    let income_names: Vec<Option<String>> = ident
        .candidate_patterns(Sign::Inflow, 2)
        .await
        .expect("candidates")
        .into_iter()
        .map(|pattern| pattern.name)
        .collect();

    assert!(bill_names.contains(&Some("City Water".into())));
    assert!(
        !bill_names.contains(&Some("ACME PAYROLL".into())),
        "inflows are not bill candidates"
    );
    assert!(
        !bill_names.contains(&Some("To Car Vault".into())),
        "sub-dollar patterns are junk"
    );
    assert!(
        !bill_names.contains(&Some("Internet Co".into())),
        "declared series are not re-offered"
    );
    assert_eq!(income_names, vec![Some("ACME PAYROLL".to_owned())]);
}

#[tokio::test]
async fn income_source_candidates_surfaces_a_variable_weekly_paycheck_the_pattern_gate_cannot_see()
{
    let db = start().await;
    let account = account();
    let food = Some(food_and_drink());

    // Weekly pay, hours-driven amounts: no amount cluster, no stable day of month.
    for (days, amount) in [
        (63, "-1199.00"),
        (56, "-1393.75"),
        (49, "-1996.81"),
        (42, "-434.95"),
        (35, "-1254.77"),
    ] {
        charge(
            &db,
            account,
            days_ago(days),
            dec(amount),
            "ACME PAYROLL",
            None,
            food,
        )
        .await;
    }
    // Interest pennies recur but are never a payday.
    for i in 0..2 {
        let date = months_ago(i as u32 + 1);
        charge(
            &db,
            account,
            end_of_month(date),
            dec("-0.31"),
            "Interest earned",
            None,
            food,
        )
        .await;
    }

    let ident = identifier(&db);
    let candidates = ident
        .income_source_candidates(90, 2)
        .await
        .expect("candidates");

    let names: Vec<Option<String>> = candidates
        .iter()
        .map(|candidate| candidate.name.clone())
        .collect();
    assert_eq!(names, vec![Some("ACME PAYROLL".to_owned())]);
    assert_eq!(candidates[0].occurrence_count, 5);

    let amount_cluster_has_all_five = ident
        .candidate_patterns(Sign::Inflow, 2)
        .await
        .expect("candidates")
        .iter()
        .any(|pattern| pattern.occurrence_count == 5);
    assert!(
        !amount_cluster_has_all_five,
        "the amount-cluster path cannot see the whole variable-pay source; the source path must"
    );
}

fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `date.end_of_month`.
fn end_of_month(date: NaiveDate) -> NaiveDate {
    let next_month_start = if date.month() == 12 {
        d(date.year() + 1, 1, 1)
    } else {
        d(date.year(), date.month() + 1, 1)
    };
    next_month_start - Duration::days(1)
}

#[tokio::test]
async fn income_source_candidates_skips_sources_already_declared_as_income_regardless_of_amount() {
    let db = start().await;
    let account = account();
    let food = Some(food_and_drink());
    for (days, amount) in [(40, "-1500.00"), (26, "-900.00"), (12, "-2100.00")] {
        charge(
            &db,
            account,
            days_ago(days),
            dec(amount),
            "ACME PAYROLL",
            None,
            food,
        )
        .await;
    }
    series(
        &db,
        Series::new("ACME PAYROLL", dec("-1800.00"), 15)
            .income()
            .manual()
            .count(0)
            .last(days_ago(12))
            .next(today() + Duration::days(2)),
    )
    .await;

    let candidates = identifier(&db)
        .income_source_candidates(90, 2)
        .await
        .expect("candidates");
    assert!(candidates.is_empty());
}

#[tokio::test]
async fn candidate_patterns_needs_only_two_consistent_occurrences_while_identify_still_needs_three()
{
    let db = start().await;
    let account = account();
    for i in 0..2 {
        charge(
            &db,
            account,
            months_ago(i as u32 + 1),
            dec("45.00"),
            "City Water",
            None,
            Some(food_and_drink()),
        )
        .await;
    }
    let mut ident = identifier(&db);
    assert_eq!(
        ident
            .candidate_patterns(Sign::Outflow, 2)
            .await
            .expect("candidates")
            .len(),
        1
    );
    assert_eq!(
        ident.identify_recurring_patterns().await.expect("identify"),
        0
    );
}

#[tokio::test]
async fn identifies_recurring_pattern_with_transactions_on_similar_days_mid_month() {
    let db = start().await;
    let account = account();
    let netflix = fixture("netflix");

    // Three transactions on days 5, 6, 7 (clearly clustered).
    for (i, day) in [5, 6, 7].into_iter().enumerate() {
        charge(
            &db,
            account,
            day_of_month_ago(i as u32, day),
            dec("15.99"),
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    let patterns_count = identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(patterns_count, 1);
    let rows = family_series(&db).await;
    assert_eq!(rows.len(), 1);

    let recurring = &rows[0];
    assert_eq!(recurring.merchant_id, Some(netflix));
    assert_eq!(recurring.amount, dec("15.99"));
    assert!(
        (recurring.expected_day_of_month - 6).abs() <= 1,
        "should be around day 6"
    );
}

#[tokio::test]
async fn identifies_recurring_pattern_with_transactions_wrapping_month_boundary() {
    let db = start().await;
    let account = account();
    let netflix = fixture("netflix");

    // Days 30, 31, 1 (wraps around the month boundary).
    let end_of_two_months_ago = end_of_month(months_ago(2));
    let dates = [
        end_of_two_months_ago - Duration::days(1),
        end_of_month(months_ago(1)),
        beginning_of_month_ago(0),
    ];
    for date in dates {
        charge(
            &db,
            account,
            date,
            dec("15.99"),
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    let patterns_count = identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(
        patterns_count, 1,
        "Should identify pattern wrapping month boundary"
    );
    let rows = family_series(&db).await;
    assert_eq!(rows.len(), 1);

    let recurring = &rows[0];
    assert_eq!(recurring.merchant_id, Some(netflix));
    assert_eq!(recurring.amount, dec("15.99"));
    assert!(
        [30, 31, 1].contains(&recurring.expected_day_of_month),
        "Expected day should be near month boundary (30, 31, or 1), not mid-month. Got: {}",
        recurring.expected_day_of_month
    );
}

#[tokio::test]
async fn identifies_recurring_pattern_with_transactions_spanning_end_and_start_of_month() {
    let db = start().await;
    let account = account();
    let netflix = fixture("netflix");

    // Days 30, 31, 1 and 2: all within the 2-day tolerance of the expected day on the circle.
    let dates = [d(2026, 5, 30), d(2026, 5, 31), d(2026, 7, 1), d(2026, 8, 2)];
    for date in dates {
        charge(
            &db,
            account,
            date,
            dec("15.99"),
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    let patterns_count = identifier_on(&db, d(2026, 8, 13))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(
        patterns_count, 1,
        "Should identify pattern with circular clustering at month boundary"
    );
    let rows = family_series(&db).await;
    assert_eq!(rows.len(), 1);

    let recurring = &rows[0];
    assert_eq!(recurring.merchant_id, Some(netflix));
    assert_eq!(recurring.amount, dec("15.99"));
    assert!(
        (28..=31).contains(&recurring.expected_day_of_month)
            || [1, 2].contains(&recurring.expected_day_of_month),
        "Expected day should be within cluster range (28-31 or 1-2), not mid-month. Got: {}",
        recurring.expected_day_of_month
    );
}

#[tokio::test]
async fn does_not_identify_pattern_when_days_are_not_clustered() {
    let db = start().await;
    let account = account();
    let netflix = fixture("netflix");

    // Days 1, 15, 30 (widely spread, should not cluster).
    for (i, day) in [1, 15, 30].into_iter().enumerate() {
        charge(
            &db,
            account,
            day_of_month_ago(i as u32, day),
            dec("15.99"),
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    assert_eq!(
        identifier(&db)
            .identify_recurring_patterns()
            .await
            .expect("identify"),
        0
    );
    assert_eq!(family_series_count(&db).await, 0);
}

#[tokio::test]
async fn does_not_identify_pattern_with_fewer_than_3_occurrences() {
    let db = start().await;
    let account = account();
    let netflix = fixture("netflix");

    // Only two transactions.
    for (i, day) in [5, 6].into_iter().enumerate() {
        charge(
            &db,
            account,
            day_of_month_ago(i as u32, day),
            dec("15.99"),
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    assert_eq!(
        identifier(&db)
            .identify_recurring_patterns()
            .await
            .expect("identify"),
        0
    );
    assert_eq!(family_series_count(&db).await, 0);
}

#[tokio::test]
async fn updates_existing_recurring_transaction_when_pattern_is_found_again() {
    let db = start().await;
    let account = account();
    let amazon = fixture("amazon"); // Use a different merchant to avoid fixture conflicts.

    // Initial recurring transaction.
    let existing = series(
        &db,
        Series::new("", dec("29.99"), 15)
            .merchant(amazon)
            .last(months_ago(2))
            .next(months_ago(1))
            .count(2),
    )
    .await;

    // Three new transactions on similar clustered days.
    for months in 0..3u32 {
        charge(
            &db,
            account,
            beginning_of_month_ago(months) + Duration::days(14),
            dec("29.99"),
            "Amazon Purchase",
            Some(amazon),
            Some(food_and_drink()),
        )
        .await;
    }

    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);

    let recurring = family_series(&db).await.into_iter().next().expect("series");
    assert_eq!(
        recurring.id, existing.id,
        "Should update existing recurring transaction"
    );
    assert_eq!(recurring.status, RecurringStatus::Active);
    assert!(recurring.last_occurrence_date >= months_ago(2));
}

#[tokio::test]
async fn identifies_name_patterns_without_per_pattern_recurring_transaction_lookups() {
    let db = start().await;
    let account = account();
    let names: Vec<String> = (0..4)
        .map(|index| format!("Performance Subscription {index}"))
        .collect();
    for (index, name) in names.iter().enumerate() {
        name_pattern(&db, account, name, Decimal::from(40 + index as i64), 5).await;
    }

    let (identified, queries) = capture_sql(identifier(&db).identify_recurring_patterns()).await;

    assert_eq!(identified.expect("identify"), names.len());
    let lookups = recurring_lookups_by_name(&queries);
    assert!(lookups.is_empty(), "{lookups:?}");
    let created = family_series(&db)
        .await
        .into_iter()
        .filter(|row| row.name.as_ref().is_some_and(|name| names.contains(name)))
        .count();
    assert_eq!(created, names.len());
}

#[tokio::test]
async fn claims_the_nearest_existing_series_per_amount_cluster_without_per_pattern_lookups() {
    // Two tiers under one identity: the second carries a dedup_scope discriminator, as the detector
    // stamps it.
    let db = start().await;
    let account = account();
    let name = "Tiered Performance Subscription";
    let mut tiers = Vec::new();
    for amount in [40, 55] {
        name_pattern(&db, account, name, Decimal::from(amount), 5).await;
        let dedup = if amount == 40 {
            String::new()
        } else {
            amount.to_string()
        };
        tiers.push(
            series(
                &db,
                Series::new(name, Decimal::from(amount), 5)
                    .dedup(&dedup)
                    .last(months_ago(4))
                    .next(today() + Duration::days(30)),
            )
            .await,
        );
    }

    let before = family_series_count(&db).await;
    let (identified, queries) = capture_sql(identifier(&db).identify_recurring_patterns()).await;
    identified.expect("identify");
    assert_eq!(family_series_count(&db).await, before);
    let lookups = recurring_lookups_by_name(&queries);
    assert!(lookups.is_empty(), "{lookups:?}");
    for recurring in tiers {
        assert_eq!(reload(&db, recurring.id).await.occurrence_count, 3);
    }
}

#[tokio::test]
async fn refreshes_claimed_series_without_per_series_recurrence_rule_or_account_lookups() {
    let db = start().await;
    let account = account();
    let names: Vec<String> = (0..3)
        .map(|index| format!("Claimed Performance Subscription {index}"))
        .collect();
    let mut claimed = Vec::new();
    for (index, name) in names.iter().enumerate() {
        name_pattern(&db, account, name, Decimal::from(40 + index as i64), 5).await;
        claimed.push(
            series(
                &db,
                Series::new(name, Decimal::from(40 + index as i64), 5)
                    .last(months_ago(4))
                    .next(today() + Duration::days(30)),
            )
            .await,
        );
    }

    let before = family_series_count(&db).await;
    let (identified, queries) = capture_sql(identifier(&db).identify_recurring_patterns()).await;
    identified.expect("identify");
    assert_eq!(family_series_count(&db).await, before);
    // One batched preload is fine; a query per claimed series is the N+1.
    let squished = squished(&queries);
    let rule_queries: Vec<_> = squished
        .iter()
        .filter(|sql| sql.starts_with("select") && sql.contains("from recurrence_rules"))
        .collect();
    let account_queries: Vec<_> = squished
        .iter()
        .filter(|sql| sql.starts_with("select") && sql.contains("from accounts where"))
        .collect();
    assert!(rule_queries.len() <= 1, "{rule_queries:?}");
    assert!(account_queries.len() <= 1, "{account_queries:?}");
    for recurring in claimed {
        assert_eq!(reload(&db, recurring.id).await.occurrence_count, 3);
    }
}

#[tokio::test]
async fn updates_manual_recurring_variance_without_per_recurring_entry_lookups() {
    let db = start().await;
    let account = account();
    let names: Vec<String> = (0..4)
        .map(|index| format!("Manual Performance Subscription {index}"))
        .collect();
    let mut manual = Vec::new();
    for (index, name) in names.iter().enumerate() {
        name_pattern(&db, account, name, Decimal::from(50 + index as i64), 6).await;
        manual.push(
            series(
                &db,
                Series::new(name, Decimal::from(50 + index as i64), 6)
                    .manual()
                    .last(months_ago(4))
                    .next(today() + Duration::days(30)),
            )
            .await,
        );
    }

    let before = family_series_count(&db).await;
    let (identified, queries) = capture_sql(identifier(&db).identify_recurring_patterns()).await;
    identified.expect("identify");
    assert_eq!(family_series_count(&db).await, before);
    let entry_lookups: Vec<_> = squished(&queries)
        .into_iter()
        .filter(|sql| {
            sql.starts_with("select")
                && sql.contains("from entries")
                && sql.contains("entries.name = ")
                && sql.contains("order by entries.date desc")
        })
        .collect();
    assert!(entry_lookups.is_empty(), "{entry_lookups:?}");
    for recurring in manual {
        assert_eq!(reload(&db, recurring.id).await.occurrence_count, 3);
    }
}

#[tokio::test]
async fn updates_manual_recurring_variance_across_1_to_31_month_boundary() {
    let db = start().await;
    let account = account();
    let name = "Boundary Performance Subscription";
    let recurring = series_on(
        &db,
        Series::new(name, dec("72"), 1)
            .manual()
            .count(0)
            .last(d(2026, 3, 7))
            .next(d(2026, 7, 7)),
        d(2026, 6, 7),
    )
    .await;
    charge(
        &db,
        account,
        d(2026, 5, 31),
        dec("72"),
        name,
        None,
        Some(food_and_drink()),
    )
    .await;

    let before = family_series_count(&db).await;
    identifier_on(&db, d(2026, 6, 7))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);

    let recurring = reload(&db, recurring.id).await;
    assert_eq!(recurring.occurrence_count, 1);
    assert_eq!(recurring.expected_amount_min, Some(dec("72")));
    assert_eq!(recurring.last_occurrence_date, d(2026, 5, 31));
}

#[tokio::test]
async fn updates_manual_recurring_variance_for_expected_end_of_month_in_february() {
    let db = start().await;
    let account = account();

    let name = "Non Leap Boundary Subscription";
    let recurring = series_on(
        &db,
        Series::new(name, dec("82"), 31)
            .manual()
            .count(0)
            .last(d(2025, 12, 7))
            .next(d(2026, 4, 7)),
        d(2026, 3, 7),
    )
    .await;
    charge(
        &db,
        account,
        d(2026, 2, 28),
        dec("82"),
        name,
        None,
        Some(food_and_drink()),
    )
    .await;
    identifier_on(&db, d(2026, 3, 7))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    let recurring = reload(&db, recurring.id).await;
    assert_eq!(recurring.occurrence_count, 1);
    assert_eq!(recurring.last_occurrence_date, d(2026, 2, 28));

    let name = "Leap Boundary Subscription";
    let leap = series_on(
        &db,
        Series::new(name, dec("92"), 31)
            .manual()
            .count(0)
            .last(d(2023, 12, 7))
            .next(d(2024, 4, 7)),
        d(2024, 3, 7),
    )
    .await;
    charge(
        &db,
        account,
        d(2024, 2, 29),
        dec("92"),
        name,
        None,
        Some(food_and_drink()),
    )
    .await;
    identifier_on(&db, d(2024, 3, 7))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    let leap = reload(&db, leap.id).await;
    assert_eq!(leap.occurrence_count, 1);
    assert_eq!(leap.last_occurrence_date, d(2024, 2, 29));
}

// A weekly cadence lands on a weekday, not near one day of the month, so the variance refresh must
// keep every weekly payment instead of only the ones within two days of expected_day_of_month.
#[tokio::test]
async fn updates_manual_weekly_variance_from_every_payment_on_the_series_weekday() {
    let db = start().await;
    let account = account();
    let name = "Weekly Lawn Service";
    let fridays = [
        d(2026, 5, 29),
        d(2026, 6, 5),
        d(2026, 6, 12),
        d(2026, 6, 19),
    ];
    let recurring = series_on(
        &db,
        Series::new(name, dec("40"), fridays[0].day() as i32)
            .manual()
            .count(0)
            .anchor(fridays[0])
            .last(fridays[0])
            .next(fridays[1]),
        d(2026, 6, 20),
    )
    .await;
    let clock = clock_on(d(2026, 6, 20));
    t4::save_preset(
        &db,
        clock,
        recurring.id,
        &PresetInput {
            preset: "weekly",
            day_of_month: None,
            second_day_of_month: None,
            weekday: Some(5),
            month_of_year: None,
            interval: None,
            interval_unit: None,
            once_on: None,
        },
    )
    .await;

    for date in fridays {
        charge(
            &db,
            account,
            date,
            dec("40"),
            name,
            None,
            Some(food_and_drink()),
        )
        .await;
    }

    let before = family_series_count(&db).await;
    identifier_on(&db, d(2026, 6, 20))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);

    let recurring = reload(&db, recurring.id).await;
    assert_eq!(
        recurring.occurrence_count, 4,
        "every Friday payment counts, including the ones across the month boundary"
    );
    assert_eq!(recurring.last_occurrence_date, fridays[3]);
}

// The next-due bookkeeping and the regenerated occurrences must agree: when detection observes a day
// shift, next_expected_date has to follow the new day immediately.
#[tokio::test]
async fn a_detected_day_shift_moves_next_expected_date_onto_the_new_day() {
    let db = start().await;
    let account = account();
    let name = "Shifted Gym Membership";
    let recurring = series_on(
        &db,
        Series::new(name, dec("55"), 5)
            .count(3)
            .last(d(2026, 5, 5))
            .next(d(2026, 7, 5)),
        d(2026, 6, 20),
    )
    .await;
    for date in [d(2026, 4, 12), d(2026, 5, 12), d(2026, 6, 12)] {
        charge(
            &db,
            account,
            date,
            dec("55"),
            name,
            None,
            Some(food_and_drink()),
        )
        .await;
    }

    identifier_on(&db, d(2026, 6, 20))
        .identify_recurring_patterns()
        .await
        .expect("identify");

    let recurring = reload(&db, recurring.id).await;
    assert_eq!(recurring.expected_day_of_month, 12);
    assert_eq!(
        recurring.next_expected_date.day(),
        12,
        "the persisted next due date must use the newly detected day"
    );
}

#[test]
fn circular_distance_calculates_correct_distance_for_days_near_month_boundary() {
    // Day 31 to day 1 is one day forward across the boundary.
    assert_eq!(Schedule::circular_day_distance(31, 1), 1);
    assert_eq!(Schedule::circular_day_distance(1, 31), 1);
    // Day 30 to day 2 is three steps: 30 -> 31 -> 1 -> 2.
    assert_eq!(Schedule::circular_day_distance(30, 2), 3);
    // Non-wrapping: day 15 to day 10 is five.
    assert_eq!(Schedule::circular_day_distance(15, 10), 5);
    assert_eq!(Schedule::circular_day_distance(15, 15), 0);
}

#[test]
fn days_cluster_together_returns_true_for_days_wrapping_month_boundary() {
    // Days 29, 30, 31, 1, 2 cluster on the circle.
    assert!(
        days_cluster_together(&[29, 30, 31, 1, 2]),
        "Should cluster with circular distance"
    );
}

#[test]
fn days_cluster_together_returns_true_for_consecutive_mid_month_days() {
    assert!(days_cluster_together(&[10, 11, 12, 13]));
}

#[test]
fn days_cluster_together_returns_false_for_widely_spread_days() {
    assert!(!days_cluster_together(&[1, 15, 30]));
}

#[test]
fn calculate_expected_day_centres_a_month_wrapping_cluster_on_the_wrap() {
    assert_eq!(calculate_expected_day(&[7]), 7);
    assert!([30, 31, 1].contains(&calculate_expected_day(&[30, 31, 1])));
}

#[tokio::test]
async fn scattered_days_are_not_a_recurring_pattern_whatever_their_average() {
    // Charges on the 3rd, 10th and 16th averaged out under the old std-dev gate; per-occurrence
    // consistency rejects them.
    let db = start().await;
    let account = account();
    for (months, day) in [(0u32, 3i64), (1, 10), (2, 16)] {
        charge(
            &db,
            account,
            day_of_month_ago(months, day),
            dec("30"),
            "SCATTERED CHARGES",
            None,
            Some(food_and_drink()),
        )
        .await;
    }

    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);
}

#[tokio::test]
async fn short_month_clamping_still_reads_as_the_same_day() {
    let db = start().await;
    let account = account();
    // A day-30 bill: Feb lands on the 28th, two away on the circle -- in.
    for date in [d(2026, 1, 30), d(2026, 2, 28), d(2026, 3, 30)] {
        charge(
            &db,
            account,
            date,
            dec("55"),
            "MONTH END BILL",
            None,
            Some(food_and_drink()),
        )
        .await;
    }

    let before = family_series_count(&db).await;
    identifier_on(&db, d(2026, 4, 10))
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before + 1);
}

#[tokio::test]
async fn a_price_change_within_tolerance_stays_one_series() {
    let db = start().await;
    let account = account();
    let recurring = series(
        &db,
        Series::new("Fiber Internet", dec("79.99"), 5)
            .count(3)
            .last(months_ago(4))
            .next(today() + Duration::days(30)),
    )
    .await;

    // Price crept to 81.99 (2.5%): the same obligation, so it must not fork a new row.
    name_pattern(&db, account, "Fiber Internet", dec("81.99"), 5).await;

    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);

    let recurring = reload(&db, recurring.id).await;
    assert_eq!(
        recurring.amount,
        dec("79.99"),
        "amount updates are the price-change detector's call, not detection's"
    );
    assert_eq!(recurring.expected_amount_min, Some(dec("81.99")));
    assert_eq!(recurring.expected_amount_max, Some(dec("81.99")));
}

#[tokio::test]
async fn new_detections_land_as_suggested_and_stamp_dedup_scope_when_the_identity_is_taken() {
    let db = start().await;
    let account = account();
    series(
        &db,
        Series::new("STREAMCO", dec("5.99"), 8)
            .count(3)
            .last(months_ago(4))
            .next(today() + Duration::days(30)),
    )
    .await;

    // A second, genuinely different tier: far outside tolerance of 5.99.
    name_pattern(&db, account, "STREAMCO", dec("24.99"), 21).await;

    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before + 1);

    let created = family_series(&db)
        .await
        .into_iter()
        .last()
        .expect("created series");
    assert_eq!(created.status, RecurringStatus::Suggested);
    assert_eq!(created.dedup_scope, "24.99");
    assert!(!created.manual);
}

#[tokio::test]
async fn detection_never_recreates_a_manual_bill_or_a_dismissed_one() {
    let db = start().await;
    let account = account();
    let manual = series(
        &db,
        Series::new("Declared Rent", dec("2150"), 5)
            .manual()
            .last(months_ago(2))
            .next(today() + Duration::days(30)),
    )
    .await;
    name_pattern(&db, account, "Declared Rent", dec("2150"), 5).await;

    let dismissed = series(
        &db,
        Series::new("Not A Bill", dec("12.50"), 5)
            .status(RecurringStatus::Ended)
            .last(months_ago(2))
            .next(today() + Duration::days(30))
            .count(3),
    )
    .await;
    name_pattern(&db, account, "Not A Bill", dec("12.50"), 5).await;

    let before = family_series_count(&db).await;
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    assert_eq!(family_series_count(&db).await, before);

    assert_eq!(
        reload(&db, dismissed.id).await.status,
        RecurringStatus::Ended
    );
    assert!(reload(&db, manual.id).await.manual);
}

// The category is classified once when detection creates a series. Entries categorised afterwards
// must still reach a bill that has none, without overriding one that is already set.
#[tokio::test]
async fn a_detected_series_with_no_category_takes_its_entries_category_on_a_later_run() {
    let db = start().await;
    let account = account();
    let blank = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    name_pattern(&db, account, "Pet Cover", dec("54.73"), 5).await;

    assert_eq!(blank.category_id, None);
    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(
        reload(&db, blank.id).await.category_id,
        Some(food_and_drink())
    );
}

#[tokio::test]
async fn a_detected_series_keeps_the_category_it_already_has() {
    let db = start().await;
    let account = account();
    let chosen = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5)
            .last(months_ago(2))
            .category(fixture("one")),
    )
    .await;
    name_pattern(&db, account, "Pet Cover", dec("54.73"), 5).await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    let chosen = reload(&db, chosen.id).await;
    assert_eq!(
        chosen.occurrence_count, 3,
        "detection must have claimed the series"
    );
    assert_eq!(chosen.category_id, Some(fixture("one")));
}

// The minority category sits at the newest entry of one series and the oldest of the other, so
// taking either end instead of the most common category fails one of them.
#[tokio::test]
async fn mixed_entry_categories_fill_a_blank_detected_series_with_the_most_common_one() {
    let db = start().await;
    let account = account();
    let newest_minority = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    let oldest_minority = series(
        &db,
        Series::new("Pet Cover Plus", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    let food = food_and_drink();
    let one = fixture("one");
    name_pattern_entries(
        &db,
        account,
        "Pet Cover",
        dec("54.73"),
        5,
        [Some(food), Some(one), Some(one)],
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Pet Cover Plus",
        dec("54.73"),
        5,
        [Some(one), Some(one), Some(food)],
    )
    .await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(reload(&db, newest_minority.id).await.category_id, Some(one));
    assert_eq!(reload(&db, oldest_minority.id).await.category_id, Some(one));
}

// Manual rows are skipped by the claim loop and refreshed by the manual variance pass instead, so the
// fill has to happen there too.
#[tokio::test]
async fn a_manual_series_with_no_category_takes_its_matched_entries_category() {
    let db = start().await;
    let account = account();
    let blank = series(
        &db,
        Series::new("Declared Cover", dec("54.73"), 5)
            .manual()
            .last(months_ago(2)),
    )
    .await;
    name_pattern(&db, account, "Declared Cover", dec("54.73"), 5).await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(
        reload(&db, blank.id).await.category_id,
        Some(food_and_drink())
    );
}

#[tokio::test]
async fn mixed_entry_categories_fill_a_blank_manual_series_with_the_most_common_one() {
    let db = start().await;
    let account = account();
    let newest_minority = series(
        &db,
        Series::new("Declared Cover", dec("54.73"), 5)
            .manual()
            .last(months_ago(2)),
    )
    .await;
    let oldest_minority = series(
        &db,
        Series::new("Declared Cover Plus", dec("54.73"), 5)
            .manual()
            .last(months_ago(2)),
    )
    .await;
    let food = food_and_drink();
    let one = fixture("one");
    name_pattern_entries(
        &db,
        account,
        "Declared Cover",
        dec("54.73"),
        5,
        [Some(food), Some(one), Some(one)],
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Declared Cover Plus",
        dec("54.73"),
        5,
        [Some(one), Some(one), Some(food)],
    )
    .await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(reload(&db, newest_minority.id).await.category_id, Some(one));
    assert_eq!(reload(&db, oldest_minority.id).await.category_id, Some(one));
}

#[tokio::test]
async fn a_detected_series_restricted_to_its_reference_is_not_refreshed_from_name_groups() {
    let db = start().await;
    let account = account();
    let detected = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    t4::update(&db, clock_on(today()), detected.id, |row| {
        rules::set_bank_reference(row, "PET 123");
        rules::set_reference_only(row, true);
    })
    .await;
    name_pattern(&db, account, "Pet Cover", dec("54.73"), 5).await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_ne!(
        reload(&db, detected.id).await.occurrence_count,
        3,
        "the reference-only series must not be refreshed by name"
    );
}

// No categorised entry means no category to take: the series stays blank and the run still completes.
#[tokio::test]
async fn uncategorised_entries_leave_a_blank_series_blank() {
    let db = start().await;
    let account = account();
    let detected = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    let manual = series(
        &db,
        Series::new("Declared Cover", dec("54.73"), 5)
            .manual()
            .last(months_ago(2)),
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Pet Cover",
        dec("54.73"),
        5,
        [None, None, None],
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Declared Cover",
        dec("54.73"),
        5,
        [None, None, None],
    )
    .await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(
        reload(&db, detected.id).await.occurrence_count,
        3,
        "detection must have claimed the series"
    );
    assert_eq!(
        reload(&db, manual.id).await.occurrence_count,
        3,
        "the manual pass must have matched the entries"
    );
    assert_eq!(reload(&db, detected.id).await.category_id, None);
    assert_eq!(reload(&db, manual.id).await.category_id, None);
}

#[tokio::test]
async fn a_manual_series_keeps_the_category_it_already_has() {
    let db = start().await;
    let account = account();
    let chosen = series(
        &db,
        Series::new("Declared Cover", dec("54.73"), 5)
            .manual()
            .last(months_ago(2))
            .category(fixture("one")),
    )
    .await;
    name_pattern(&db, account, "Declared Cover", dec("54.73"), 5).await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    let chosen = reload(&db, chosen.id).await;
    assert_eq!(
        chosen.occurrence_count, 3,
        "the manual pass must have matched the entries"
    );
    assert_eq!(chosen.category_id, Some(fixture("one")));
}

#[tokio::test]
#[ignore = "Sure's test hooks a method between the identifier's load and its write; the Rust identifier has no such step to interleave with, the blank-category check itself is the UPDATE ... WHERE category_id IS NULL"]
async fn a_category_chosen_while_detection_runs_is_not_overwritten() {}

#[tokio::test]
#[ignore = "Sure's test hooks matching_entries_by_manual_recurring_id to interleave a write; the Rust identifier has no such step"]
async fn a_category_chosen_while_the_manual_pass_runs_is_not_overwritten() {}

// A transaction's category_id carries no ownership check, and the fill writes with update_all, which
// skips the series' category_belongs_to_family validation. Another family's category must not reach
// a series through either pass.
#[tokio::test]
async fn another_familys_category_on_the_entries_is_not_written_to_a_blank_series() {
    let db = start().await;
    let account = account();
    let foreign = t5::create_category(&db, label("empty"), "Not Ours").await;
    let detected = series(
        &db,
        Series::new("Pet Cover", dec("54.73"), 5).last(months_ago(2)),
    )
    .await;
    let manual = series(
        &db,
        Series::new("Declared Cover", dec("54.73"), 5)
            .manual()
            .last(months_ago(2)),
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Pet Cover",
        dec("54.73"),
        5,
        [Some(foreign); 3],
    )
    .await;
    name_pattern_entries(
        &db,
        account,
        "Declared Cover",
        dec("54.73"),
        5,
        [Some(foreign); 3],
    )
    .await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    assert_eq!(
        reload(&db, detected.id).await.occurrence_count,
        3,
        "detection must have claimed the series"
    );
    assert_eq!(
        reload(&db, manual.id).await.occurrence_count,
        3,
        "the manual pass must have matched the entries"
    );
    assert_eq!(reload(&db, detected.id).await.category_id, None);
    assert_eq!(reload(&db, manual.id).await.category_id, None);
}

#[tokio::test]
async fn a_manual_income_series_is_never_given_a_category() {
    let db = start().await;
    let account = account();
    let paycheck = series(
        &db,
        Series::new("Acme Payroll", dec("-1840"), 5)
            .manual()
            .income()
            .last(months_ago(2)),
    )
    .await;
    name_pattern(&db, account, "Acme Payroll", dec("-1840"), 5).await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");

    let paycheck = reload(&db, paycheck.id).await;
    assert_eq!(
        paycheck.occurrence_count, 3,
        "the manual pass must have matched the entries"
    );
    assert_eq!(paycheck.category_id, None);
    assert_eq!(paycheck.bill_type, BillType::Income);
}

/// Sure's `detected_monthly_series`: three same-day charges inside the detection window, the smallest
/// thing the identifier turns into a monthly series.
async fn detected_monthly_series(db: &kernel::db::Db) -> kernel::models::RecurringTransaction {
    let account = account();
    let anchor = beginning_of_month_ago(0) + Duration::days(8);
    for months in 0..3u32 {
        charge(
            db,
            account,
            months_back(anchor, months),
            dec("45.00"),
            "City Water",
            None,
            Some(food_and_drink()),
        )
        .await;
    }

    identifier(db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    let found = first_named(db, "City Water")
        .await
        .expect("fixture produced a detected series");
    assert!(!found.manual, "fixture produced a manual series");
    found
}

/// `date - months.months`, clamped as Sure's date arithmetic is.
fn months_back(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(chrono::Months::new(months))
        .unwrap_or(date)
}

// `manual` is set at creation and no edit flips it, so a detected bill whose due day the user
// corrected by hand was reverted by the next sync, which also regenerated its future occurrences on
// the rejected day.
#[tokio::test]
async fn detection_leaves_a_hand_pinned_schedule_alone() {
    let db = start().await;
    let found = detected_monthly_series(&db).await;
    let clock = clock_on(today());

    t4::save_preset(
        &db,
        clock,
        found.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(20),
            second_day_of_month: None,
            weekday: None,
            month_of_year: None,
            interval: None,
            interval_unit: None,
            once_on: None,
        },
    )
    .await;
    t4::update(&db, clock, found.id, |row| {
        rules::pin_schedule(row, &t5::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());
    })
    .await;

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    let found = reload(&db, found.id).await;

    assert_eq!(
        t4::load_rules(&db, found.id).await[0].day_of_month,
        Some(20),
        "the day the user set survives the next sync"
    );
    assert_eq!(
        found.expected_day_of_month, 20,
        "and the series reports the day the user set, not the observed one"
    );
}

// Negative control: without the pin, detection still corrects the due day to the day the charges
// actually land on.
#[tokio::test]
async fn detection_still_tracks_the_observed_day_when_nothing_is_pinned() {
    let db = start().await;
    let found = detected_monthly_series(&db).await;
    let observed_day = found.expected_day_of_month;
    let clock = clock_on(today());

    t4::save_preset(
        &db,
        clock,
        found.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(20),
            second_day_of_month: None,
            weekday: None,
            month_of_year: None,
            interval: None,
            interval_unit: None,
            once_on: None,
        },
    )
    .await;
    assert_eq!(reload(&db, found.id).await.expected_day_of_month, 20);

    identifier(&db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
    let found = reload(&db, found.id).await;

    assert!(!rules::schedule_pinned(&found));
    assert_eq!(
        found.expected_day_of_month, observed_day,
        "an unpinned series is still corrected to the day its charges land on"
    );
}
