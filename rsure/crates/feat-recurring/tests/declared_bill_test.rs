//! Port of Sure's `test/models/recurring_transaction/declared_bill_test.rb`.

mod common;
#[path = "common/t4.rs"]
mod t4;

use chrono::Duration;
use feat_recurring::engine::declared_bill::{BillAttrs, BillError, DeclaredBill, build, save};
use kernel::models::Family;
use rust_decimal::Decimal;

use common::{dylan_family, fixture_db, label, today};
use t4::clock;

/// Sure's `build_bill`: a monthly "Trash Pickup" from the depository account, first due in ten days.
fn attrs(amount: &str, currency: Option<&str>) -> BillAttrs {
    BillAttrs {
        name: Some("Trash Pickup".to_string()),
        amount: Some(amount.to_string()),
        account_id: Some(label("depository").to_string()),
        first_due_on: Some(
            (today() + Duration::days(10))
                .format("%Y-%m-%d")
                .to_string(),
        ),
        frequency_preset: Some("monthly".to_string()),
        currency: currency.map(str::to_string),
        ..Default::default()
    }
}

async fn family(db: &kernel::db::Db) -> Family {
    sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(dylan_family())
        .fetch_one(db)
        .await
        .expect("family fixture")
}

async fn build_bill(db: &kernel::db::Db, amount: &str, currency: Option<&str>) -> DeclaredBill {
    build(
        db,
        &family(db).await,
        &attrs(amount, currency),
        clock(today()),
    )
    .await
    .expect("build")
}

async fn depository_currency(db: &kernel::db::Db) -> String {
    sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
        .bind(label("depository"))
        .fetch_one(db)
        .await
        .expect("depository account")
}

#[tokio::test]
async fn an_unparseable_amount_becomes_a_validation_error_not_an_exception() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "$40.00", None).await;

    assert!(!bill.is_valid());
    assert!(bill.errors.contains(&BillError::AmountInvalid));
    assert!(bill.errors.iter().any(
        |error| error.translation_key() == Some("recurring_transactions.create.amount_invalid")
    ));
}

#[tokio::test]
async fn a_plain_numeric_amount_still_builds() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "40.00", None).await;

    assert!(bill.is_valid(), "{:?}", bill.errors);
    assert_eq!(bill.row.amount, Decimal::from(40));
}

#[tokio::test]
async fn a_non_finite_amount_becomes_a_validation_error_not_a_saved_bill() {
    let db = fixture_db().await;
    for value in ["Infinity", "-Infinity", "NaN"] {
        let bill = build_bill(&db, value, None).await;

        assert!(!bill.is_valid(), "{value} must not build a valid bill");
        assert!(bill.errors.contains(&BillError::AmountInvalid), "{value}");
    }
}

// The form offers the currency next to the amount, like a transaction's: a USD subscription charged
// to a EUR card is a USD bill.
#[tokio::test]
async fn a_picked_currency_wins_over_the_accounts() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "40", Some("EUR")).await;

    assert!(bill.is_valid(), "{:?}", bill.errors);
    assert_eq!(bill.row.currency, "EUR");
    assert_eq!(depository_currency(&db).await, "USD");
}

#[tokio::test]
async fn without_a_picked_currency_the_bill_takes_its_accounts() {
    let db = fixture_db().await;
    let account_currency = depository_currency(&db).await;

    assert_eq!(
        build_bill(&db, "40", None).await.row.currency,
        account_currency
    );
    assert_eq!(
        build_bill(&db, "40", Some("")).await.row.currency,
        account_currency
    );
}

#[tokio::test]
async fn a_currency_the_app_doesnt_know_is_ignored_not_saved() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "40", Some("XYZ")).await;

    assert!(bill.is_valid(), "{:?}", bill.errors);
    assert_eq!(bill.row.currency, depository_currency(&db).await);
}

// The column keeps four decimal places. A finer amount would be rounded on save, and one this small
// to zero: a bill whose cycles can never close.
#[tokio::test]
async fn an_amount_finer_than_the_column_keeps_is_refused_not_rounded() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "0.00000001", Some("BTC")).await;

    assert!(bill.errors.contains(&BillError::AmountTooPrecise));
    assert!(
        bill.errors.iter().any(|error| error.translation_key()
            == Some("recurring_transactions.create.amount_too_precise"))
    );
    assert!(build_bill(&db, "12.3456", Some("BTC")).await.is_valid());
}

// The assistant sends JSON numbers, so 15.99 + 1 arrives as 16.990000000000002. That is noise past
// any currency's places, not a precision the user meant, and it saves as 16.99.
#[tokio::test]
async fn float_noise_past_every_currencys_places_is_rounded_not_refused() {
    let db = fixture_db().await;
    let bill = build_bill(&db, "16.990000000000002", None).await;

    assert!(bill.is_valid(), "{:?}", bill.errors);
    assert_eq!(
        bill.row.amount,
        "16.99".parse::<Decimal>().expect("decimal")
    );
}

#[tokio::test]
async fn the_same_identity_at_the_same_amount_reports_a_duplicate_instead_of_raising() {
    let db = fixture_db().await;
    let clock = clock(today());

    // The amount is stamped into dedup_scope before the first insert, so the very first identical
    // duplicate collides and must surface as a validation error rather than an escaping error.
    let mut first = build_bill(&db, "40", None).await;
    assert!(save(&db, &mut first, clock).await.expect("save"));

    let mut duplicate = build_bill(&db, "40", None).await;
    assert!(
        !save(&db, &mut duplicate, clock)
            .await
            .expect("duplicate is not a database error")
    );
    assert!(duplicate.errors.contains(&BillError::AlreadyExists));
    assert!(duplicate.errors.iter().any(
        |error| error.translation_key() == Some("recurring_transactions.create.already_exists")
    ));

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1 AND name = 'Trash Pickup'",
    )
    .bind(dylan_family())
    .fetch_one(&*db)
    .await
    .expect("count");
    assert_eq!(count, 1);
}

#[tokio::test]
async fn the_same_identity_at_a_different_amount_forks_on_the_amount() {
    let db = fixture_db().await;
    let clock = clock(today());

    let mut first = build_bill(&db, "40", None).await;
    assert!(save(&db, &mut first, clock).await.expect("save"));

    // A second tier from the same biller is a legitimate second series.
    let mut other_tier = build_bill(&db, "65", None).await;
    assert!(
        save(&db, &mut other_tier, clock).await.expect("save"),
        "a second tier from the same biller is a legitimate second series"
    );
}
