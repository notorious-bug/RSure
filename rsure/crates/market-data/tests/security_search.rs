//! `Security.search_provider` and its ranking, ported from `test/models/security/provided_test.rb`.
//! Providers are fakes that answer canned matches, so no test reaches a real provider host.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use kernel::test_support::test_db;
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, Providers, SecurityInfo, SecurityMatch,
    SecurityProvider,
};
use market_data::search::{
    MAX_SEARCH_RESULTS, SearchResult, isin_query, rank_search_results, search_provider,
    search_provider_report,
};

/// What the fake answers to a search.
#[derive(Clone)]
enum Answer {
    Matches(Vec<SecurityMatch>),
    Fails,
}

/// A securities provider that answers one search from a canned answer, after an optional delay.
struct FakeSearch {
    name: &'static str,
    answer: Answer,
    delay: Duration,
    calls: Mutex<Vec<String>>,
}

impl FakeSearch {
    fn new(name: &'static str, answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            name,
            answer,
            delay: Duration::ZERO,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn slow(name: &'static str, answer: Answer, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            name,
            answer,
            delay,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl SecurityProvider for FakeSearch {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn search_securities(
        &self,
        symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        self.calls.lock().unwrap().push(symbol.to_string());
        tokio::time::sleep(self.delay).await;
        match &self.answer {
            Answer::Matches(matches) => Ok(matches.clone()),
            Answer::Fails => Err(ProviderError::new(
                self.name,
                ErrorKind::RateLimit,
                "rate limited",
            )),
        }
    }

    async fn fetch_security_info(
        &self,
        symbol: &str,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        Err(ProviderError::new(self.name, ErrorKind::NotFound, symbol))
    }

    async fn fetch_security_price(
        &self,
        symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        Err(ProviderError::new(self.name, ErrorKind::NotFound, symbol))
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        Err(ProviderError::new(self.name, ErrorKind::NotFound, symbol))
    }
}

/// Providers whose securities are `providers`, with `enabled` as the enabled keys.
fn providers_with(providers: Vec<Arc<dyn SecurityProvider>>, enabled: &[&str]) -> Providers {
    Providers {
        securities: providers,
        enabled_security_providers: enabled.iter().map(|s| s.to_string()).collect(),
        ..Providers::default()
    }
}

fn matched(symbol: &str, name: &str, mic: &str, country: &str, currency: &str) -> SecurityMatch {
    SecurityMatch {
        symbol: symbol.to_string(),
        name: Some(name.to_string()),
        logo_url: None,
        exchange_operating_mic: Some(mic.to_string()),
        country_code: Some(country.to_string()),
        currency: Some(currency.to_string()),
        isin: None,
    }
}

fn result(ticker: &str, name: &str, mic: Option<&str>, country: Option<&str>) -> SearchResult {
    SearchResult {
        ticker: ticker.to_string(),
        name: Some(name.to_string()),
        exchange_operating_mic: mic.map(str::to_string),
        country_code: country.map(str::to_string),
        ..SearchResult::default()
    }
}

fn build_result(
    ticker: &str,
    name: &str,
    country: Option<&str>,
    mic: Option<&str>,
) -> SearchResult {
    result(ticker, name, mic, country)
}

fn tickers(results: &[SearchResult]) -> Vec<&str> {
    results.iter().map(|r| r.ticker.as_str()).collect()
}

/// Sure: test/models/security/provided_test.rb: "search_provider returns results from multiple providers"
#[tokio::test]
async fn search_provider_returns_results_from_multiple_providers() {
    let db = test_db().await;
    let a = FakeSearch::new(
        "twelve_data",
        Answer::Matches(vec![matched("AAPL", "Apple Inc", "XNAS", "US", "USD")]),
    );
    let b = FakeSearch::new(
        "yahoo_finance",
        Answer::Matches(vec![matched("AAPL", "Apple Inc", "XNAS", "US", "USD")]),
    );
    let providers = providers_with(
        vec![a.clone(), b.clone()],
        &["twelve_data", "yahoo_finance"],
    );

    let results = search_provider(&db, &providers, "AAPL", None, None)
        .await
        .unwrap();

    // Same ticker and exchange from two providers: both appear, since the key includes the provider.
    assert_eq!(2, results.len());
    assert!(results.iter().all(|r| r.ticker == "AAPL"));
    let mut keys: Vec<_> = results
        .iter()
        .map(|r| r.price_provider.clone().unwrap())
        .collect();
    keys.sort();
    assert_eq!(vec!["twelve_data", "yahoo_finance"], keys);
    assert_eq!(vec!["AAPL"], a.calls());
}

/// Sure: test/models/security/provided_test.rb: "search_provider deduplicates same ticker+exchange+provider"
#[tokio::test]
async fn search_provider_deduplicates_same_ticker_exchange_provider() {
    let db = test_db().await;
    let dup = matched("MSFT", "Microsoft", "XNAS", "US", "USD");
    let provider = FakeSearch::new("twelve_data", Answer::Matches(vec![dup.clone(), dup]));
    let providers = providers_with(vec![provider], &["twelve_data"]);

    let results = search_provider(&db, &providers, "MSFT", None, None)
        .await
        .unwrap();

    assert_eq!(1, results.len());
}

/// Sure: test/models/security/provided_test.rb: "search_provider returns empty array for blank symbol"
#[tokio::test]
async fn search_provider_returns_empty_array_for_blank_symbol() {
    let db = test_db().await;
    let provider = FakeSearch::new("twelve_data", Answer::Matches(vec![]));
    let providers = providers_with(vec![provider.clone()], &["twelve_data"]);

    assert!(
        search_provider(&db, &providers, "", None, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        search_provider(&db, &providers, "   ", None, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(provider.calls().is_empty());
}

/// Sure: test/models/security/provided_test.rb: "search_provider returns empty array when no providers configured"
#[tokio::test]
async fn search_provider_returns_empty_array_when_no_providers_configured() {
    let db = test_db().await;
    let providers = providers_with(vec![], &[]);

    assert!(
        search_provider(&db, &providers, "AAPL", None, None)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Sure: test/models/security/provided_test.rb: "search_provider keeps fast provider results when slow provider times out"
#[tokio::test]
async fn search_provider_keeps_fast_provider_results_when_slow_provider_times_out() {
    let db = test_db().await;
    let fast = FakeSearch::new(
        "twelve_data",
        Answer::Matches(vec![matched("SPY", "SPDR S&P 500", "XNAS", "US", "USD")]),
    );
    let slow = FakeSearch::slow(
        "yahoo_finance",
        Answer::Matches(vec![]),
        Duration::from_secs(30),
    );
    let providers = providers_with(vec![fast, slow], &["twelve_data", "yahoo_finance"]);

    let report = search_provider_report(&db, &providers, "SPY", None, None)
        .await
        .unwrap();

    assert_eq!(vec!["SPY"], tickers(&report.results));
    assert_eq!(vec!["yahoo_finance"], report.technical_failures);
}

/// Sure: test/models/security/provided_test.rb: "search_provider handles provider error gracefully"
#[tokio::test]
async fn search_provider_handles_provider_error_gracefully() {
    let db = test_db().await;
    let good = FakeSearch::new(
        "twelve_data",
        Answer::Matches(vec![matched("GOOG", "Alphabet", "XNAS", "US", "USD")]),
    );
    let bad = FakeSearch::new("yahoo_finance", Answer::Fails);
    let providers = providers_with(vec![good, bad], &["twelve_data", "yahoo_finance"]);

    let results = search_provider(&db, &providers, "GOOG", None, None)
        .await
        .unwrap();

    assert_eq!(1, results.len());
    assert_eq!("GOOG", results[0].ticker);
}

/// Sure: test/models/security/provided_test.rb: "search_provider invokes technical_failure for a provider that errors"
#[tokio::test]
async fn search_provider_invokes_technical_failure_for_a_provider_that_errors() {
    let db = test_db().await;
    let bad = FakeSearch::new("yahoo_finance", Answer::Fails);
    let providers = providers_with(vec![bad], &["yahoo_finance"]);

    let report = search_provider_report(&db, &providers, "XMAW", None, None)
        .await
        .unwrap();

    assert!(report.results.is_empty());
    assert_eq!(vec!["yahoo_finance"], report.technical_failures);
}

/// Sure: test/models/security/provided_test.rb: "search_provider does not invoke technical_failure when a provider genuinely finds nothing"
#[tokio::test]
async fn search_provider_does_not_invoke_technical_failure_when_a_provider_genuinely_finds_nothing()
{
    let db = test_db().await;
    let provider = FakeSearch::new("twelve_data", Answer::Matches(vec![]));
    let providers = providers_with(vec![provider], &["twelve_data"]);

    let report = search_provider_report(&db, &providers, "NOPE", None, None)
        .await
        .unwrap();

    assert!(report.results.is_empty());
    assert!(report.technical_failures.is_empty());
}

/// Sure: test/models/security/provided_test.rb: "search_provider carries the provider ISIN through and tolerates providers without one"
#[tokio::test]
async fn search_provider_carries_the_provider_isin_through_and_tolerates_providers_without_one() {
    let db = test_db().await;
    let mut with_isin = matched("SGLD", "Invesco Physical Gold", "XLON", "GB", "GBP");
    with_isin.isin = Some("IE00B579F325".to_string());
    let without_isin = matched("SGLD", "Invesco Physical Gold", "XLON", "GB", "GBP");
    let eodhd = FakeSearch::new("eodhd", Answer::Matches(vec![with_isin]));
    let yahoo = FakeSearch::new("yahoo_finance", Answer::Matches(vec![without_isin]));
    let providers = providers_with(vec![eodhd, yahoo], &["eodhd", "yahoo_finance"]);

    let results = search_provider(&db, &providers, "IE00B579F325", None, None)
        .await
        .unwrap();

    let isins: Vec<_> = results.iter().map(|r| r.isin.clone()).collect();
    assert!(isins.contains(&Some("IE00B579F325".to_string())));
    assert!(isins.contains(&None));
    assert_eq!(2, results.len());
}

/// Sure: test/models/security/provided_test.rb: "search_provider" results are capped at the combobox limit.
#[tokio::test]
async fn search_provider_caps_results_at_the_combobox_limit() {
    let db = test_db().await;
    let many: Vec<SecurityMatch> = (0..MAX_SEARCH_RESULTS + 10)
        .map(|i| matched(&format!("CAP{i:03}"), "Cap Co", "XNAS", "US", "USD"))
        .collect();
    let provider = FakeSearch::new("twelve_data", Answer::Matches(many));
    let providers = providers_with(vec![provider], &["twelve_data"]);

    let results = search_provider(&db, &providers, "CAP", None, None)
        .await
        .unwrap();

    assert_eq!(MAX_SEARCH_RESULTS, results.len());
}

/// Sure: test/models/security/provided_test.rb: "ranking: AAPL exact match ranks above AAPL-prefixed and unrelated"
#[test]
fn ranking_aapl_exact_match_ranks_above_aapl_prefixed_and_unrelated() {
    let results = vec![
        build_result("AAPLX", "Some AAPL Fund", Some("US"), None),
        build_result("AAPL", "Apple Inc", Some("US"), Some("XNAS")),
        build_result("AAPL", "Apple Inc", Some("GB"), Some("XLON")),
        build_result("AAPLD", "AAPL Dividend ETF", None, None),
    ];

    let ranked = rank_search_results(results, "AAPL", Some("US"));

    assert_eq!("AAPL", ranked[0].ticker);
    assert_eq!(Some("US"), ranked[0].country_code.as_deref());
    assert_eq!("AAPL", ranked[1].ticker);
    assert_eq!(Some("GB"), ranked[1].country_code.as_deref());
    assert!(
        ranked[2..]
            .iter()
            .all(|r| r.ticker.starts_with("AAPL") && r.ticker != "AAPL")
    );
}

/// Sure: test/models/security/provided_test.rb: "ranking: Apple name search surfaces Apple Inc above unrelated"
#[test]
fn ranking_apple_name_search_surfaces_apple_inc_above_unrelated() {
    let results = vec![
        build_result("PINEAPPLE", "Pineapple Corp", None, None),
        build_result("AAPL", "Apple Inc", Some("US"), None),
        build_result("APLE", "Apple Hospitality REIT", None, None),
        build_result("APPL", "Appell Petroleum", None, None),
    ];

    let ranked = rank_search_results(results, "Apple", Some("US"));

    let name_matches = ranked
        .iter()
        .filter(|r| {
            r.name
                .as_deref()
                .unwrap_or("")
                .to_uppercase()
                .contains("APPLE")
        })
        .count();
    assert!(name_matches >= 2);
    assert_eq!("APPL", ranked.last().unwrap().ticker);
}

/// Sure: test/models/security/provided_test.rb: "ranking: SPX exact match first, then SPX-prefixed"
#[test]
fn ranking_spx_exact_match_first_then_spx_prefixed() {
    let results = vec![
        build_result("SPXL", "Direxion Daily S&P 500 Bull 3X", None, None),
        build_result("SPXS", "Direxion Daily S&P 500 Bear 3X", None, None),
        build_result("SPX", "S&P 500 Index", Some("US"), None),
        build_result("SPXU", "ProShares UltraPro Short S&P 500", None, None),
    ];

    let ranked = rank_search_results(results, "SPX", Some("US"));

    assert_eq!("SPX", ranked[0].ticker);
    assert!(ranked[1..].iter().all(|r| r.ticker.starts_with("SPX")));
}

/// Sure: test/models/security/provided_test.rb: "ranking: VTTI exact match first regardless of country"
#[test]
fn ranking_vtti_exact_match_first_regardless_of_country() {
    let results = vec![
        build_result("VTI", "Vanguard Total Stock Market ETF", Some("US"), None),
        build_result("VTTI", "VTTI Energy Partners", Some("US"), None),
        build_result("VTTIX", "Vanguard Target 2060 Fund", None, None),
    ];

    let ranked = rank_search_results(results, "VTTI", Some("US"));

    assert_eq!("VTTI", ranked[0].ticker);
    assert_eq!("VTTIX", ranked[1].ticker);
    assert_eq!("VTI", ranked[2].ticker);
}

/// Sure: test/models/security/provided_test.rb: "ranking: iShares S&P multi-word query is contiguous substring match"
#[test]
fn ranking_ishares_sp_multi_word_query_is_contiguous_substring_match() {
    let results = vec![
        build_result("IVV", "iShares S&P 500 ETF", Some("US"), None),
        build_result("CSPX", "iShares Core S&P 500 UCITS ETF", Some("GB"), None),
        build_result("IJH", "iShares S&P Mid-Cap ETF", Some("US"), None),
        build_result("UNRELATED", "Something Else Corp", None, None),
    ];

    let ranked = rank_search_results(results, "iShares S&P", Some("US"));

    let contiguous = ranked
        .iter()
        .filter(|r| {
            r.name
                .as_deref()
                .unwrap_or("")
                .to_uppercase()
                .contains("ISHARES S&P")
        })
        .count();
    assert_eq!(2, contiguous);
    assert!(["IVV", "IJH"].contains(&ranked[0].ticker.as_str()));
    assert!(["IVV", "IJH"].contains(&ranked[1].ticker.as_str()));
    assert_eq!("UNRELATED", ranked.last().unwrap().ticker);
}

/// Sure: test/models/security/provided_test.rb: "ranking: tesla name search finds TSLA"
#[test]
fn ranking_tesla_name_search_finds_tsla() {
    let results = vec![
        build_result("TSLA", "Tesla Inc", Some("US"), None),
        build_result("TSLA", "Tesla Inc", Some("DE"), None),
        build_result("TL0", "Tesla Inc", Some("DE"), Some("XETR")),
        build_result("TELSA", "Telsa Mining Ltd", None, None),
    ];

    let ranked = rank_search_results(results, "tesla", Some("US"));

    assert_eq!("TSLA", ranked[0].ticker);
    assert_eq!(Some("US"), ranked[0].country_code.as_deref());
}

/// Sure: test/models/security/provided_test.rb: "ranking: a valid ISIN query ranks results carrying that ISIN first"
#[test]
fn ranking_a_valid_isin_query_ranks_results_carrying_that_isin_first() {
    let other = build_result("SGLDX", "Other gold fund", Some("GB"), None);
    let mut matching = build_result("SGLD", "Invesco Physical Gold", Some("GB"), Some("XLON"));
    matching.isin = Some("IE00B579F325".to_string());
    let mut other_isin = build_result("IE00B579F325", "Ticker equals query", Some("US"), None);
    other_isin.isin = Some("IE00B4ND3602".to_string());

    let ranked = rank_search_results(
        vec![other, other_isin, matching],
        "ie00b579f325",
        Some("US"),
    );

    assert_eq!("SGLD", ranked[0].ticker);
}

/// Sure: test/models/security/provided_test.rb: "ranking: an ISIN-shaped query with a bad check digit is not treated as an ISIN"
#[test]
fn ranking_an_isin_shaped_query_with_a_bad_check_digit_is_not_treated_as_an_isin() {
    let mut wrong = build_result("AAA", "Wrong", None, None);
    wrong.isin = Some("IE00B579F326".to_string());
    let exact_ticker = build_result("IE00B579F326", "Ticker match", None, None);

    let ranked = rank_search_results(vec![wrong, exact_ticker], "IE00B579F326", None);

    assert_eq!("IE00B579F326", ranked[0].ticker);
    assert!(!isin_query("IE00B579F326"));
}

/// Sure: test/models/security/provided_test.rb: "ranking: results without an ISIN are unaffected by an ISIN query"
#[test]
fn ranking_results_without_an_isin_are_unaffected_by_an_isin_query() {
    let a = build_result("ZZZ", "Zed", None, None);
    let b = build_result("AAA", "Aye", None, None);

    let ranked = rank_search_results(vec![a, b], "IE00B579F325", None);

    assert_eq!(vec!["AAA", "ZZZ"], tickers(&ranked));
}

/// The ISIN check digit: a well-formed ISIN passes Luhn once letters expand to two digits.
#[test]
fn isin_query_checks_shape_and_luhn() {
    assert!(isin_query("IE00B579F325"));
    assert!(isin_query("US0378331005"));
    assert!(!isin_query("IE00B579F326"));
    assert!(!isin_query("ie00b579f325"));
    assert!(!isin_query("IE00B579F32"));
}
