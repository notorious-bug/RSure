//! `MarketDataImporter`, ported from `test/models/market_data_importer_test.rb`.
//!
//! Providers are fakes (`support::FakeRates`, `support::FakeSecurities`). Security price tests assert
//! the windows the importer requests: the price importer itself is still a stub, so no price rows
//! or provider price calls can be asserted yet.

#[path = "market_data_support/mod.rs"]
mod support;

use chrono::Duration;
use kernel::test_support::test_db;
use market_data::importer::{
    MarketDataImporter, Mode, SNAPSHOT_DAYS, default_start_date, end_date,
};
use market_data::prices::import_windows::Window;
use rust_decimal_macros::dec;
use support::{FakeRates, FakeSecurities, days_ago, providers, rate, stored_rates};

// Each test imports its own currency pairs: the import lock and the miss cache are process-wide, so
// two tests importing one pair from the same start date would skip each other.

/// Sure: test/models/market_data_importer_test.rb: "syncs required exchange rates"
#[tokio::test]
async fn syncs_required_exchange_rates() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    support::account(&db, family, "Chequing", "CAD", "Depository").await;

    // Seed the stale rates so that only the next missing day is fetched.
    let snapshot_start = default_start_date();
    rate(&db, "CAD", "USD", snapshot_start, dec!(2.0)).await;
    rate(&db, "USD", "CAD", snapshot_start, dec!(0.5)).await;

    let fake = FakeRates::new();
    fake.answer("CAD", "USD", vec![(snapshot_start, dec!(1.5))]);
    let providers = providers(Some(fake.clone()), vec![]);

    let before =
        stored_rates(&db, "CAD", "USD").await.len() + stored_rates(&db, "USD", "CAD").await.len();
    MarketDataImporter::new(Mode::Snapshot, false)
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();
    let after =
        stored_rates(&db, "CAD", "USD").await.len() + stored_rates(&db, "USD", "CAD").await.len();

    // Only the forward pair is fetched; its inverse is computed.
    let calls = fake.calls_for("CAD", "USD");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].start,
        snapshot_start + Duration::days(1) - Duration::days(5)
    );
    assert_eq!(calls[0].end, end_date());
    assert!(
        after > before + 1,
        "forward and computed inverse rows are inserted"
    );
}

/// Sure: test/models/market_data_importer_test.rb: "syncs account exchange rates into the primary currency when the family currency is blank or NULL"
#[tokio::test]
async fn syncs_account_exchange_rates_into_the_primary_currency_when_the_family_currency_is_blank_or_null()
 {
    let db = test_db().await;
    for currency in [Some(""), None] {
        let family = support::family(&db, currency).await;
        support::account(&db, family, "Chequing", "NZD", "Depository").await;
        support::account(&db, family, "Savings", "USD", "Depository").await;
    }

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    MarketDataImporter::new(Mode::Snapshot, false)
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();

    // One NZD→USD fetch covers both families; the USD accounts need no rates.
    assert_eq!(fake.calls_for("NZD", "USD").len(), 1);
    assert!(fake.calls().iter().all(|call| call.from != "USD"));
}

/// Sure: test/models/market_data_importer_test.rb: "syncs foreign entry currencies against the family currency as well as the account currency"
#[tokio::test]
async fn syncs_foreign_entry_currencies_against_the_family_currency_as_well_as_the_account_currency()
 {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Chequing", "AUD", "Depository").await;
    support::transaction(&db, account, days_ago(10), dec!(10), "GBP").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    MarketDataImporter::new(Mode::Snapshot, false)
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();

    // GBP/AUD comes back empty, so GBP/USD is fetched again as its first USD leg.
    assert_eq!(fake.calls_for("GBP", "AUD").len(), 1);
    assert_eq!(fake.calls_for("GBP", "USD").len(), 2);
    assert_eq!(fake.calls_for("AUD", "USD").len(), 1);
}

/// Sure: test/models/market_data_importer_test.rb: "syncs security prices"
///
/// Asserts the window requested for the security; the fetch itself is asserted once `prices::provided` lands.
#[tokio::test]
async fn syncs_security_prices() {
    let db = test_db().await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    support::trade(
        &db,
        account,
        security,
        days_ago(40),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        end_date(),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;

    let windows = MarketDataImporter::new(Mode::Snapshot, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: days_ago(40),
            end_date: end_date()
        })
    );
}

