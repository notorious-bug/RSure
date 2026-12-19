//! The `RecurringTransaction.identify_patterns_for!` tests of Sure's
//! `test/models/recurring_transaction_test.rb`, run through the identifier. Test names follow the
//! Ruby ones; the other half of that file is in `recurring_transaction_test.rs`.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use chrono::Duration;
use common::label;
use feat_recurring::engine::series;
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t7::{
    Series, account, beginning_of_month_ago, charge, family_series, family_series_count, fixture,
    food_and_drink, identifier, months_ago, reload, series as make_series, start,
};
use uuid::Uuid;

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

/// Three charges, on the current and the two previous months, `offset` days after the month began.
async fn monthly_charges(
    db: &kernel::db::Db,
    account: Uuid,
    offset: i64,
    amount: &str,
    name: &str,
    merchant: Option<Uuid>,
    category: Option<Uuid>,
) {
    for months in 0..3u32 {
        charge(
            db,
            account,
            beginning_of_month_ago(months) + Duration::days(offset),
            dec(amount),
            name,
            merchant,
            category,
        )
        .await;
    }
}

async fn identify(db: &kernel::db::Db) {
    identifier(db)
        .identify_recurring_patterns()
        .await
        .expect("identify");
}

#[tokio::test]
async fn identify_patterns_for_creates_recurring_transactions_for_patterns_with_3_plus_occurrences()
{
    let db = start().await;
    let netflix = fixture("netflix");
    monthly_charges(
        &db,
        account(),
        5,
        "15.99",
        "Netflix Subscription",
        Some(netflix),
        Some(food_and_drink()),
    )
    .await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 1);
    let recurring = family_series(&db).await.pop().expect("series");
    assert_eq!(recurring.merchant_id, Some(netflix));
    assert_eq!(recurring.account_id, Some(account()));
    assert_eq!(recurring.amount, dec("15.99"));
    assert_eq!(recurring.currency, "USD");
    assert_eq!(recurring.status, RecurringStatus::Suggested);
    assert_eq!(recurring.occurrence_count, 3);
}

#[tokio::test]
async fn identify_patterns_for_does_not_create_recurring_transaction_for_less_than_3_occurrences() {
    let db = start().await;
    for months in 1..3u32 {
        charge(
            &db,
            account(),
            beginning_of_month_ago(months) + Duration::days(5),
            dec("15.99"),
            "Netflix Subscription",
            Some(fixture("netflix")),
            Some(food_and_drink()),
        )
        .await;
    }

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 0);
}

#[tokio::test]
async fn identify_patterns_for_preserves_sign_for_income_transactions() {
    let db = start().await;
    let netflix = fixture("netflix");
    monthly_charges(
        &db,
        account(),
        15,
        "-1000.00",
        "Monthly Salary",
        Some(netflix),
        Some(label("income")),
    )
    .await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 1);
    let recurring = family_series(&db).await.pop().expect("series");
    assert_eq!(recurring.merchant_id, Some(netflix));
    assert_eq!(recurring.account_id, Some(account()));
    assert_eq!(recurring.amount, dec("-1000.00"));
    assert!(recurring.amount.is_sign_negative());
    assert_eq!(recurring.status, RecurringStatus::Suggested);
}

#[tokio::test]
async fn identify_patterns_for_creates_name_based_recurring_transactions_for_transactions_without_merchants()
 {
    let db = start().await;
    monthly_charges(
        &db,
        account(),
        10,
        "25.00",
        "Local Coffee Shop",
        None,
        Some(food_and_drink()),
    )
    .await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 1);
    let recurring = family_series(&db).await.pop().expect("series");
    assert_eq!(recurring.merchant_id, None);
    assert_eq!(recurring.account_id, Some(account()));
    assert_eq!(recurring.name.as_deref(), Some("Local Coffee Shop"));
    assert_eq!(recurring.amount, dec("25.00"));
    assert_eq!(recurring.status, RecurringStatus::Suggested);
    assert_eq!(recurring.occurrence_count, 3);
}

#[tokio::test]
async fn identify_patterns_for_creates_separate_patterns_for_same_merchant_but_different_names() {
    let db = start().await;
    let netflix = fixture("netflix");
    monthly_charges(
        &db,
        account(),
        5,
        "15.99",
        "Netflix Standard",
        Some(netflix),
        Some(food_and_drink()),
    )
    .await;
    monthly_charges(
        &db,
        account(),
        10,
        "19.99",
        "Netflix Premium",
        Some(netflix),
        Some(food_and_drink()),
    )
    .await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 2);
}

