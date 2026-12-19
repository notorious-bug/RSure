//! `Security::Resolver`, ported from `test/models/security/resolver_test.rb`. Providers are fakes
//! that answer canned matches, so no test reaches a real provider host.
//!
//! The search cache is shared by this binary's tests, so each test that searches uses its own
//! ticker (Sure's tests reuse `KTY`; here `KTYM`, `KTYN` and `KTYO`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Security as Row;
use kernel::test_support::test_db;
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, Providers, SecurityInfo, SecurityMatch,
    SecurityProvider,
};
use market_data::resolver::{PLACEHOLDER_SETTLEMENT_JOB, Resolver};
use uuid::Uuid;

/// What the fake answers to a search.
#[derive(Clone)]
enum Answer {
    Matches(Vec<SecurityMatch>),
    Fails,
}

/// A Yahoo-named securities provider that answers every search with one canned answer, and records
/// the symbols searched.
struct FakeSearch {
    answer: Answer,
    calls: Mutex<Vec<String>>,
}

impl FakeSearch {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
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
        "yahoo_finance"
    }

    async fn search_securities(
        &self,
        symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        self.calls.lock().unwrap().push(symbol.to_string());
        match &self.answer {
            Answer::Matches(matches) => Ok(matches.clone()),
            Answer::Fails => Err(ProviderError::new(
                "yahoo_finance",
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
        Err(ProviderError::new(
            "yahoo_finance",
            ErrorKind::NotFound,
            symbol,
        ))
    }

    async fn fetch_security_price(
        &self,
        symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        Err(ProviderError::new(
            "yahoo_finance",
            ErrorKind::NotFound,
            symbol,
        ))
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        Err(ProviderError::new(
            "yahoo_finance",
            ErrorKind::NotFound,
            symbol,
        ))
    }
}

/// Providers with `fake` as the Yahoo securities provider, and `enabled` as the enabled keys.
fn providers(fake: &Arc<FakeSearch>, enabled: &[&str]) -> Providers {
    let fake: Arc<dyn SecurityProvider> = fake.clone();
    Providers {
        securities: vec![fake],
        enabled_security_providers: enabled.iter().map(|s| s.to_string()).collect(),
        ..Providers::default()
    }
}

fn listed(symbol: &str, mic: &str, country: &str) -> SecurityMatch {
    SecurityMatch {
        symbol: symbol.to_string(),
        name: None,
        logo_url: None,
        exchange_operating_mic: Some(mic.to_string()),
        country_code: Some(country.to_string()),
        currency: Some("USD".to_string()),
        isin: None,
    }
}

fn named(symbol: &str, name: &str, mic: &str, country: &str) -> SecurityMatch {
    SecurityMatch {
        name: Some(name.to_string()),
        ..listed(symbol, mic, country)
    }
}

/// A `securities` row inserted as given. `id` fixes the row's id when a test orders rows by it.
#[allow(clippy::too_many_arguments)]
async fn insert_row(
    db: &Db,
    id: Option<Uuid>,
    ticker: &str,
    mic: Option<&str>,
    country: Option<&str>,
    price_provider: Option<&str>,
    offline: bool,
    offline_reason: Option<&str>,
    failed_fetch_count: i32,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (id, ticker, exchange_operating_mic, country_code, price_provider, \
         offline, offline_reason, failed_fetch_count, kind, created_at, updated_at) \
         VALUES (COALESCE($1, gen_random_uuid()), $2, $3, $4, $5, $6, $7, $8, 'standard', now(), now()) \
         RETURNING id",
    )
    .bind(id)
    .bind(ticker)
    .bind(mic)
    .bind(country)
    .bind(price_provider)
    .bind(offline)
    .bind(offline_reason)
    .bind(failed_fetch_count)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn load(db: &Db, id: Uuid) -> Row {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM securities")
        .fetch_one(db)
        .await
        .unwrap()
}

/// How many settlement jobs were queued for this placeholder.
async fn settlement_jobs_for(db: &Db, placeholder: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM rsure_jobs WHERE name = $1 AND args->>'placeholder_id' = $2",
    )
    .bind(PLACEHOLDER_SETTLEMENT_JOB)
    .bind(placeholder.to_string())
    .fetch_one(db)
    .await
    .unwrap()
}

async fn resolve(
    db: &Db,
    providers: &Providers,
    symbol: &str,
    mic: Option<&str>,
    country: Option<&str>,
    price_provider: Option<&str>,
) -> Row {
    Resolver::new(symbol, mic, country, price_provider)
        .unwrap()
        .resolve(db, providers)
        .await
        .unwrap()
}

/// Sure: test/models/security/resolver_test.rb: "resolves DB security"
#[tokio::test]
async fn resolves_db_security() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "TSLA",
        Some("XNAS"),
        Some("US"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "TSLA",
        Some("XNAS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    assert!(fake.calls().is_empty(), "the provider must not be searched");
}

/// Sure: test/models/security/resolver_test.rb: "resolves exact provider match"
#[tokio::test]
async fn resolves_exact_provider_match() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![
        listed("NVDA", "XNYS", "US"),
        listed("NVDA", "XNAS", "US"),
    ]));

    assert_eq!(0, count(&db).await);
    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "NVDA",
        Some("XNAS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(1, count(&db).await);
    assert_eq!("NVDA", resolved.ticker);
    assert_eq!(Some("XNAS"), resolved.exchange_operating_mic.as_deref());
    assert_eq!(Some("US"), resolved.country_code.as_deref());
    assert!(!resolved.offline, "exact provider matches are not offline");
}

