//! `Provider::YahooFinance`'s security search, dual-listing de-duplication, security type mapping
//! and security info. Ported from the Security Search section of
//! `test/models/provider/yahoo_finance_test.rb`.
//!
//! Sure stubs Yahoo with Mocha; these tests answer the same requests from [`MockServer`]. The
//! result cache is process-wide, so each test gets its own cache prefix.

mod common;

use std::time::Duration;

use common::{Canned, MockServer};
use market_data::cache;
use market_data::provider::{ErrorKind, SecurityMatch, SecurityProvider};
use market_data::providers::yahoo_finance::YahooFinance;
use market_data::providers::yahoo_finance::search::{deduplicate_dual_listings, map_security_type};
use market_data::providers::yahoo_finance::symbols::default_currency_for_exchange;
use serde_json::{Value, json};
use uuid::Uuid;

const SEARCH: &str = "/v1/finance/search";
const CHART: &str = "/v8/finance/chart/";
const COOKIE: &str = "/cookie";

/// A provider on the mock server with a cache prefix of its own, and the prefix.
fn provider(server: &MockServer) -> (YahooFinance, String) {
    let prefix = format!("yf_{}", Uuid::new_v4());
    let provider = YahooFinance::with_base_url(&server.base_url).with_cache_prefix(prefix.clone());
    (provider, prefix)
}

/// A search answer with these `quotes`.
fn search_answer(quotes: Value) -> Canned {
    Canned::json(json!({ "quotes": quotes }))
}

/// A security without the fields the dual-listing rule does not read.
fn listing(symbol: &str, name: &str, mic: &str, country: &str) -> SecurityMatch {
    SecurityMatch {
        symbol: symbol.to_string(),
        name: Some(name.to_string()),
        exchange_operating_mic: Some(mic.to_string()),
        country_code: Some(country.to_string()),
        ..Default::default()
    }
}

/// The symbols of a result, in order.
fn symbols(securities: &[SecurityMatch]) -> Vec<&str> {
    securities.iter().map(|s| s.symbol.as_str()).collect()
}

