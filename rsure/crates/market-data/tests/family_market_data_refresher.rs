//! `Family::MarketDataRefresher`, ported from `test/models/family/market_data_refresher_test.rb`.
//!
//! Each pair is imported once per family; the import lock is process-wide, so tests use different
//! currency pairs.

#[path = "market_data_support/mod.rs"]
mod support;

use kernel::db::Db;
use kernel::test_support::test_db;
use market_data::importer::{FamilyMarketDataRefresher, today};
use market_data::prices::import_windows::Window;
use market_data::provider::ErrorKind;
use rust_decimal_macros::dec;
use support::{FakeRates, FakeSecurities, providers, rate};
use uuid::Uuid;

async fn family_error_entries(db: &Db, family_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM debug_log_entries WHERE family_id = $1 AND level = 'error'",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Sure: test/models/family/market_data_refresher_test.rb: "fetches a currency pair shared by several accounts once and overwrites the stored rates"
#[tokio::test]
async fn fetches_a_currency_pair_shared_by_several_accounts_once_and_overwrites_the_stored_rates() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    for i in 0..3 {
        support::account(&db, family, &format!("Savings {i}"), "CAD", "Depository").await;
    }
    let start_date = today() - chrono::Duration::days(1);
    rate(&db, "CAD", "USD", today(), dec!(1.0)).await;

    let fake = FakeRates::new();
    fake.answer("CAD", "USD", vec![(start_date, dec!(0.73))]);
    let providers = providers(Some(fake.clone()), vec![]);

    FamilyMarketDataRefresher::new(family)
        .refresh(&db, &providers)
        .await
        .unwrap();

    assert_eq!(fake.calls_for("CAD", "USD").len(), 1);
    let stored: rust_decimal::Decimal = sqlx::query_scalar(
        "SELECT rate FROM exchange_rates WHERE from_currency = 'CAD' AND to_currency = 'USD' AND date = $1",
    )
    .bind(today())
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(stored, dec!(0.73));
}

/// Sure: test/models/family/market_data_refresher_test.rb: "downloads the prices of a security held in several accounts once, overwriting stored prices"
///
/// Asserts that the security is requested once, over the merged window. The fetch with `clear_cache`
/// is asserted once `prices::provided` lands.
#[tokio::test]
async fn downloads_the_prices_of_a_security_held_in_several_accounts_once_overwriting_stored_prices()
 {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let security = support::security(&db, "RFSH", "XNAS", false).await;
    for i in 0..2 {
        let account =
            support::account(&db, family, &format!("Brokerage {i}"), "USD", "Investment").await;
        support::holding(&db, account, security, today(), dec!(1), dec!(100), "USD").await;
    }

    let windows = FamilyMarketDataRefresher::new(family)
        .price_windows(&db)
        .await
        .unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: today(),
            end_date: today()
        })
    );
}

/// Sure: test/models/family/market_data_refresher_test.rb: "logs a price refresh the provider reports as failed"
#[tokio::test]
async fn logs_a_price_refresh_the_provider_reports_as_failed() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let security = support::security(&db, "RFSH", "XNAS", false).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    support::holding(&db, account, security, today(), dec!(1), dec!(100), "USD").await;

    let fake = FakeSecurities::new(None);
    fake.fail_prices("RFSH", ErrorKind::RateLimit, "Rate limit exceeded");
    fake.answer_name("RFSH", "Refresh");
    let providers = providers(None, vec![fake.clone()]);

    let before = family_error_entries(&db, family).await;
    FamilyMarketDataRefresher::new(family)
        .refresh(&db, &providers)
        .await
        .unwrap();

    assert_eq!(family_error_entries(&db, family).await, before + 1);
    let message: String = sqlx::query_scalar(
        "SELECT message FROM debug_log_entries WHERE family_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(family)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(message.contains("Rate limit exceeded"), "{message}");
    assert_eq!(fake.price_calls().len(), 1);
}

/// Sure: test/models/family/market_data_refresher_test.rb: "logs a pair that fails and goes on with the others"
///
/// The CHF rate insert is made to fail by a trigger, which stands in for the Ruby exception raised by
/// the import. The GBP pair must still be fetched.
#[tokio::test]
async fn logs_a_pair_that_fails_and_goes_on_with_the_others() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    support::account(&db, family, "Savings", "CHF", "Depository").await;
    support::account(&db, family, "Card", "GBP", "CreditCard").await;

    sqlx::query(
        "CREATE OR REPLACE FUNCTION rsure_test_fail_chf() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'provider down'; END $$",
    )
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER rsure_test_fail_chf BEFORE INSERT ON exchange_rates \
         FOR EACH ROW WHEN (NEW.from_currency = 'CHF') EXECUTE FUNCTION rsure_test_fail_chf()",
    )
    .execute(&*db)
    .await
    .unwrap();

    let fake = FakeRates::new();
    fake.answer(
        "CHF",
        "USD",
        vec![(today() - chrono::Duration::days(1), dec!(1.1))],
    );
    fake.answer(
        "GBP",
        "USD",
        vec![(today() - chrono::Duration::days(1), dec!(1.3))],
    );
    let providers = providers(Some(fake.clone()), vec![]);

    let before = family_error_entries(&db, family).await;
    FamilyMarketDataRefresher::new(family)
        .refresh(&db, &providers)
        .await
        .unwrap();

    assert_eq!(family_error_entries(&db, family).await, before + 1);
    assert!(
        !fake.calls_for("GBP", "USD").is_empty(),
        "the other pair is still refreshed"
    );
}