#[tokio::test]
async fn both_merchant_based_and_name_based_patterns_can_coexist() {
    let db = start().await;
    let netflix = fixture("netflix");
    monthly_charges(
        &db,
        account(),
        5,
        "15.99",
        "Netflix Subscription",
        Some(netflix),
        Some(food_and_drink()),
    )
    .await;
    monthly_charges(
        &db,
        account(),
        1,
        "1200.00",
        "Monthly Rent",
        None,
        Some(label("one")),
    )
    .await;

    identify(&db).await;

    let all = family_series(&db).await;
    assert_eq!(all.len(), 2);
    let merchant_based = all
        .iter()
        .find(|s| s.merchant_id.is_some())
        .expect("merchant");
    assert_eq!(merchant_based.merchant_id, Some(netflix));
    assert!(all.iter().any(|s| s.merchant_id.is_none()));
}

#[tokio::test]
async fn identify_patterns_for_updates_variance_for_manual_recurring_transactions() {
    let db = start().await;
    let netflix = fixture("netflix");
    let manual = make_series(
        &db,
        Series::new("", dec("50.00"), 15)
            .merchant(netflix)
            .manual()
            .last(months_ago(3))
            .next(months_ago(0) + Duration::days(30))
            .count(1),
    )
    .await;
    for (index, amount) in ["45.00", "55.00", "60.00"].into_iter().enumerate() {
        charge(
            &db,
            account(),
            beginning_of_month_ago(3 - index as u32) + Duration::days(14),
            dec(amount),
            "Test Transaction",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }
    let before = family_series_count(&db).await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, before);
    let manual = reload(&db, manual.id).await;
    assert!(manual.manual);
    assert_eq!(manual.expected_amount_min, Some(dec("45.00")));
    assert_eq!(manual.expected_amount_max, Some(dec("60.00")));
    let average = manual.expected_amount_avg.expect("average");
    assert!((average - dec("53.33")).abs() <= dec("0.01"), "{average}");
    assert!(manual.occurrence_count > 1);
}

#[tokio::test]
async fn identify_patterns_for_does_not_re_blend_a_distinct_charge_type_into_an_existing_manual_recurring_transaction()
 {
    let db = start().await;
    let netflix = fixture("netflix");
    let manual = make_series(
        &db,
        Series::new("", dec("3.00"), 15)
            .merchant(netflix)
            .manual()
            .last(months_ago(3))
            .next(months_ago(0) + Duration::days(30))
            .count(1),
    )
    .await;
    sqlx::query(
        "UPDATE recurring_transactions SET expected_amount_min = 3, expected_amount_max = 3,
             expected_amount_avg = 3 WHERE id = $1",
    )
    .bind(manual.id)
    .execute(&*db)
    .await
    .expect("variance seeded");
    for amount in ["3.00", "19.68"] {
        charge(
            &db,
            account(),
            beginning_of_month_ago(1) + Duration::days(14),
            dec(amount),
            "Test Transaction",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }
    let before = family_series_count(&db).await;

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, before);
    let manual = reload(&db, manual.id).await;
    assert_eq!(manual.expected_amount_min, Some(dec("3.00")));
    assert_eq!(manual.expected_amount_max, Some(dec("3.00")));
    assert_eq!(manual.expected_amount_avg, Some(dec("3.00")));
}

#[tokio::test]
async fn identifier_creates_per_account_patterns_for_same_merchant_on_different_accounts() {
    let db = start().await;
    let netflix = fixture("netflix");
    let account_a = label("depository");
    let account_b = label("credit_card");
    for account in [account_a, account_b] {
        monthly_charges(
            &db,
            account,
            5,
            "15.99",
            "Netflix Subscription",
            Some(netflix),
            Some(food_and_drink()),
        )
        .await;
    }

    identify(&db).await;

    let all = family_series(&db).await;
    assert_eq!(all.len(), 2);
    let on = |account| {
        all.iter().find(|s| {
            s.account_id == Some(account)
                && s.merchant_id == Some(netflix)
                && s.amount == dec("15.99")
        })
    };
    let (a, b) = (
        on(account_a).expect("account a"),
        on(account_b).expect("account b"),
    );
    assert_ne!(a.id, b.id);
}

#[tokio::test]
async fn identifier_skips_transfer_kind_transactions() {
    let db = start().await;
    for months in 0..3u32 {
        let entry = charge(
            &db,
            account(),
            beginning_of_month_ago(months) + Duration::days(5),
            dec("50.00"),
            "Recurring transfer half",
            Some(fixture("netflix")),
            None,
        )
        .await;
        t5::set_transaction_kind(&db, &entry, "funds_movement").await;
    }

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 0);
}

