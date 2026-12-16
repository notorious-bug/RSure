//! Port of the local parts of Sure's test/models/security_test.rb: the taxonomy, the duplicate
//! rules, the MIC aliases, the cash security, and the Brandfetch crypto URL.
//!
//! Tests that need a provider, an exchange-rate fetch, or `Provider::BinancePublic`'s ticker
//! parser are not ported here (see the worker report).

mod common;

use common::{create_account, fixture_db};
use feat_investments::security::{
    self, ASSET_CLASSES, ASSET_SUB_CLASSES, BINANCE_MIC, CLASSIFICATION_SOURCES, FieldError,
    NewSecurity, brandfetch_crypto_url, canonical_exchange_operating_mic, classification_errors,
    is_crypto,
};
use kernel::db::Db;
use kernel::models::Security as Row;
use kernel::test_support::identify;
use uuid::Uuid;

fn field(name: &'static str, message: &str) -> FieldError {
    FieldError {
        field: name,
        message: message.to_string(),
    }
}

async fn new_security(db: &Db, ticker: &str, mic: Option<&str>) -> Row {
    security::create(
        db,
        NewSecurity {
            ticker: ticker.to_string(),
            name: None,
            exchange_operating_mic: mic.map(str::to_string),
            kind: None,
            offline: false,
        },
    )
    .await
    .expect("security saves")
}

async fn reload(db: &Db, id: Uuid) -> Row {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn set_column(db: &Db, id: Uuid, sql: &'static str, value: &str) -> sqlx::Result<()> {
    sqlx::query(sql)
        .bind(id)
        .bind(value)
        .execute(db)
        .await
        .map(|_| ())
}

async fn set_mic_raw(db: &Db, id: Uuid, mic: &str) {
    set_column(
        db,
        id,
        "UPDATE securities SET exchange_operating_mic = $2 WHERE id = $1",
        mic,
    )
    .await
    .unwrap();
}

/// Sure: test/models/security_test.rb: "classification columns accept nil and every value in the taxonomy"
#[test]
fn classification_columns_accept_nil_and_every_value_in_the_taxonomy() {
    assert!(classification_errors(None, None, None).is_empty());
    for asset_class in ASSET_CLASSES {
        assert!(
            classification_errors(Some(asset_class), None, None).is_empty(),
            "{asset_class} should be a valid asset_class"
        );
    }
    for sub_class in ASSET_SUB_CLASSES {
        assert!(
            classification_errors(None, Some(sub_class), None).is_empty(),
            "{sub_class} should be a valid asset_sub_class"
        );
    }
    for source in CLASSIFICATION_SOURCES {
        assert!(
            classification_errors(None, None, Some(source)).is_empty(),
            "{source} should be a valid classification_source"
        );
    }
}

/// Sure: test/models/security_test.rb: "classification columns reject values outside the taxonomy"
#[test]
fn classification_columns_reject_values_outside_the_taxonomy() {
    let errors = classification_errors(Some("stocks"), None, None);
    assert!(errors.contains(&field("asset_class", "is not included in the list")));

    assert!(!classification_errors(None, Some("share"), None).is_empty());
    assert!(!classification_errors(None, None, Some("guess")).is_empty());
}

/// Sure: test/models/security_test.rb: "the database enforces the classification taxonomy independently of the model"
#[tokio::test]
async fn the_database_enforces_the_classification_taxonomy_independently_of_the_model() {
    let db = fixture_db().await;
    let security = reload(&db, identify("aapl")).await;

    let refused = [
        (
            "UPDATE securities SET asset_class = $2 WHERE id = $1",
            "asset_class=stocks",
        ),
        (
            "UPDATE securities SET asset_sub_class = $2 WHERE id = $1",
            "asset_sub_class=share",
        ),
        (
            "UPDATE securities SET classification_source = $2 WHERE id = $1",
            "classification_source=guess",
        ),
    ];
    let values = ["stocks", "share", "guess"];
    for ((sql, label), value) in refused.iter().zip(values) {
        assert!(
            set_column(&db, security.id, sql, value).await.is_err(),
            "{label} should violate the check constraint"
        );
    }

    sqlx::query(
        "UPDATE securities SET asset_class = 'equity', asset_sub_class = 'stock', \
         classification_source = 'manual', classification_locked = true WHERE id = $1",
    )
    .bind(security.id)
    .execute(&*db)
    .await
    .unwrap();
    let reloaded = reload(&db, security.id).await;
    assert_eq!(
        (
            reloaded.asset_class.as_deref(),
            reloaded.asset_sub_class.as_deref(),
            reloaded.classification_source.as_deref()
        ),
        (Some("equity"), Some("stock"), Some("manual"))
    );
    assert!(reloaded.classification_locked);
}

/// Sure: test/models/security_test.rb: "sector and industry are unconstrained free text"
#[tokio::test]
async fn sector_and_industry_are_unconstrained_free_text() {
    let db = fixture_db().await;
    let security = reload(&db, identify("aapl")).await;
    let free_text = "Consumer Electronics & Durables -- EMEA/APAC (ex-Japan), 2nd tier";

    sqlx::query("UPDATE securities SET sector = $2, industry = $2 WHERE id = $1")
        .bind(security.id)
        .bind(free_text)
        .execute(&*db)
        .await
        .unwrap();
    let reloaded = reload(&db, security.id).await;
    assert_eq!(
        [reloaded.sector.as_deref(), reloaded.industry.as_deref()],
        [Some(free_text), Some(free_text)]
    );
}

/// Sure: test/models/security_test.rb: "region carries no database check constraint so the list can live in configuration"
#[tokio::test]
async fn region_carries_no_database_check_constraint_so_the_list_can_live_in_configuration() {
    let db = fixture_db().await;
    let security = reload(&db, identify("aapl")).await;
    let outside_any_list = "Trans-Kuiper Belt, 2nd tier";

    sqlx::query("UPDATE securities SET region = $2 WHERE id = $1")
        .bind(security.id)
        .bind(outside_any_list)
        .execute(&*db)
        .await
        .unwrap();
    assert_eq!(
        reload(&db, security.id).await.region.as_deref(),
        Some(outside_any_list)
    );

    let region_checks: Vec<String> = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(c.oid) FROM pg_constraint c \
         WHERE c.conrelid = 'securities'::regclass AND c.contype = 'c'",
    )
    .fetch_all(&*db)
    .await
    .unwrap();
    assert!(
        region_checks
            .iter()
            .all(|expression| !expression.contains("region")),
        "a check constraint on region would move the list out of configuration and into a migration"
    );
}