/// Sure: test/models/security/resolver_test.rb: "resolves close provider match"
#[tokio::test]
async fn resolves_close_provider_match() {
    let db = test_db().await;
    // Returned in reverse priority order, to show the sorter at work.
    let fake = FakeSearch::new(Answer::Matches(vec![
        listed("CLSB", "XNYS", "GB"),
        listed("CLSA", "XNAS", "US"),
    ]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "CLS",
        Some("XNAS"),
        None,
        None,
    )
    .await;

    assert_eq!(1, count(&db).await);
    assert_eq!("CLSA", resolved.ticker);
    assert_eq!(Some("XNAS"), resolved.exchange_operating_mic.as_deref());
    assert_eq!(Some("US"), resolved.country_code.as_deref());
    assert!(!resolved.offline);
}

/// Sure: test/models/security/resolver_test.rb: "resolves offline security"
#[tokio::test]
async fn resolves_offline_security() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "FOO",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(1, count(&db).await);
    assert_eq!("FOO", resolved.ticker);
    assert!(resolved.offline, "offline securities are flagged offline");
}

/// Sure: test/models/security/resolver_test.rb: "returns nil when symbol blank"
#[tokio::test]
async fn refuses_a_blank_symbol() {
    assert!(Resolver::new("", None, None, None).is_err());
    assert!(Resolver::new("   ", None, None, None).is_err());
}

/// Sure: test/models/security/resolver_test.rb: "persists explicit price_provider on DB match"
#[tokio::test]
async fn persists_explicit_price_provider_on_db_match() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "CSPX",
        Some("XLON"),
        Some("GB"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "CSPX",
        Some("XLON"),
        Some("GB"),
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(id, resolved.id);
    assert!(fake.calls().is_empty());
    assert_eq!(
        Some("yahoo_finance"),
        load(&db, id).await.price_provider.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "persists price_provider on provider match"
#[tokio::test]
async fn persists_price_provider_on_provider_match() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("VWCE", "XETR", "DE")]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "VWCE",
        Some("XETR"),
        None,
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(Some("yahoo_finance"), resolved.price_provider.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "rejects unknown price_provider"
#[tokio::test]
async fn rejects_unknown_price_provider() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "AAPL2",
        Some("XNAS"),
        Some("US"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "AAPL2",
        Some("XNAS"),
        Some("US"),
        Some("fake_provider"),
    )
    .await;

    assert_eq!(id, resolved.id);
    assert_eq!(None, load(&db, id).await.price_provider);
}

/// Sure: test/models/security/resolver_test.rb: "rejects disabled price_provider"
#[tokio::test]
async fn rejects_disabled_price_provider() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "GOOG2",
        Some("XNAS"),
        Some("US"),
        None,
        false,
        None,
        0,
    )
    .await;

    // Yahoo is known but not enabled, so the explicit choice is refused.
    let resolved = resolve(
        &db,
        &providers(&fake, &[]),
        "GOOG2",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(id, resolved.id);
    assert!(fake.calls().is_empty());
    assert_eq!(None, load(&db, id).await.price_provider);
}

