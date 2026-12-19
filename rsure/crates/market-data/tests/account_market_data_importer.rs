//! `Account::MarketDataImporter`, ported from `test/models/account/market_data_importer_test.rb`.
//!
//! Providers are fakes (`support::FakeSecurities` records the calls). Each test imports its own
//! currency pairs: the import lock and the miss cache are process-wide.

#[path = "market_data_support/mod.rs"]
mod support;

use chrono::{Duration, NaiveDate};
use kernel::test_support::test_db;
use market_data::importer::{AccountMarketDataImporter, end_date, today};
use market_data::prices::import_windows::Window;
use market_data::prices::importer::PROVISIONAL_LOOKBACK_DAYS;
use market_data::provider::ErrorKind;
use rust_decimal_macros::dec;
use support::{
    FakeRates, FakeSecurities, SecurityCall, count, days_ago, price, providers, rate, stored_rates,
};
use uuid::Uuid;

/// One `fetch_security_prices` call for `symbol` on XNAS with the given window.
fn price_call(symbol: &str, start: NaiveDate, end: NaiveDate) -> SecurityCall {
    SecurityCall {
        method: "fetch_security_prices",
        symbol: symbol.to_string(),
        exchange_operating_mic: Some("XNAS".to_string()),
        start: Some(start),
        end: Some(end),
    }
}

/// The buffer `Security::Price::Importer` adds before the first day a security needs.
fn price_buffer() -> Duration {
    Duration::days(PROVISIONAL_LOOKBACK_DAYS)
}

async fn importer(db: &kernel::db::Db, account_id: Uuid) -> AccountMarketDataImporter {
    AccountMarketDataImporter::load(db, account_id)
        .await
        .unwrap()
        .expect("the account exists")
}

/// Sure: test/models/account/market_data_importer_test.rb: "syncs required exchange rates for a foreign-currency account"
#[tokio::test]
async fn syncs_required_exchange_rates_for_a_foreign_currency_account() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Chequing", "SEK", "Depository").await;
    let importer = importer(&db, account).await;

    // Seed a rate for the first required day, so only the next day is fetched.
    let existing_date = importer.start_date(&db).await.unwrap();
    rate(&db, "SEK", "USD", existing_date, dec!(2.0)).await;
    rate(&db, "USD", "SEK", existing_date, dec!(0.5)).await;

    let fake = FakeRates::new();
    fake.answer("SEK", "USD", vec![(existing_date, dec!(1.5))]);
    let providers = providers(Some(fake.clone()), vec![]);

    let before = stored_rates(&db, "SEK", "USD").await.len();
    importer.import_all(&db, &providers).await.unwrap();
    let after = stored_rates(&db, "SEK", "USD").await.len();

    let calls = fake.calls_for("SEK", "USD");
    assert_eq!(calls.len(), 1, "only the forward pair is fetched");
    assert_eq!(
        calls[0].start,
        existing_date + Duration::days(1) - Duration::days(5)
    );
    assert_eq!(calls[0].end, end_date());
    assert!(after > before, "the inverse USD→SEK rates are computed");
    assert!(
        stored_rates(&db, "USD", "SEK")
            .await
            .iter()
            .any(|(date, _)| *date > existing_date),
        "inverse rates are computed for the later days"
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "imports account exchange rates into the primary currency when the family currency is blank"
#[tokio::test]
async fn imports_account_exchange_rates_into_the_primary_currency_when_the_family_currency_is_blank()
 {
    let db = test_db().await;
    let family = support::family(&db, Some("")).await;
    let account = support::account(&db, family, "Chequing", "HKD", "Depository").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    importer(&db, account)
        .await
        .import_all(&db, &providers)
        .await
        .unwrap();

    assert_eq!(fake.calls_for("HKD", "USD").len(), 1);
}

/// Sure: test/models/account/market_data_importer_test.rb: "fetches foreign entry currencies against the family currency as well as the account currency"
#[tokio::test]
async fn fetches_foreign_entry_currencies_against_the_family_currency_as_well_as_the_account_currency()
 {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Chequing", "ZAR", "Depository").await;
    support::transaction(&db, account, days_ago(10), dec!(10), "GBP").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    importer(&db, account)
        .await
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();

    // GBP/ZAR comes back empty, so GBP/USD is fetched again as its first USD leg.
    assert_eq!(fake.calls_for("GBP", "ZAR").len(), 1);
    assert_eq!(fake.calls_for("GBP", "USD").len(), 2);
    assert_eq!(fake.calls_for("ZAR", "USD").len(), 1);
}

/// Sure: test/models/account/market_data_importer_test.rb: "fetches rates from security price currencies into the account currency"
#[tokio::test]
async fn fetches_rates_from_security_price_currencies_into_the_account_currency() {
    let db = test_db().await;
    let family = support::family(&db, Some("EUR")).await;
    let account = support::account(&db, family, "Brokerage", "EUR", "Investment").await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;

    // Securities are shared across families: a price older than this account's first trade must
    // not pull the exchange rate start date back.
    support::price(&db, security, days_ago(730), dec!(90), "USD").await;
    let trade_date = days_ago(10);
    support::trade(
        &db,
        account,
        security,
        trade_date,
        dec!(1),
        dec!(100),
        "EUR",
    )
    .await;
    support::price(&db, security, trade_date, dec!(110), "USD").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![FakeSecurities::new(None)]);
    importer(&db, account)
        .await
        .import_all(&db, &providers)
        .await
        .unwrap();

    let calls = fake.calls_for("USD", "EUR");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].start, trade_date - Duration::days(5));
    assert_eq!(calls[0].end, end_date());
}