/// Sure: test/models/security_test.rb: "the model taxonomy and the database constraint list the same values"
#[tokio::test]
async fn the_model_taxonomy_and_the_database_constraint_list_the_same_values() {
    let db = fixture_db().await;
    let constraints: Vec<(String, String)> = sqlx::query_as(
        "SELECT conname::text, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = 'securities'::regclass AND contype = 'c'",
    )
    .fetch_all(&*db)
    .await
    .unwrap();

    let expected: [(&str, &[&str]); 3] = [
        ("chk_securities_asset_class", ASSET_CLASSES),
        ("chk_securities_asset_sub_class", ASSET_SUB_CLASSES),
        (
            "chk_securities_classification_source",
            CLASSIFICATION_SOURCES,
        ),
    ];
    for (name, values) in expected {
        let expression = constraints
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, e)| e.clone())
            .unwrap_or_else(|| panic!("constraint {name} is missing"));
        let mut literals: Vec<String> = expression
            .split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        literals.sort();
        let mut wanted: Vec<String> = values.iter().map(|v| v.to_string()).collect();
        wanted.sort();
        assert_eq!(
            wanted, literals,
            "{name} and the model constant have drifted apart"
        );
    }
}

/// Sure: test/models/security_test.rb: "can have duplicate tickers if exchange is different"
#[tokio::test]
async fn can_have_duplicate_tickers_if_exchange_is_different() {
    let db = fixture_db().await;
    new_security(&db, "TEST", Some("XNAS")).await;
    new_security(&db, "TEST", Some("CBOE")).await;
    new_security(&db, "TEST", None).await;
}