/// Sure: test/models/market_data_importer_test.rb: "fetches no prices for online securities without holdings or trades"
///
/// Asserts that no window is requested for the unused security. The details call and the absence of a
/// price fetch are asserted once `prices::provided` lands.
#[tokio::test]
async fn fetches_no_prices_for_online_securities_without_holdings_or_trades() {
    let db = test_db().await;
    let security = support::security(&db, "UNUSED", "XNAS", false).await;
    let providers = providers(None, vec![FakeSecurities::new(None)]);

    MarketDataImporter::new(Mode::Full, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();
    let windows = MarketDataImporter::new(Mode::Full, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert!(!windows.contains_key(&security));
}

/// Sure: test/models/market_data_importer_test.rb: "stops the global price range at a sale despite zero holdings through today"
#[tokio::test]
async fn stops_the_global_price_range_at_a_sale_despite_zero_holdings_through_today() {
    let db = test_db().await;
    let security = support::security(&db, "HIST", "XNAS", false).await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let buy_date = days_ago(30);
    let sell_date = days_ago(5);
    support::trade(&db, account, security, buy_date, dec!(1), dec!(100), "USD").await;
    support::trade(
        &db,
        account,
        security,
        sell_date,
        dec!(-1),
        dec!(110),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        sell_date - Duration::days(1),
        dec!(1),
        dec!(105),
        "USD",
    )
    .await;
    support::holding(&db, account, security, sell_date, dec!(0), dec!(105), "USD").await;
    support::holding(
        &db,
        account,
        security,
        end_date(),
        dec!(0),
        dec!(105),
        "USD",
    )
    .await;

    let windows = MarketDataImporter::new(Mode::Full, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: buy_date,
            end_date: sell_date
        })
    );
}

/// Sure: test/models/market_data_importer_test.rb: "does not refetch a complete sold position on later daily imports"
///
/// Asserts the window of the sold position. That the prices already stored are not fetched again is the
/// price importer's behaviour, which is ported and tested with it.
#[tokio::test]
async fn does_not_refetch_a_complete_sold_position_on_later_daily_imports() {
    let db = test_db().await;
    let security = support::security(&db, "CLOSED", "XNAS", false).await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let buy_date = days_ago(12);
    let sell_date = days_ago(5);
    support::trade(&db, account, security, buy_date, dec!(1), dec!(100), "USD").await;
    support::trade(
        &db,
        account,
        security,
        sell_date,
        dec!(-1),
        dec!(110),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        sell_date - Duration::days(1),
        dec!(1),
        dec!(105),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        end_date(),
        dec!(0),
        dec!(105),
        "USD",
    )
    .await;

    let windows = MarketDataImporter::new(Mode::Full, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: buy_date,
            end_date: sell_date
        })
    );
}

/// Sure: test/models/market_data_importer_test.rb: "snapshot cache clearing skips a position closed before the snapshot"
///
/// Asserts that the closed position ends before the snapshot range, which is the condition the snapshot
/// import skips it on. The skip itself is observable through provider calls once `prices::provided` lands.
#[tokio::test]
async fn snapshot_cache_clearing_skips_a_position_closed_before_the_snapshot() {
    let db = test_db().await;
    let security = support::security(&db, "OLD", "XNAS", false).await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let sell_date = days_ago(60);
    support::trade(
        &db,
        account,
        security,
        days_ago(90),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::trade(
        &db,
        account,
        security,
        sell_date,
        dec!(-1),
        dec!(110),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        end_date(),
        dec!(0),
        dec!(110),
        "USD",
    )
    .await;

    let windows = MarketDataImporter::new(Mode::Snapshot, true)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    let window = windows.get(&security).expect("the position has a window");
    assert_eq!(window.end_date, sell_date);
    assert!(window.end_date < default_start_date());
    assert_eq!(SNAPSHOT_DAYS, 31);
}

/// Sure: test/models/market_data_importer_test.rb: "keeps a shared security current while another account holds it"
#[tokio::test]
async fn keeps_a_shared_security_current_while_another_account_holds_it() {
    let db = test_db().await;
    let security = support::security(&db, "SHARED", "XNAS", false).await;
    let first_family = support::family(&db, Some("USD")).await;
    let second_family = support::family(&db, Some("USD")).await;
    let sold = support::account(&db, first_family, "Sold", "USD", "Investment").await;
    let open = support::account(&db, second_family, "Open", "USD", "Investment").await;
    let first_buy = days_ago(40);
    support::trade(&db, sold, security, first_buy, dec!(1), dec!(100), "USD").await;
    support::trade(&db, sold, security, days_ago(5), dec!(-1), dec!(110), "USD").await;
    support::holding(&db, sold, security, end_date(), dec!(0), dec!(110), "USD").await;
    support::holding(&db, open, security, end_date(), dec!(1), dec!(120), "USD").await;

    let windows = MarketDataImporter::new(Mode::Full, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: first_buy,
            end_date: end_date()
        })
    );
}

/// Sure: test/models/market_data_importer_test.rb: "imports security prices under the keyless fallback"
///
/// Only the configured keyless provider is given; asserts the window and that the import completes.
/// The provider calls are asserted once `prices::provided` lands.
#[tokio::test]
async fn imports_security_prices_under_the_keyless_fallback() {
    let db = test_db().await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    support::trade(
        &db,
        account,
        security,
        days_ago(40),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::holding(
        &db,
        account,
        security,
        end_date(),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    let providers = providers(None, vec![FakeSecurities::new(None)]);

    MarketDataImporter::new(Mode::Snapshot, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();
    let windows = MarketDataImporter::new(Mode::Snapshot, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert!(windows.contains_key(&security));
}