/// Sure: test/models/security/resolver_test.rb: "a provider match with no country keeps the row's trusted country"
#[tokio::test]
async fn a_provider_match_with_no_country_keeps_the_rows_trusted_country() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![SecurityMatch {
        country_code: None,
        ..listed("NOCTRY", "XNAS", "US")
    }]));
    let id = insert_row(
        &db,
        None,
        "NOCTRY",
        Some("XNAS"),
        Some("US"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "NOCTRY",
        Some("XNAS"),
        Some("GB"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    assert_eq!(Some("US"), resolved.country_code.as_deref());
    let source: Option<String> =
        sqlx::query_scalar("SELECT country_source FROM securities WHERE id = $1")
            .bind(resolved.id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(None, source);
}

/// Sure: test/models/security/resolver_test.rb: "resolved provider match copies name but not logo_url from the search result"
#[tokio::test]
async fn resolved_provider_match_copies_name_but_not_logo_url() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![SecurityMatch {
        logo_url: Some("https://example.test/logo.png".to_string()),
        ..named("CPYNM", "Copy Name Co", "XNAS", "US")
    }]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "CPYNM",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(Some("Copy Name Co"), resolved.name.as_deref());
    assert_eq!(None, resolved.logo_url);
}

/// Sure: test/models/security/resolver_test.rb: "does not overwrite an existing (e.g. user-edited) name on re-resolve"
#[tokio::test]
async fn does_not_overwrite_an_existing_name_on_re_resolve() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "CSPX3",
        "iShares Core S&P 500",
        "XLON",
        "GB",
    )]));
    let id = insert_row(
        &db,
        None,
        "CSPX3",
        Some("XLON"),
        Some("US"),
        None,
        false,
        None,
        0,
    )
    .await;
    sqlx::query("UPDATE securities SET name = 'Custom Name' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "CSPX3",
        Some("XLON"),
        Some("GB"),
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(id, resolved.id);
    assert_eq!(Some("Custom Name"), load(&db, id).await.name.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "marks security resolution_pending (not a generic offline fallback) when provider search fails technically"
#[tokio::test]
async fn marks_resolution_pending_when_provider_search_fails_technically() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Fails);

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "XMAW",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(1, count(&db).await);
    assert!(resolved.offline);
    assert_eq!(
        Some("resolution_pending"),
        resolved.offline_reason.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "genuine no-match from a successful provider search still uses the generic offline fallback"
#[tokio::test]
async fn genuine_no_match_uses_the_generic_offline_fallback() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "FOO2",
        None,
        None,
        None,
    )
    .await;

    assert!(resolved.offline);
    assert_eq!(None, resolved.offline_reason);
}

/// Sure: test/models/security/resolver_test.rb: "reactivates an offline security when the user explicitly re-selects a valid provider, regardless of offline_reason"
#[tokio::test]
async fn reactivates_offline_security_on_explicit_reselection() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "DIS2",
        Some("XNYS"),
        Some("US"),
        Some("yahoo_finance"),
        true,
        None,
        3,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "DIS2",
        Some("XNYS"),
        Some("US"),
        Some("yahoo_finance"),
    )
    .await;

    assert_eq!(id, resolved.id);
    assert!(fake.calls().is_empty());
    let after = load(&db, id).await;
    assert!(
        !after.offline,
        "an explicit re-selection brings the security back online"
    );
    assert_eq!(None, after.offline_reason);
    assert_eq!(0, after.failed_fetch_count);
}