/// Sure: test/models/security_test.rb: "cannot have duplicate tickers if exchange is the same"
#[tokio::test]
async fn cannot_have_duplicate_tickers_if_exchange_is_the_same() {
    let db = fixture_db().await;
    new_security(&db, "TEST", Some("XNAS")).await;

    let error = security::create(
        &db,
        NewSecurity {
            ticker: "TEST".into(),
            name: None,
            exchange_operating_mic: Some("XNAS".into()),
            kind: None,
            offline: false,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.errors_on("ticker"), ["has already been taken"]);
}

/// Sure: test/models/security_test.rb: "cannot have duplicate tickers if exchange is nil"
#[tokio::test]
async fn cannot_have_duplicate_tickers_if_exchange_is_nil() {
    let db = fixture_db().await;
    new_security(&db, "TEST", None).await;

    let error = security::create(
        &db,
        NewSecurity {
            ticker: "TEST".into(),
            name: None,
            exchange_operating_mic: None,
            kind: None,
            offline: false,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.errors_on("ticker"), ["has already been taken"]);
}

/// Sure: test/models/security_test.rb: "casing is ignored when checking for duplicates"
#[tokio::test]
async fn casing_is_ignored_when_checking_for_duplicates() {
    let db = fixture_db().await;
    new_security(&db, "TEST", Some("XNAS")).await;

    let error = security::create(
        &db,
        NewSecurity {
            ticker: "tEst".into(),
            name: None,
            exchange_operating_mic: Some("xNaS".into()),
            kind: None,
            offline: false,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.errors_on("ticker"), ["has already been taken"]);
}

/// Sure: test/models/security_test.rb: "canonicalizes WAR to XWAR on save"
#[tokio::test]
async fn canonicalizes_war_to_xwar_on_save() {
    let db = fixture_db().await;
    let security = new_security(&db, "KTY", Some("WAR")).await;

    assert_eq!(security.exchange_operating_mic.as_deref(), Some("XWAR"));
}

/// Sure: test/models/security_test.rb: "find_by_ticker_and_exchange upgrades legacy WAR and avoids duplicates"
#[tokio::test]
async fn find_by_ticker_and_exchange_upgrades_legacy_war_and_avoids_duplicates() {
    let db = fixture_db().await;
    let legacy = new_security(&db, "KTY", Some("XWAR")).await;
    set_mic_raw(&db, legacy.id, "WAR").await;

    let found = security::find_by_ticker_and_exchange(&db, "KTY", Some("XWAR"), None, false)
        .await
        .unwrap()
        .expect("found");

    assert_eq!(legacy.id, found.id);
    assert_eq!(
        reload(&db, found.id)
            .await
            .exchange_operating_mic
            .as_deref(),
        Some("XWAR")
    );
}

/// Sure: test/models/security_test.rb: "find_by_ticker_and_exchange upgrades legacy GER to XETR and avoids duplicates"
#[tokio::test]
async fn find_by_ticker_and_exchange_upgrades_legacy_ger_to_xetr_and_avoids_duplicates() {
    let db = fixture_db().await;
    let legacy = new_security(&db, "SXR8.DE", Some("XETR")).await;
    set_mic_raw(&db, legacy.id, "GER").await;

    let found = security::find_by_ticker_and_exchange(&db, "SXR8.DE", Some("XETR"), None, false)
        .await
        .unwrap()
        .expect("found");

    assert_eq!(legacy.id, found.id);
    assert_eq!(
        reload(&db, found.id)
            .await
            .exchange_operating_mic
            .as_deref(),
        Some("XETR")
    );
}

/// Sure: test/models/security_test.rb: "find_by_ticker_and_exchange reuses legacy rows stored under raw EODHD codes"
#[tokio::test]
async fn find_by_ticker_and_exchange_reuses_legacy_rows_stored_under_raw_eodhd_codes() {
    let db = fixture_db().await;
    for (raw, mic) in [
        ("F", "XFRA"),
        ("BR", "XBRU"),
        ("LS", "XLIS"),
        ("VI", "XWBO"),
        ("IR", "XDUB"),
        ("BE", "XBER"),
        ("DU", "XDUS"),
        ("HM", "XHAM"),
        ("HA", "XHAN"),
        ("MU", "XMUN"),
        ("STU", "XSTU"),
    ] {
        let ticker = format!("ABC{raw}");
        let legacy = new_security(&db, &ticker, Some(mic)).await;
        set_mic_raw(&db, legacy.id, raw).await;

        let found = security::find_by_ticker_and_exchange(&db, &ticker, Some(mic), None, false)
            .await
            .unwrap();

        assert_eq!(
            Some(legacy.id),
            found.as_ref().map(|s| s.id),
            "{raw} row should be found for {mic}"
        );
        assert_eq!(
            reload(&db, legacy.id)
                .await
                .exchange_operating_mic
                .as_deref(),
            Some(mic)
        );
    }
}

/// Sure: test/models/security_test.rb: "find_by_ticker_and_exchange upgrades rows stored under Yahoo's Canadian codes"
#[tokio::test]
async fn find_by_ticker_and_exchange_upgrades_rows_stored_under_yahoo_s_canadian_codes() {
    let db = fixture_db().await;
    for (raw, mic) in [("VAN", "XTSX"), ("CNQ", "XCNQ"), ("NEO", "NEOE")] {
        let ticker = format!("ABC{raw}");
        let legacy = new_security(&db, &ticker, Some(mic)).await;
        set_mic_raw(&db, legacy.id, raw).await;

        let found = security::find_by_ticker_and_exchange(&db, &ticker, Some(mic), None, false)
            .await
            .unwrap();

        assert_eq!(
            Some(legacy.id),
            found.as_ref().map(|s| s.id),
            "{raw} row should be found for {mic}"
        );
        assert_eq!(
            reload(&db, legacy.id)
                .await
                .exchange_operating_mic
                .as_deref(),
            Some(mic)
        );
    }
}

/// Sure: test/models/security_test.rb: "cash_for lazily creates a per-account synthetic cash security"
#[tokio::test]
async fn cash_for_lazily_creates_a_per_account_synthetic_cash_security() {
    let db = fixture_db().await;
    let family = common::empty_family();
    let account = create_account(&db, family, "Investment", "USD", 0).await;

    let cash = security::cash_for(&db, account, "USD", None).await.unwrap();

    assert!(cash.kind == "cash");
    assert!(cash.offline);
    assert_eq!(cash.name.as_deref(), Some("Cash"));
    assert!(cash.ticker.contains(&account.to_string().to_uppercase()));
}

/// Sure: test/models/security_test.rb: "cash_for returns the same security on repeated calls"
#[tokio::test]
async fn cash_for_returns_the_same_security_on_repeated_calls() {
    let db = fixture_db().await;
    let family = common::empty_family();
    let account = create_account(&db, family, "Investment", "USD", 0).await;

    let first = security::cash_for(&db, account, "USD", None).await.unwrap();
    let second = security::cash_for(&db, account, "USD", None).await.unwrap();

    assert_eq!(first.id, second.id);
}

/// Sure: test/models/security_test.rb: "standard scope excludes cash securities"
#[tokio::test]
async fn standard_scope_excludes_cash_securities() {
    let db = fixture_db().await;
    let family = common::empty_family();
    let account = create_account(&db, family, "Investment", "USD", 0).await;
    security::cash_for(&db, account, "USD", None).await.unwrap();

    let standard_tickers: Vec<String> =
        sqlx::query_scalar("SELECT ticker FROM securities WHERE kind = 'standard'")
            .fetch_all(&*db)
            .await
            .unwrap();

    assert!(!standard_tickers.contains(&format!("CASH-{}", account.to_string().to_uppercase())));
}

/// Sure: test/models/security_test.rb: "crypto? is true for Binance MIC and false otherwise"
#[test]
fn crypto_is_true_for_binance_mic_and_false_otherwise() {
    assert!(is_crypto(Some(BINANCE_MIC)));
    assert!(!is_crypto(Some("XNAS")));
    assert!(!is_crypto(None));
}

/// Sure: test/models/security_test.rb: "brandfetch_crypto_url uses the /crypto/ route and current size setting"
#[test]
fn brandfetch_crypto_url_uses_the_crypto_route_and_current_size_setting() {
    assert_eq!(
        Some("https://cdn.brandfetch.io/crypto/BTC/icon/fallback/lettermark/w/120/h/120?c=test-client-id".to_string()),
        brandfetch_crypto_url(Some("BTC"), Some("test-client-id"), 120)
    );
}

/// Sure: test/models/security_test.rb: "brandfetch_crypto_url refuses a symbol carrying URL delimiters"
#[test]
fn brandfetch_crypto_url_refuses_a_symbol_carrying_url_delimiters() {
    for symbol in [
        "BTC/../ETH",
        "BTC?c=leak",
        "BTC#frag",
        "BTC ETH",
        "..",
        ".BTC",
        "BTC%2F",
    ] {
        assert_eq!(
            None,
            brandfetch_crypto_url(Some(symbol), Some("test-client-id"), 120),
            "{symbol:?} reached the URL"
        );
    }
}

/// Sure: test/models/security_test.rb: "brandfetch_crypto_url still accepts the punctuation real tickers use"
#[test]
fn brandfetch_crypto_url_still_accepts_the_punctuation_real_tickers_use() {
    for symbol in ["BTC", "USDC.E", "WSTETH", "1INCH", "BTC-B"] {
        assert!(
            brandfetch_crypto_url(Some(symbol), Some("test-client-id"), 120).is_some(),
            "{symbol:?} was refused"
        );
    }
}

/// Sure: test/models/security_test.rb: "brandfetch_crypto_url returns nil when Brandfetch is not configured"
#[test]
fn brandfetch_crypto_url_returns_nil_when_brandfetch_is_not_configured() {
    assert_eq!(None, brandfetch_crypto_url(Some("BTC"), None, 120));
}

#[test]
fn canonical_mic_aliases_are_applied_only_to_legacy_values() {
    assert_eq!(
        canonical_exchange_operating_mic(Some("WAR")).as_deref(),
        Some("XWAR")
    );
    assert_eq!(
        canonical_exchange_operating_mic(Some("XNAS")).as_deref(),
        Some("XNAS")
    );
    assert_eq!(canonical_exchange_operating_mic(None), None);
}