/// Sure: test/models/account/market_data_importer_test.rb: "ignores price currencies that only occur before the account needs prices"
#[tokio::test]
async fn ignores_price_currencies_that_only_occur_before_the_account_needs_prices() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(&db, "SHEL", "XLON", false).await;
    let trade_date = days_ago(10);
    support::trade(
        &db,
        account,
        security,
        trade_date,
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::price(&db, security, days_ago(730), dec!(20), "GBP").await;
    support::price(&db, security, trade_date, dec!(100), "USD").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    importer(&db, account)
        .await
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();

    assert!(
        fake.calls().is_empty(),
        "no rate is needed for an account in its own currency"
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "does not fetch exchange rates for security prices in the account currency"
#[tokio::test]
async fn does_not_fetch_exchange_rates_for_security_prices_in_the_account_currency() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;
    support::trade(
        &db,
        account,
        security,
        days_ago(10),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::price(&db, security, days_ago(10), dec!(100), "USD").await;

    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);
    importer(&db, account)
        .await
        .import_exchange_rates(&db, &providers)
        .await
        .unwrap();

    assert!(fake.calls().is_empty());
}

/// Sure: test/models/account/market_data_importer_test.rb: "syncs security prices for securities traded by the account"
#[tokio::test]
async fn syncs_security_prices_for_securities_traded_by_the_account() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;
    let trade_date = days_ago(10);
    support::trade(
        &db,
        account,
        security,
        trade_date,
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;

    let fake = FakeSecurities::new(None);
    fake.answer_prices("AAPL", &[(trade_date, dec!(100))]);
    fake.answer_name("AAPL", "Apple");
    importer(&db, account)
        .await
        .import_all(&db, &providers(None, vec![fake.clone()]))
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call("AAPL", trade_date - price_buffer(), end_date())]
    );
    let stored: i64 = count(
        &db,
        &format!("SELECT count(*) FROM security_prices WHERE security_id = '{security}' AND date = '{trade_date}'"),
    )
    .await;
    assert_eq!(stored, 1);
    // A trade with no holding row is open: its window runs to today.
    let windows = importer(&db, account)
        .await
        .price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: trade_date,
            end_date: today()
        })
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "caps a sold security at its closing trade despite later zero holdings"
#[tokio::test]
async fn caps_a_sold_security_at_its_closing_trade_despite_later_zero_holdings() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let current = support::security(&db, "CURR", "XNAS", false).await;
    let historical = support::security(&db, "HIST", "XNAS", false).await;
    let trade_date = days_ago(30);
    let sold_date = days_ago(5);
    support::trade(
        &db,
        account,
        current,
        trade_date,
        dec!(10),
        dec!(100),
        "USD",
    )
    .await;
    support::trade(
        &db,
        account,
        historical,
        trade_date,
        dec!(10),
        dec!(100),
        "USD",
    )
    .await;
    support::trade(
        &db,
        account,
        historical,
        sold_date,
        dec!(-10),
        dec!(110),
        "USD",
    )
    .await;

    support::holding(&db, account, current, today(), dec!(10), dec!(110), "USD").await;
    support::holding(
        &db,
        account,
        historical,
        days_ago(10),
        dec!(10),
        dec!(105),
        "USD",
    )
    .await;
    support::holding(&db, account, historical, sold_date, dec!(0), dec!(0), "USD").await;
    support::holding(&db, account, historical, today(), dec!(0), dec!(0), "USD").await;

    let windows = importer(&db, account)
        .await
        .price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&current),
        Some(&Window {
            start_date: trade_date,
            end_date: today()
        })
    );
    assert_eq!(
        windows.get(&historical),
        Some(&Window {
            start_date: trade_date,
            end_date: sold_date
        })
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "a closed account stays quiet after another account extends the shared prices"
///
/// The closed account's window ends at the sale. The shared prices already cover it, so no price
/// is fetched for it.
#[tokio::test]
async fn a_closed_account_stays_quiet_after_another_account_extends_the_shared_prices() {
    let db = test_db().await;
    let security = support::security(&db, "SHARED", "XNAS", false).await;
    let closed_family = support::family(&db, Some("USD")).await;
    let closed = support::account(&db, closed_family, "Sold", "USD", "Investment").await;
    let open_family = support::family(&db, Some("USD")).await;
    let open = support::account(&db, open_family, "Held", "USD", "Investment").await;
    let buy_date = days_ago(30);
    let sold_date = days_ago(5);
    support::trade(&db, closed, security, buy_date, dec!(10), dec!(100), "USD").await;
    support::trade(
        &db,
        closed,
        security,
        sold_date,
        dec!(-10),
        dec!(110),
        "USD",
    )
    .await;
    support::holding(
        &db,
        closed,
        security,
        sold_date - Duration::days(1),
        dec!(10),
        dec!(105),
        "USD",
    )
    .await;
    support::holding(&db, closed, security, today(), dec!(0), dec!(0), "USD").await;
    support::holding(&db, open, security, today(), dec!(1), dec!(120), "USD").await;

    // The open account's last sync carried the shared prices past the sale, up to yesterday.
    // Today's price is still missing: only the open account needs it.
    let mut date = buy_date - price_buffer();
    while date < today() {
        price(&db, security, date, dec!(100), "USD").await;
        date += Duration::days(1);
    }

    let fake = FakeSecurities::new(None);
    fake.answer_name("SHARED", "Shared");
    importer(&db, closed)
        .await
        .import_all(&db, &providers(None, vec![fake.clone()]))
        .await
        .unwrap();
    assert!(fake.price_calls().is_empty());

    let windows = importer(&db, closed)
        .await
        .price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: buy_date,
            end_date: sold_date
        })
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "fetches prices through today when a sold security is repurchased before holdings are rematerialized"
#[tokio::test]
async fn fetches_prices_through_today_when_a_sold_security_is_repurchased_before_holdings_are_rematerialized()
 {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(&db, "AAPL", "XNAS", false).await;
    let original_buy = days_ago(60);
    support::trade(
        &db,
        account,
        security,
        original_buy,
        dec!(10),
        dec!(100),
        "USD",
    )
    .await;
    support::trade(
        &db,
        account,
        security,
        days_ago(30),
        dec!(-10),
        dec!(120),
        "USD",
    )
    .await;
    // Stale holdings say the position is closed; the repurchase below is newer than them.
    support::holding(
        &db,
        account,
        security,
        days_ago(30),
        dec!(0),
        dec!(0),
        "USD",
    )
    .await;
    support::holding(&db, account, security, today(), dec!(0), dec!(0), "USD").await;
    support::trade(
        &db,
        account,
        security,
        days_ago(2),
        dec!(5),
        dec!(130),
        "USD",
    )
    .await;

    let windows = importer(&db, account)
        .await
        .price_windows(&db)
        .await
        .unwrap();
    assert_eq!(
        windows.get(&security),
        Some(&Window {
            start_date: original_buy,
            end_date: today()
        })
    );

    let fake = FakeSecurities::new(None);
    fake.answer_name("AAPL", "Apple");
    importer(&db, account)
        .await
        .import_all(&db, &providers(None, vec![fake.clone()]))
        .await
        .unwrap();
    assert_eq!(
        fake.price_calls(),
        vec![price_call("AAPL", original_buy - price_buffer(), today())]
    );
}