/// Sure: test/models/security/resolver_test.rb: "does not reactivate an offline security during an automated sync (no explicit price_provider)"
#[tokio::test]
async fn does_not_reactivate_offline_security_during_automated_sync() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "DIS3",
        Some("XNYS"),
        Some("US"),
        Some("yahoo_finance"),
        true,
        Some("health_check_failed"),
        6,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "DIS3",
        Some("XNYS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    let after = load(&db, id).await;
    assert!(
        after.offline,
        "an automated sync must not bring a failed security back online"
    );
    assert_eq!(Some("health_check_failed"), after.offline_reason.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "offline_security does not overwrite an existing, more specific offline_reason with resolution_pending"
#[tokio::test]
async fn offline_fallback_does_not_overwrite_a_more_specific_reason() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Fails);
    let id = insert_row(
        &db,
        None,
        "XMAW3",
        Some("XNAS"),
        Some("US"),
        None,
        true,
        Some("health_check_failed"),
        0,
    )
    .await;

    // A different country, so the exact lookup misses the US row and the failing search runs.
    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "XMAW3",
        Some("XNAS"),
        Some("GB"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    let after = load(&db, id).await;
    assert!(after.offline);
    assert_eq!(Some("health_check_failed"), after.offline_reason.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "bypasses the DB fast path and retries the provider for a resolution_pending security"
#[tokio::test]
async fn retries_the_provider_for_a_resolution_pending_security() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "XMAW4", "Test Co", "XNAS", "US",
    )]));
    let id = insert_row(
        &db,
        None,
        "XMAW4",
        Some("XNAS"),
        Some("US"),
        None,
        true,
        Some("resolution_pending"),
        2,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "XMAW4",
        Some("XNAS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    let after = load(&db, id).await;
    assert!(
        !after.offline,
        "a pending security comes back online once the search succeeds"
    );
    assert_eq!(None, after.offline_reason);
    assert_eq!(0, after.failed_fetch_count);
}

/// Sure: test/models/security/resolver_test.rb: "clears resolution_pending once a successful provider search confirms there is no match"
#[tokio::test]
async fn clears_resolution_pending_once_a_search_confirms_no_match() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "XMAW5",
        Some("XNAS"),
        Some("US"),
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "XMAW5",
        Some("XNAS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    let after = load(&db, id).await;
    assert!(after.offline);
    assert_eq!(
        None, after.offline_reason,
        "a confirmed no-match stops the pending retry"
    );
}

/// Sure: test/models/security/resolver_test.rb: "canonicalizes legacy WAR MIC to XWAR on resolve and reuses existing row"
#[tokio::test]
async fn canonicalizes_legacy_war_mic_and_reuses_the_row() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "KTYL",
        Some("XWAR"),
        Some("PL"),
        None,
        false,
        None,
        0,
    )
    .await;
    sqlx::query("UPDATE securities SET exchange_operating_mic = 'WAR' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "KTYL",
        Some("WAR"),
        Some("PL"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    assert!(fake.calls().is_empty());
    assert_eq!(
        Some("XWAR"),
        load(&db, id).await.exchange_operating_mic.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "WAR and XWAR resolve to the same security without creating a duplicate"
#[tokio::test]
async fn war_and_xwar_resolve_to_the_same_security() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("KTYM", "XWAR", "PL")]));
    let fakes = providers(&fake, &["yahoo_finance"]);

    let first = resolve(
        &db,
        &fakes,
        "KTYM",
        Some("WAR"),
        Some("PL"),
        Some("yahoo_finance"),
    )
    .await;
    assert_eq!(1, count(&db).await);
    assert_eq!(Some("XWAR"), first.exchange_operating_mic.as_deref());

    let again = resolve(
        &db,
        &fakes,
        "KTYM",
        Some("XWAR"),
        Some("PL"),
        Some("yahoo_finance"),
    )
    .await;
    assert_eq!(1, count(&db).await);
    assert_eq!(first.id, again.id);
    assert_eq!(
        1,
        fake.calls().len(),
        "the second resolve is answered from the database"
    );
}

