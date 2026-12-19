//! `MarketDataImporter`, ported from `test/models/market_data_importer_test.rb`.
//!
//! Providers are fakes (`support::FakeRates`, `support::FakeSecurities`), which record their calls.

#[path = "market_data_support/mod.rs"]
mod support;

use chrono::Duration;
use kernel::test_support::test_db;
use market_data::importer::{
    MarketDataImporter, Mode, SNAPSHOT_DAYS, default_start_date, end_date,
};
use market_data::prices::import_windows::Window;
use market_data::prices::importer::PROVISIONAL_LOOKBACK_DAYS;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use support::{
    FakeRates, FakeSecurities, SecurityCall, count, days_ago, price, providers, rate, stored_rates,
};
use uuid::Uuid;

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

/// The buffer `Security::Price::Importer` adds before the first day a security needs.
fn price_buffer() -> Duration {
    Duration::days(PROVISIONAL_LOOKBACK_DAYS)
}

/// One `fetch_security_prices` call for `symbol` on XNAS with the given window.
fn price_call(symbol: &str, start: chrono::NaiveDate, end: chrono::NaiveDate) -> SecurityCall {
    SecurityCall {
        method: "fetch_security_prices",
        symbol: symbol.to_string(),
        exchange_operating_mic: Some("XNAS".to_string()),
        start: Some(start),
        end: Some(end),
    }
}

async fn security_id(db: &kernel::db::Db, ticker: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM securities WHERE ticker = $1")
        .bind(ticker)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn security_name(db: &kernel::db::Db, ticker: &str) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM securities WHERE ticker = $1")
        .bind(ticker)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/market_data_importer_test.rb: "syncs security prices"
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

    let fake = FakeSecurities::new(None);
    fake.answer_prices("AAPL", &[(default_start_date(), dec!(100))]);
    fake.answer_name("AAPL", "Apple");
    let providers = providers(None, vec![fake.clone()]);

    MarketDataImporter::new(Mode::Snapshot, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call(
            "AAPL",
            default_start_date() - price_buffer(),
            end_date()
        )]
    );
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT count(*) FROM security_prices WHERE security_id = '{security}' AND date = '{}'",
                default_start_date()
            )
        )
        .await,
        1
    );
    assert_eq!(security_name(&db, "AAPL").await.as_deref(), Some("Apple"));
}

/// Sure: test/models/market_data_importer_test.rb: "fetches no prices for online securities without holdings or trades"
#[tokio::test]
async fn fetches_no_prices_for_online_securities_without_holdings_or_trades() {
    let db = test_db().await;
    support::security(&db, "UNUSED", "XNAS", false).await;
    let fake = FakeSecurities::new(None);
    fake.answer_name("UNUSED", "Unused");
    let providers = providers(None, vec![fake.clone()]);

    MarketDataImporter::new(Mode::Full, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert!(fake.price_calls().is_empty());
    assert_eq!(fake.info_calls().len(), 1);
    assert_eq!(fake.info_calls()[0].symbol, "UNUSED");
    assert_eq!(
        security_name(&db, "UNUSED").await.as_deref(),
        Some("Unused")
    );
    let windows = MarketDataImporter::new(Mode::Full, false)
        .required_security_price_windows(&db)
        .await
        .unwrap();
    assert!(!windows.contains_key(&security_id(&db, "UNUSED").await));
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

    let fake = FakeSecurities::new(None);
    fake.answer_name("HIST", "Historic");
    let providers = providers(None, vec![fake.clone()]);
    MarketDataImporter::new(Mode::Full, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call("HIST", buy_date - price_buffer(), sell_date)]
    );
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
    let mut date = buy_date;
    while date <= sell_date {
        price(&db, security, date, dec!(100), "USD").await;
        date += Duration::days(1);
    }

    let fake = FakeSecurities::new(None);
    fake.answer_name("CLOSED", "Closed");
    let providers = providers(None, vec![fake.clone()]);
    for _ in 0..2 {
        MarketDataImporter::new(Mode::Full, false)
            .import_security_prices(&db, &providers)
            .await
            .unwrap();
    }

    assert!(fake.price_calls().is_empty());
}

/// Sure: test/models/market_data_importer_test.rb: "snapshot cache clearing skips a position closed before the snapshot"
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

    let fake = FakeSecurities::new(None);
    fake.answer_name("OLD", "Old");
    let providers = providers(None, vec![fake.clone()]);
    MarketDataImporter::new(Mode::Snapshot, true)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert!(fake.price_calls().is_empty());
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

    let fake = FakeSecurities::new(None);
    fake.answer_name("SHARED", "Shared");
    let providers = providers(None, vec![fake.clone()]);
    MarketDataImporter::new(Mode::Full, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call("SHARED", first_buy - price_buffer(), end_date())]
    );
}

/// Sure: test/models/market_data_importer_test.rb: "imports security prices under the keyless fallback"
///
/// Only the configured keyless provider is given, so it stands in for the unconfigured one.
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

    let fake = FakeSecurities::new(None);
    fake.answer_prices("AAPL", &[(default_start_date(), dec!(100))]);
    fake.answer_name("AAPL", "Apple");
    let providers = providers(None, vec![fake.clone()]);
    MarketDataImporter::new(Mode::Snapshot, false)
        .import_security_prices(&db, &providers)
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call(
            "AAPL",
            default_start_date() - price_buffer(),
            end_date()
        )]
    );
    let stored: Vec<(chrono::NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, price FROM security_prices WHERE security_id = $1 ORDER BY date",
    )
    .bind(security)
    .fetch_all(&*db)
    .await
    .unwrap();
    // The provider priced the first day; the importer carries it forward over the rest of the range.
    assert_eq!(stored.first(), Some(&(default_start_date(), dec!(100))));
    assert_eq!(stored.last().map(|(date, _)| *date), Some(end_date()));
}