/// Sure: test/models/account/market_data_importer_test.rb: "skips price fetching for offline securities"
///
/// Both securities have windows, the offline one included: windows do not depend on `offline`.
/// Only the online one is fetched.
#[tokio::test]
async fn skips_price_fetching_for_offline_securities() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let online = support::security(&db, "ONLN", "XNAS", false).await;
    let offline = support::security(&db, "OFF", "XNAS", true).await;
    let trade_date = days_ago(10);
    support::trade(&db, account, online, trade_date, dec!(1), dec!(100), "USD").await;
    support::trade(&db, account, offline, trade_date, dec!(1), dec!(100), "USD").await;

    let fake = FakeSecurities::new(None);
    fake.answer_prices("ONLN", &[(trade_date, dec!(100))]);
    fake.answer_prices("OFF", &[(trade_date, dec!(100))]);
    fake.answer_name("ONLN", "Online");
    fake.answer_name("OFF", "Offline");
    importer(&db, account)
        .await
        .import_all(&db, &providers(None, vec![fake.clone()]))
        .await
        .unwrap();

    let calls = fake.price_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].symbol, "ONLN");

    let windows = importer(&db, account)
        .await
        .price_windows(&db)
        .await
        .unwrap();
    assert!(windows.contains_key(&online));
    assert!(windows.contains_key(&offline));
}