/// Sure: test/models/security/resolver_test.rb: "prefers canonical XWAR when both WAR and XWAR rows exist"
#[tokio::test]
async fn prefers_canonical_xwar_when_both_war_and_xwar_rows_exist() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let canonical = insert_row(
        &db,
        None,
        "KTYO",
        Some("XWAR"),
        Some("PL"),
        None,
        false,
        None,
        0,
    )
    .await;
    let legacy = insert_row(
        &db,
        None,
        "KTYO",
        Some("WAR"),
        Some("PL"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "KTYO",
        Some("WAR"),
        Some("PL"),
        None,
    )
    .await;

    assert_eq!(canonical, resolved.id);
    assert_eq!(Some("XWAR"), resolved.exchange_operating_mic.as_deref());
    assert_eq!(
        Some("WAR"),
        load(&db, legacy).await.exchange_operating_mic.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "persists WAR lookups as canonical XWAR"
#[tokio::test]
async fn persists_war_lookups_as_canonical_xwar() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "KTYN",
        Some("WAR"),
        Some("PL"),
        None,
    )
    .await;

    assert_eq!(Some("XWAR"), resolved.exchange_operating_mic.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "upgrades a legacy GER row when Yahoo now reports XETR instead of creating a duplicate"
#[tokio::test]
async fn upgrades_a_legacy_ger_row_instead_of_creating_a_duplicate() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "SXR8.DE",
        Some("XETR"),
        Some("DE"),
        None,
        false,
        None,
        0,
    )
    .await;
    sqlx::query("UPDATE securities SET exchange_operating_mic = 'GER' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "SXR8.DE",
        Some("XETR"),
        Some("DE"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    assert_eq!(1, count(&db).await);
    assert_eq!(
        Some("XETR"),
        load(&db, id).await.exchange_operating_mic.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "prefers canonical XETR when both GER and XETR rows exist"
#[tokio::test]
async fn prefers_canonical_xetr_when_both_ger_and_xetr_rows_exist() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let canonical = insert_row(
        &db,
        None,
        "SXR9.DE",
        Some("XETR"),
        Some("DE"),
        None,
        false,
        None,
        0,
    )
    .await;
    let legacy = insert_row(
        &db,
        None,
        "SXR9.DE",
        Some("GER"),
        Some("DE"),
        None,
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "SXR9.DE",
        Some("GER"),
        Some("DE"),
        None,
    )
    .await;

    assert_eq!(canonical, resolved.id);
    assert_eq!(
        Some("GER"),
        load(&db, legacy).await.exchange_operating_mic.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "upgrades a legacy NEO row when Yahoo now reports NEOE instead of creating a duplicate"
#[tokio::test]
async fn upgrades_a_legacy_neo_row_instead_of_creating_a_duplicate() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![]));
    let id = insert_row(
        &db,
        None,
        "CHE-UN.NE",
        Some("NEOE"),
        Some("CA"),
        None,
        false,
        None,
        0,
    )
    .await;
    sqlx::query("UPDATE securities SET exchange_operating_mic = 'NEO' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "CHE-UN.NE",
        Some("NEOE"),
        Some("CA"),
        None,
    )
    .await;

    assert_eq!(id, resolved.id);
    assert_eq!(1, count(&db).await);
    assert_eq!(Some("NEOE"), resolved.exchange_operating_mic.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "a security resolved under the keyless fallback switches to Twelve Data once a key is added"
/// Only the first half: Yahoo stands in for the unbuilt Twelve Data, so the row is saved with no price
/// provider and is not an offline placeholder. Twelve Data itself is not ported.
#[tokio::test]
async fn a_security_resolved_under_the_keyless_fallback_stores_no_price_provider() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "ZZYF",
        "Fallback Co",
        "XNAS",
        "US",
    )]));

    // Enabled: Twelve Data only, which RSure cannot build, so Yahoo is the substitute.
    let resolved = resolve(
        &db,
        &providers(&fake, &["twelve_data"]),
        "ZZYF",
        Some("XNAS"),
        Some("US"),
        None,
    )
    .await;

    assert_eq!(None, resolved.price_provider);
    assert!(
        !resolved.offline,
        "the resolver saves Yahoo's match, not an offline placeholder"
    );
    assert_eq!(Some("Fallback Co"), resolved.name.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "a successful search settles a resolution_pending placeholder in place"
#[tokio::test]
async fn a_successful_search_settles_a_pending_placeholder_in_place() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "PNDX",
        "Pending Co",
        "XNAS",
        "US",
    )]));
    let placeholder = insert_row(
        &db,
        None,
        "PNDX",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDX",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(placeholder, resolved.id);
    assert_eq!(1, count(&db).await);
    assert_eq!(Some("XNAS"), resolved.exchange_operating_mic.as_deref());
    assert_eq!(Some("US"), resolved.country_code.as_deref());
    assert_eq!(Some("Pending Co"), resolved.name.as_deref());
    assert!(!resolved.offline);
    assert_eq!(None, resolved.offline_reason);
}