/// The MICs of a result, in order.
fn mics(securities: &[SecurityMatch]) -> Vec<Option<&str>> {
    securities
        .iter()
        .map(|s| s.exchange_operating_mic.as_deref())
        .collect()
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities handles invalid symbols"
#[tokio::test]
async fn search_securities_handles_invalid_symbols() {
    let server = MockServer::start().await;
    // Yahoo answers a query it cannot use with an error status.
    server.on(SEARCH, Canned::status(400));
    let (provider, _) = provider(&server);

    for symbol in ["", "VERYLONGSYMBOLNAME", "INVALID@SYMBOL"] {
        let error = provider
            .search_securities(symbol, None, None)
            .await
            .expect_err(symbol);
        assert_eq!(error.kind, ErrorKind::Http(400), "{symbol}");
    }
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities returns empty array for no results with short symbol"
#[tokio::test]
async fn search_securities_returns_empty_array_for_no_results_with_short_symbol() {
    let server = MockServer::start().await;
    server.on(SEARCH, search_answer(json!([])));
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("XYZ", None, None)
        .await
        .expect("an empty answer is a success");
    assert!(securities.is_empty());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities ignores cached results written with the six-member Security layout"
///
/// Sure's entry has a member count that no longer fits `Security`, which Rails reports as an error.
/// Here the entry is a value that does not decode into the cached shape, and it must be a miss.
#[tokio::test]
async fn search_securities_ignores_cached_results_written_with_the_six_member_security_layout() {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([{ "symbol": "ABC", "longname": "Abc Inc", "exchange": "NMS", "exchDisp": "NASDAQ" }])),
    );
    let (provider, prefix) = provider(&server);
    // The key of `search_securities("ABC")` with no country and no MIC.
    cache::write(
        &format!("{prefix}_search_v2_ABC__"),
        json!([["STALE", "Stale", "XNAS"]]),
        Duration::from_secs(300),
    );

    let securities = provider
        .search_securities("ABC", None, None)
        .await
        .expect("a stale entry is not an error");
    assert_eq!(symbols(&securities), ["ABC"]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities returns canonical Colombian identity for Yahoo BVC listings"
#[tokio::test]
async fn search_securities_returns_canonical_colombian_identity_for_yahoo_bvc_listings() {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([{
            "symbol": "CIBEST.CL",
            "longname": "Grupo Cibest S.A.",
            "exchange": "BVC",
            "exchDisp": "Colombia"
        }])),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("CIBEST.CL", None, None)
        .await
        .expect("a search succeeds");
    let [security] = securities.as_slice() else {
        panic!("one result, got {securities:?}");
    };
    assert_eq!(security.symbol, "CIBEST.CL");
    assert_eq!(security.exchange_operating_mic.as_deref(), Some("XBOG"));
    assert_eq!(security.country_code.as_deref(), Some("CO"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities maps Yahoo's Xetra exchange code to XETR"
#[tokio::test]
async fn search_securities_maps_yahoos_xetra_exchange_code_to_xetr() {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([
            { "symbol": "SXR8.DE", "shortname": "iShares Core S&P 500", "exchange": "GER", "exchDisp": "XETRA" },
            { "symbol": "SXR8.AS", "shortname": "iShares Core S&P 500", "exchange": "AMS", "exchDisp": "Amsterdam" }
        ])),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("SXR8", None, None)
        .await
        .expect("a search succeeds");
    let xetra = securities
        .iter()
        .find(|s| s.symbol == "SXR8.DE")
        .expect("the Xetra listing");
    assert_eq!(xetra.exchange_operating_mic.as_deref(), Some("XETR"));
    assert_eq!(xetra.country_code.as_deref(), Some("DE"));
    assert_eq!(default_currency_for_exchange("GER"), Some("EUR"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities maps Yahoo's Canadian exchange codes to their MICs"
#[tokio::test]
async fn search_securities_maps_yahoos_canadian_exchange_codes_to_their_mics() {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([
            { "symbol": "XRE.TO", "shortname": "iShares S&P/TSX Capped REIT", "exchange": "TOR", "exchDisp": "Toronto" },
            { "symbol": "BTCW.V", "shortname": "Bitcoin Well Inc.", "exchange": "VAN", "exchDisp": "CDNX" },
            { "symbol": "LOBE.CN", "shortname": "Lobe Sciences Ltd.", "exchange": "CNQ", "exchDisp": "CNQ" },
            { "symbol": "CHE-UN.NE", "shortname": "Chemtrade Logistics Income Fund", "exchange": "NEO", "exchDisp": "NEO" }
        ])),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("canada", None, None)
        .await
        .expect("a search succeeds");
    for (symbol, mic) in [
        ("XRE.TO", "XTSE"),
        ("BTCW.V", "XTSX"),
        ("LOBE.CN", "XCNQ"),
        ("CHE-UN.NE", "NEOE"),
    ] {
        let security = securities
            .iter()
            .find(|s| s.symbol == symbol)
            .unwrap_or_else(|| panic!("{symbol} is in the result"));
        assert_eq!(
            security.exchange_operating_mic.as_deref(),
            Some(mic),
            "{symbol}"
        );
        assert_eq!(security.country_code.as_deref(), Some("CA"), "{symbol}");
    }
    for code in ["TOR", "VAN", "CNQ", "NEO"] {
        assert_eq!(default_currency_for_exchange(code), Some("CAD"), "{code}");
    }
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities preserves catalog countries and display-name fallback"
#[tokio::test]
async fn search_securities_preserves_catalog_countries_and_display_name_fallback() {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([
            { "symbol": "AAPL", "shortname": "Apple", "exchange": "NMS", "exchDisp": "NASDAQ" },
            { "symbol": "SAP.F", "shortname": "SAP", "exchange": "FRA", "exchDisp": "Frankfurt" },
            { "symbol": "FALLBACK", "shortname": "Fallback", "exchange": "UNKNOWN", "exchDisp": "Frankfurt" }
        ])),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("company", None, None)
        .await
        .expect("a search succeeds");
    let country = |symbol: &str| {
        securities
            .iter()
            .find(|s| s.symbol == symbol)
            .unwrap_or_else(|| panic!("{symbol} is in the result"))
            .country_code
            .clone()
    };
    assert_eq!(country("AAPL").as_deref(), Some("US"));
    assert_eq!(country("SAP.F").as_deref(), Some("DE"));
    assert_eq!(country("FALLBACK").as_deref(), Some("DE"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities falls back to a direct chart lookup when the search index has no results"
#[tokio::test]
async fn search_securities_falls_back_to_a_direct_chart_lookup_when_the_search_index_has_no_results()
 {
    let server = MockServer::start().await;
    server.on(SEARCH, search_answer(json!([])));
    server.on(
        &format!("{CHART}VAN0111AU.AX"),
        Canned::json(json!({ "chart": { "result": [ {
            "meta": {
                "symbol": "VAN0111AU.AX",
                "exchangeName": "YHD",
                "currency": "AUD",
                "longName": "Vanguard High Growth Index"
            }
        } ] } })),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("VAN0111AU.AX", None, None)
        .await
        .expect("a search succeeds");
    let [security] = securities.as_slice() else {
        panic!("one result, got {securities:?}");
    };
    assert_eq!(security.symbol, "VAN0111AU.AX");
    assert_eq!(security.name.as_deref(), Some("Vanguard High Growth Index"));
    assert_eq!(security.currency.as_deref(), Some("AUD"));
    // "YHD" is Yahoo's generic placeholder exchange: it must not be guessed as NASDAQ.
    assert_eq!(security.exchange_operating_mic, None);
    assert_eq!(security.country_code, None);
    assert_eq!(server.requests_to(&format!("{CHART}VAN0111AU.AX")).len(), 1);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities direct chart fallback returns no results when the symbol doesn't exist"
#[tokio::test]
async fn search_securities_direct_chart_fallback_returns_no_results_when_the_symbol_doesnt_exist() {
    let server = MockServer::start().await;
    server.on(SEARCH, search_answer(json!([])));
    server.on(
        &format!("{CHART}NOTAREAL.XX"),
        Canned::json(json!({ "chart": { "result": null, "error": { "code": "Not Found" } } })),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("NOTAREAL.XX", None, None)
        .await
        .expect("a search succeeds");
    assert!(securities.is_empty());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities does not attempt a direct chart fallback for a bare (non-exchange-qualified) symbol"
#[tokio::test]
async fn search_securities_does_not_attempt_a_direct_chart_fallback_for_a_bare_non_exchange_qualified_symbol()
 {
    let server = MockServer::start().await;
    server.on(SEARCH, search_answer(json!([])));
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("XYZ", None, None)
        .await
        .expect("a search succeeds");
    assert!(securities.is_empty());
    // Neither the chart nor the cookie endpoint is asked: only the search.
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [SEARCH]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities does not attempt a direct chart fallback for multi-word queries"
#[tokio::test]
async fn search_securities_does_not_attempt_a_direct_chart_fallback_for_multi_word_queries() {
    let server = MockServer::start().await;
    server.on(SEARCH, search_answer(json!([])));
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("Vanguard High Growth Index", None, None)
        .await
        .expect("a search succeeds");
    assert!(securities.is_empty());
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [SEARCH]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "search_securities does not run the direct chart fallback when normal search already found results"
#[tokio::test]
async fn search_securities_does_not_run_the_direct_chart_fallback_when_normal_search_already_found_results()
 {
    let server = MockServer::start().await;
    server.on(
        SEARCH,
        search_answer(json!([{ "symbol": "AAPL", "shortname": "Apple", "exchange": "NMS", "exchDisp": "NASDAQ" }])),
    );
    let (provider, _) = provider(&server);

    let securities = provider
        .search_securities("AAPL", None, None)
        .await
        .expect("a search succeeds");
    assert_eq!(symbols(&securities), ["AAPL"]);
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [SEARCH]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "deduplicate_dual_listings keeps preferred exchange when both are present"
#[test]
fn deduplicate_dual_listings_keeps_preferred_exchange_when_both_are_present() {
    let nse = listing("RELIANCE.NS", "Reliance", "XNSE", "IN");
    let bse = listing("500325.BO", "Reliance", "XBOM", "IN");
    let other = listing("OTHER", "Other", "XNAS", "US");

    let result = deduplicate_dual_listings(vec![nse, bse, other]);

    assert_eq!(mics(&result)[0], Some("XNSE"));
    assert!(
        !mics(&result).contains(&Some("XBOM")),
        "the lower-ranked exchange is removed"
    );
    assert!(
        mics(&result).contains(&Some("XNAS")),
        "other exchanges are kept"
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "deduplicate_dual_listings preserves unrelated securities in the same dual_list_group"
#[test]
fn deduplicate_dual_listings_preserves_unrelated_securities_in_the_same_dual_list_group() {
    let reliance_nse = listing("RELIANCE.NS", "Reliance Industries", "XNSE", "IN");
    let reliance_bse = listing("500325.BO", "Reliance Industries", "XBOM", "IN");
    let infy_nse = listing("INFY.NS", "Infosys", "XNSE", "IN");
    let other = listing("AAPL", "Apple", "XNAS", "US");

    let result = deduplicate_dual_listings(vec![reliance_nse, reliance_bse, infy_nse, other]);

    let symbols = symbols(&result);
    assert!(
        symbols.contains(&"RELIANCE.NS"),
        "the preferred listing is kept"
    );
    assert!(
        !symbols.contains(&"500325.BO"),
        "the duplicate listing is removed"
    );
    assert!(
        symbols.contains(&"INFY.NS"),
        "an unrelated security in the group is kept"
    );
    assert!(
        symbols.contains(&"AAPL"),
        "a security that is not dual-listed is kept"
    );
    assert_eq!(result.len(), 3);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "deduplicate_dual_listings returns original list when no dual-listed exchanges present"
#[test]
fn deduplicate_dual_listings_returns_original_list_when_no_dual_listed_exchanges_present() {
    let securities = vec![
        listing("AAPL", "Apple", "XNAS", "US"),
        listing("MSFT", "Microsoft", "XNAS", "US"),
    ];

    let result = deduplicate_dual_listings(securities.clone());
    assert_eq!(result, securities);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_security_type returns correct types"
#[test]
fn map_security_type_returns_correct_types() {
    assert_eq!(
        map_security_type(Some("equity")).as_deref(),
        Some("common stock")
    );
    assert_eq!(map_security_type(Some("etf")).as_deref(), Some("etf"));
    assert_eq!(
        map_security_type(Some("mutualfund")).as_deref(),
        Some("mutual fund")
    );
    assert_eq!(map_security_type(Some("index")).as_deref(), Some("index"));
    assert_eq!(
        map_security_type(Some("unknown")).as_deref(),
        Some("unknown")
    );
    assert_eq!(map_security_type(None), None);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "classifies a successful crumb response containing a rate limit body"
#[tokio::test]
async fn classifies_a_successful_crumb_response_containing_a_rate_limit_body() {
    let server = MockServer::start().await;
    server.on(
        COOKIE,
        Canned::text(200, "").header("set-cookie", "A3=test-cookie; Max-Age=3600"),
    );
    server.on("/v1/test/getcrumb", Canned::text(200, "Too Many Requests"));
    let (provider, _) = provider(&server);

    let error = provider
        .fetch_security_info("AAPL", Some("XNAS"))
        .await
        .expect_err("a rate limited crumb is an error");
    assert_eq!(error.kind, ErrorKind::RateLimit);
}