#[tokio::test]
async fn identifier_creates_a_pattern_from_expense_halves_while_ignoring_co_resident_transfer_halves()
 {
    let db = start().await;
    let netflix = fixture("netflix");
    for months in 0..3u32 {
        let date = beginning_of_month_ago(months) + Duration::days(5);
        charge(
            &db,
            account(),
            date,
            dec("50.00"),
            "Coffee",
            Some(netflix),
            None,
        )
        .await;
        let half = charge(
            &db,
            account(),
            date,
            dec("50.00"),
            "Half of transfer",
            Some(netflix),
            None,
        )
        .await;
        t5::set_transaction_kind(&db, &half, "funds_movement").await;
    }

    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 1);
    let recurring = family_series(&db).await.pop().expect("series");
    assert_eq!(recurring.destination_account_id, None);
}

#[tokio::test]
async fn identifier_update_manual_recurring_transactions_skips_recurring_transfers() {
    let db = start().await;
    let transfer = make_series(
        &db,
        Series::new("Transfer to CC", dec("500"), 1)
            .manual()
            .destination(label("credit_card"))
            .last(t7::days_ago(0))
            .next(months_ago(0) + Duration::days(30))
            .count(7),
    )
    .await;

    identify(&db).await;

    let transfer = reload(&db, transfer.id).await;
    assert_eq!(transfer.expected_amount_min, None);
    assert_eq!(transfer.expected_amount_max, None);
    assert_eq!(transfer.expected_amount_avg, None);
    assert_eq!(transfer.occurrence_count, 7);
}

#[tokio::test]
async fn identify_patterns_for_does_not_re_suggest_a_renamed_name_matched_bill() {
    let db = start().await;
    monthly_charges(
        &db,
        account(),
        5,
        "9.99",
        "STREAMCO *CHG",
        None,
        Some(food_and_drink()),
    )
    .await;

    identify(&db).await;
    assert_eq!(family_series_count(&db).await, 1);
    let bill = family_series(&db).await.pop().expect("bill");
    assert_eq!(
        series::matcher_name(&bill).as_deref(),
        Some("STREAMCO *CHG")
    );

    sqlx::query("UPDATE recurring_transactions SET name = 'Streaming' WHERE id = $1")
        .bind(bill.id)
        .execute(&*db)
        .await
        .expect("renamed");
    identify(&db).await;

    assert_eq!(family_series_count(&db).await, 1);
    let bill = reload(&db, bill.id).await;
    assert_eq!(
        series::matcher_name(&bill).as_deref(),
        Some("STREAMCO *CHG")
    );
}

#[tokio::test]
async fn identifier_leaves_a_reference_only_manual_bills_variance_to_the_matcher() {
    let db = start().await;
    let declared = make_series(
        &db,
        Series::new("Netflix", dec("50"), 15)
            .manual()
            .last(t7::days_ago(0))
            .next(months_ago(0) + Duration::days(30))
            .count(9),
    )
    .await;
    sqlx::query(
        "UPDATE recurring_transactions
         SET matcher_hints = '{\"bank_reference\": \"NFX 123\", \"reference_only\": true}'::jsonb
         WHERE id = $1",
    )
    .bind(declared.id)
    .execute(&*db)
    .await
    .expect("reference-only bill");
    charge(
        &db,
        account(),
        t7::days_ago(0),
        dec("50"),
        "Netflix",
        None,
        None,
    )
    .await;

    identify(&db).await;

    assert_eq!(reload(&db, declared.id).await.occurrence_count, 9);
}

#[tokio::test]
async fn matching_transactions_works_with_name_based_recurring_transactions() {
    let db = start().await;
    monthly_charges(
        &db,
        account(),
        15,
        "50.00",
        "Gym Membership",
        None,
        Some(food_and_drink()),
    )
    .await;

    identify(&db).await;
    let recurring = family_series(&db).await.pop().expect("series");

    let matches = feat_recurring::engine::series_create::matching_transactions(&db, &recurring)
        .await
        .expect("matches");
    assert_eq!(matches.len(), 3);
    let ids: Vec<Uuid> = matches.iter().map(|entry| entry.id).collect();
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM entries WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(&*db)
        .await
        .expect("names");
    assert!(names.iter().all(|name| name == "Gym Membership"));
}