/// Sure: test/models/security/resolver_test.rb: "a ticker resolved through a failed, a successful and a failed search stays one security"
#[tokio::test]
async fn a_ticker_resolved_through_failed_successful_and_failed_searches_stays_one_security() {
    let db = test_db().await;

    let failing = FakeSearch::new(Answer::Fails);
    let placeholder = resolve(
        &db,
        &providers(&failing, &["yahoo_finance"]),
        "PNDU",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        Some("resolution_pending"),
        placeholder.offline_reason.as_deref()
    );

    let listing = FakeSearch::new(Answer::Matches(vec![named(
        "PNDU",
        "Pending Co",
        "XNAS",
        "US",
    )]));
    assert_eq!(
        placeholder.id,
        resolve(
            &db,
            &providers(&listing, &["yahoo_finance"]),
            "PNDU",
            None,
            None,
            None
        )
        .await
        .id
    );

    let failing_again = FakeSearch::new(Answer::Fails);
    assert_eq!(
        placeholder.id,
        resolve(
            &db,
            &providers(&failing_again, &["yahoo_finance"]),
            "PNDU",
            None,
            None,
            None
        )
        .await
        .id
    );
    assert_eq!(1, count(&db).await);
}

/// Sure: test/models/security/resolver_test.rb: "a successful search returns the listed security and settles the placeholder after commit"
/// The settlement itself (merging the holdings) is the job's; this checks that the job is queued.
#[tokio::test]
async fn a_successful_search_queues_the_placeholder_settlement() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "PNDY",
        "Pending Co",
        "XNAS",
        "US",
    )]));
    let placeholder = insert_row(
        &db,
        None,
        "PNDY",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;
    let listed_id = insert_row(
        &db,
        None,
        "PNDY",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
        false,
        None,
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDY",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(listed_id, resolved.id);
    assert_eq!(1, settlement_jobs_for(&db, placeholder).await);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM securities WHERE id = $1)")
            .bind(placeholder)
            .fetch_one(&*db)
            .await
            .unwrap(),
        "the placeholder stays until its job runs"
    );
}

/// Sure: test/models/security/resolver_test.rb: "retries the provider for a ticker with a placeholder even when the listed row sorts first"
#[tokio::test]
async fn retries_the_provider_for_a_ticker_with_a_placeholder_even_when_the_listed_row_sorts_first()
{
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![named(
        "PNDZ",
        "Pending Co",
        "XNAS",
        "US",
    )]));
    let listed_id = Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap();
    let placeholder = Uuid::parse_str("ffffffff-ffff-4fff-bfff-ffffffffffff").unwrap();
    insert_row(
        &db,
        Some(listed_id),
        "PNDZ",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
        false,
        None,
        0,
    )
    .await;
    insert_row(
        &db,
        Some(placeholder),
        "PNDZ",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDZ",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(listed_id, resolved.id);
    assert_eq!(1, settlement_jobs_for(&db, placeholder).await);
}