/// Sure: test/models/account/market_data_importer_test.rb: "handles provider error response gracefully for security prices"
///
/// The import completes without raising, the provider is asked for the window once, and a
/// provider error leaves no price rows.
#[tokio::test]
async fn handles_provider_error_response_gracefully_for_security_prices() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(&db, "INVALID", "XNAS", false).await;
    let trade_date = days_ago(10);
    support::trade(
        &db,
        account,
        security,
        trade_date,
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;

    let fake = FakeSecurities::new(None);
    fake.fail_prices("INVALID", ErrorKind::NotFound, "Invalid symbol");
    fake.answer_name("INVALID", "Invalid Co");
    importer(&db, account)
        .await
        .import_all(&db, &providers(None, vec![fake.clone()]))
        .await
        .unwrap();

    assert_eq!(
        fake.price_calls(),
        vec![price_call(
            "INVALID",
            trade_date - price_buffer(),
            end_date()
        )]
    );
    let rows: i64 = count(&db, "SELECT count(*) FROM security_prices").await;
    assert_eq!(rows, 0);
}

/// Sure: test/models/account/market_data_importer_test.rb: "handles provider error response gracefully for exchange rates"
#[tokio::test]
async fn handles_provider_error_response_gracefully_for_exchange_rates() {
    let db = test_db().await;
    let family = support::family(&db, Some("USD")).await;
    let account = support::account(&db, family, "Chequing", "THB", "Depository").await;
    let importer = importer(&db, account).await;

    let existing_date = importer.start_date(&db).await.unwrap();
    rate(&db, "THB", "USD", existing_date, dec!(2.0)).await;
    rate(&db, "USD", "THB", existing_date, dec!(0.5)).await;

    let fake = FakeRates::new();
    fake.fail("THB", "USD", ErrorKind::RateLimit);
    let providers = providers(Some(fake.clone()), vec![]);

    let before =
        stored_rates(&db, "THB", "USD").await.len() + stored_rates(&db, "USD", "THB").await.len();
    importer.import_all(&db, &providers).await.unwrap();
    let after =
        stored_rates(&db, "THB", "USD").await.len() + stored_rates(&db, "USD", "THB").await.len();

    let calls = fake.calls_for("THB", "USD");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].start,
        existing_date + Duration::days(1) - Duration::days(5)
    );
    assert_eq!(before, after, "no rate is stored from a failed fetch");
}