/// Sure: test/models/security/resolver_test.rb: "falls back to the listed row when the retry for a placeholder fails"
#[tokio::test]
async fn falls_back_to_the_listed_row_when_the_retry_for_a_placeholder_fails() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Fails);
    let listed_id = insert_row(
        &db,
        None,
        "PNDT",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
        false,
        None,
        0,
    )
    .await;
    let placeholder = insert_row(
        &db,
        None,
        "PNDT",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDT",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(listed_id, resolved.id);
    let listing = load(&db, listed_id).await;
    assert!(!listing.offline);
    assert_eq!(None, listing.offline_reason);
    assert_eq!(
        Some("resolution_pending"),
        load(&db, placeholder).await.offline_reason.as_deref()
    );
}

/// Sure: test/models/security/resolver_test.rb: "a lookup for an explicit exchange leaves the placeholder for exchange-less lookups to settle"
#[tokio::test]
async fn a_lookup_for_an_explicit_exchange_leaves_the_placeholder() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("PNDS", "XNAS", "US")]));
    let placeholder = insert_row(
        &db,
        None,
        "PNDS",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDS",
        Some("XNAS"),
        None,
        None,
    )
    .await;

    assert_ne!(placeholder, resolved.id);
    assert_eq!(Some("XNAS"), resolved.exchange_operating_mic.as_deref());
    let left = load(&db, placeholder).await;
    assert_eq!(None, left.exchange_operating_mic);
    assert_eq!(Some("resolution_pending"), left.offline_reason.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "leaves a confirmed no-match blank-MIC security alone when a search later lists the ticker"
#[tokio::test]
async fn leaves_a_confirmed_no_match_blank_mic_security_alone() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("PNDW", "XNAS", "US")]));
    let unlisted = insert_row(&db, None, "PNDW", None, None, None, true, None, 0).await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDW",
        Some("XNAS"),
        None,
        None,
    )
    .await;

    assert_ne!(unlisted, resolved.id);
    assert_eq!(Some("XNAS"), resolved.exchange_operating_mic.as_deref());
    assert!(load(&db, unlisted).await.offline);
}

/// Sure: test/models/security/resolver_test.rb: "does not settle a placeholder for a different ticker than the search matched"
#[tokio::test]
async fn does_not_settle_a_placeholder_for_a_different_ticker_than_the_search_matched() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("PNDVX", "XNAS", "US")]));
    let placeholder = insert_row(
        &db,
        None,
        "PNDV",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDV",
        None,
        None,
        None,
    )
    .await;

    assert_eq!("PNDVX", resolved.ticker);
    let left = load(&db, placeholder).await;
    assert_eq!(None, left.exchange_operating_mic);
    assert_eq!(Some("resolution_pending"), left.offline_reason.as_deref());
}

/// Sure: test/models/security/resolver_test.rb: "keeps the exact ticker held back for a placeholder when the search offers only other tickers"
#[tokio::test]
async fn keeps_the_exact_ticker_held_back_when_the_search_offers_only_other_tickers() {
    let db = test_db().await;
    let fake = FakeSearch::new(Answer::Matches(vec![listed("PNDRX", "XNAS", "US")]));
    let listed_id = insert_row(
        &db,
        None,
        "PNDR",
        Some("XNAS"),
        Some("US"),
        Some("yahoo_finance"),
        false,
        None,
        0,
    )
    .await;
    insert_row(
        &db,
        None,
        "PNDR",
        None,
        None,
        None,
        true,
        Some("resolution_pending"),
        0,
    )
    .await;

    let resolved = resolve(
        &db,
        &providers(&fake, &["yahoo_finance"]),
        "PNDR",
        None,
        None,
        None,
    )
    .await;

    assert_eq!(listed_id, resolved.id);
    assert_eq!(
        2,
        count(&db).await,
        "the held row is reused, not duplicated"
    );
}
