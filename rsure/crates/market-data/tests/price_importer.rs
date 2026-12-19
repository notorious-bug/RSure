//! Ports of `test/models/security/price/importer_test.rb`: `Security::Price::Importer`.
//!
//! Sure mocks the provider with Mocha. Here [`FakeProvider`] answers every call with one canned
//! answer and records its arguments; each Mocha expectation becomes an assertion on those calls
//! once the import has run. `travel_to` becomes `PriceImporter::with_today`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{Datelike, Duration, NaiveDate, Utc, Weekday};
use kernel::db::Db;
use kernel::models::{Security, SecurityPrice};
use kernel::test_support::{self, TestDb};
use market_data::prices::importer::{
    CARRIED_FORWARD_REFETCH_DAYS, PROVISIONAL_LOOKBACK_DAYS, PriceImporter,
};
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, SecurityInfo, SecurityMatch, SecurityProvider,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
fn ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

fn date(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").expect("date literal")
}

/// `get_provider_fetch_start_date`: the start sent to the provider, a lookback before `start`.
fn fetch_start(start: NaiveDate) -> NaiveDate {
    start - Duration::days(PROVISIONAL_LOOKBACK_DAYS)
}

fn quote(day: NaiveDate, price: i64, currency: &str) -> Price {
    Price {
        symbol: "AAPL".to_string(),
        date: day,
        price: Decimal::from(price),
        currency: currency.to_string(),
        exchange_operating_mic: None,
    }
}

/// The arguments of one `fetch_security_prices` call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    symbol: String,
    exchange_operating_mic: Option<String>,
    start_date: NaiveDate,
    end_date: NaiveDate,
}

fn call(start: NaiveDate, end: NaiveDate) -> Call {
    Call {
        symbol: "AAPL".to_string(),
        exchange_operating_mic: None,
        start_date: start,
        end_date: end,
    }
}

#[derive(Clone)]
enum Answer {
    Prices(Vec<Price>),
    Failure(ProviderError),
}

/// A securities provider that answers every price request with one canned answer and records the
/// requests.
struct FakeProvider {
    name: &'static str,
    max_history_days: Option<i64>,
    answer: Answer,
    calls: Mutex<Vec<Call>>,
}

impl FakeProvider {
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls lock").clone()
    }
}

/// A provider named `mock`, Sure's class name for a Mocha mock.
fn provider(answer: Answer) -> Arc<FakeProvider> {
    fake("mock", None, answer)
}

fn fake(name: &'static str, max_history_days: Option<i64>, answer: Answer) -> Arc<FakeProvider> {
    Arc::new(FakeProvider {
        name,
        max_history_days,
        answer,
        calls: Mutex::new(Vec::new()),
    })
}

fn answering(prices: Vec<Price>) -> Answer {
    Answer::Prices(prices)
}

#[async_trait]
impl SecurityProvider for FakeProvider {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn search_securities(
        &self,
        _symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        Err(ProviderError::new(
            self.name,
            ErrorKind::NotFound,
            "not used",
        ))
    }

    async fn fetch_security_info(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        Err(ProviderError::new(
            self.name,
            ErrorKind::NotFound,
            "not used",
        ))
    }

    async fn fetch_security_price(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        Err(ProviderError::new(
            self.name,
            ErrorKind::NotFound,
            "not used",
        ))
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        self.calls.lock().expect("calls lock").push(Call {
            symbol: symbol.to_string(),
            exchange_operating_mic: exchange_operating_mic.map(str::to_string),
            start_date,
            end_date,
        });
        match &self.answer {
            Answer::Prices(prices) => Ok(prices.clone()),
            Answer::Failure(error) => Err(error.clone()),
        }
    }

    fn max_history_days(&self) -> Option<i64> {
        self.max_history_days
    }
}

// --- database helpers -------------------------------------------------------------------------

async fn new_db() -> TestDb {
    test_support::test_db().await
}

/// `Security.create!(ticker: ...)`.
async fn security(db: &Db, ticker: &str) -> Security {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO securities (ticker, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .fetch_one(db)
    .await
    .expect("security inserted");
    reload(db, id).await
}

/// `@security.reload`.
async fn reload(db: &Db, id: Uuid) -> Security {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("security loaded")
}

/// `@security.update!(first_provider_price_on:, first_provider_price_source:)`.
async fn set_first_provider_price(db: &Db, id: Uuid, on: Option<NaiveDate>, source: Option<&str>) {
    sqlx::query("UPDATE securities SET first_provider_price_on = $2, first_provider_price_source = $3 WHERE id = $1")
        .bind(id)
        .bind(on)
        .bind(source)
        .execute(db)
        .await
        .expect("security updated");
}

async fn first_provider_source(db: &Db, id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT first_provider_price_source FROM securities WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("security source loaded")
}

/// `Security::Price.create!`, with the flags Sure's tests set.
async fn store(
    db: &Db,
    security: &Security,
    day: NaiveDate,
    price: i64,
    currency: &str,
    provisional: bool,
    carried_forward: bool,
) {
    sqlx::query(
        "INSERT INTO security_prices \
           (security_id, date, price, currency, provisional, carried_forward, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now(), now())",
    )
    .bind(security.id)
    .bind(day)
    .bind(Decimal::from(price))
    .bind(currency)
    .bind(provisional)
    .bind(carried_forward)
    .execute(db)
    .await
    .expect("price inserted");
}

async fn store_usd(db: &Db, security: &Security, day: NaiveDate, price: i64) {
    store(db, security, day, price, "USD", false, false).await;
}

/// Every stored price of the security, by date.
async fn prices(db: &Db, security: &Security) -> Vec<SecurityPrice> {
    sqlx::query_as("SELECT * FROM security_prices WHERE security_id = $1 ORDER BY date")
        .bind(security.id)
        .fetch_all(db)
        .await
        .expect("prices loaded")
}

/// The stored prices in `from..=to`, by date.
async fn prices_between(
    db: &Db,
    security: &Security,
    from: NaiveDate,
    to: NaiveDate,
) -> Vec<SecurityPrice> {
    sqlx::query_as(
        "SELECT * FROM security_prices WHERE security_id = $1 AND date BETWEEN $2 AND $3 ORDER BY date",
    )
    .bind(security.id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
    .expect("prices loaded")
}

async fn price_on(db: &Db, security: &Security, day: NaiveDate) -> SecurityPrice {
    sqlx::query_as("SELECT * FROM security_prices WHERE security_id = $1 AND date = $2 LIMIT 1")
        .bind(security.id)
        .bind(day)
        .fetch_one(db)
        .await
        .expect("price stored")
}

async fn price_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM security_prices")
        .fetch_one(db)
        .await
        .expect("count")
}

async fn debug_log_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM debug_log_entries")
        .fetch_one(db)
        .await
        .expect("count")
}

// --- import helpers ---------------------------------------------------------------------------

/// `Security::Price::Importer.new(...).import_provider_prices` with `clear_cache: false`.
async fn import(
    db: &Db,
    security: &Security,
    provider: Arc<FakeProvider>,
    start: NaiveDate,
    end: NaiveDate,
) -> usize {
    PriceImporter::new(security.clone(), provider, start, end, false)
        .import_provider_prices(db)
        .await
        .expect("import runs")
}

async fn import_clearing(
    db: &Db,
    security: &Security,
    provider: Arc<FakeProvider>,
    start: NaiveDate,
    end: NaiveDate,
) -> usize {
    PriceImporter::new(security.clone(), provider, start, end, true)
        .import_provider_prices(db)
        .await
        .expect("import runs")
}

/// An import on a pinned day, as Sure's `travel_to`.
async fn import_on(
    db: &Db,
    security: &Security,
    provider: Arc<FakeProvider>,
    start: NaiveDate,
    end: NaiveDate,
    today: NaiveDate,
) -> usize {
    PriceImporter::with_today(security.clone(), provider, start, end, false, today)
        .import_provider_prices(db)
        .await
        .expect("import runs")
}

/// Arguments of [`import_with`], which stores rows, then imports over them.
#[derive(Default)]
struct ImportWith {
    /// `[date, price, carried_forward]`, stored as USD.
    rows: Vec<(NaiveDate, i64, bool)>,
    /// `None` expects no provider call. Otherwise the provider answers these quotes, once.
    quotes: Option<Vec<(NaiveDate, i64)>>,
    /// The start the provider call must have, before the lookback.
    fetch_from: Option<NaiveDate>,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    /// The row stored as provisional.
    provisional: Option<NaiveDate>,
}

/// Sure's `import_with`: stores the rows, imports from the first (or `start`) to the last (or
/// `end`) row, and checks the provider call the test expects.
async fn import_with(db: &Db, security: &Security, options: ImportWith) -> usize {
    for &(day, price, carried) in &options.rows {
        store(
            db,
            security,
            day,
            price,
            "USD",
            options.provisional == Some(day),
            carried,
        )
        .await;
    }
    let start = options
        .start
        .unwrap_or_else(|| options.rows.first().expect("rows").0);
    let end = options
        .end
        .unwrap_or_else(|| options.rows.last().expect("rows").0);

    let answer = match &options.quotes {
        Some(quotes) => answering(
            quotes
                .iter()
                .map(|&(day, price)| quote(day, price, "USD"))
                .collect(),
        ),
        None => answering(Vec::new()),
    };
    let provider = provider(answer);
    let upserted = import(db, security, provider.clone(), start, end).await;

    match &options.quotes {
        None => assert!(provider.calls().is_empty(), "provider must not be called"),
        Some(_) => {
            let calls = provider.calls();
            assert_eq!(calls.len(), 1, "provider called once");
            if let Some(from) = options.fetch_from {
                assert_eq!(calls[0], call(fetch_start(from), end));
            }
        }
    }
    upserted
}

/// The most recent day satisfying `pred`, at least `at_least` days ago.
fn recent_day(pred: impl Fn(NaiveDate) -> bool, at_least: i64) -> NaiveDate {
    let mut day = ago(at_least);
    while !pred(day) {
        day -= Duration::days(1);
    }
    day
}

fn is_weekday(day: NaiveDate) -> bool {
    !matches!(day.weekday(), Weekday::Sat | Weekday::Sun)
}

/// The last weekday on or before `day`, stepping back from `day - 1`.
fn previous_weekday(day: NaiveDate) -> NaiveDate {
    let mut day = day - Duration::days(1);
    while !is_weekday(day) {
        day -= Duration::days(1);
    }
    day
}

/// The first day from today on that is not a weekend, as Sure's tests pin a weekday.
fn next_weekday() -> NaiveDate {
    let mut day = today();
    while !is_weekday(day) {
        day += Duration::days(1);
    }
    day
}

/// The first Monday on or after today.
fn next_monday() -> NaiveDate {
    let mut day = today();
    while day.weekday() != Weekday::Mon {
        day += Duration::days(1);
    }
    day
}

// --- tests ------------------------------------------------------------------------------------

/// Sure: test/models/security/price/importer_test.rb: "syncs missing prices from provider"
#[tokio::test]
async fn syncs_missing_prices_from_provider() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = ago(2);
    let prov = provider(answering(vec![
        quote(ago(2), 150, "USD"),
        quote(ago(1), 155, "USD"),
        quote(today(), 160, "USD"),
    ]));

    import(&db, &security, prov.clone(), start, today()).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(start), today())]);
    let db_prices = prices_between(&db, &security, start, today()).await;
    assert_eq!(db_prices.len(), 3);
    assert_eq!(
        db_prices.iter().map(|p| p.price).collect::<Vec<_>>(),
        vec![dec(150), dec(155), dec(160)]
    );
}

/// Sure: "syncs diff when some prices already exist"
#[tokio::test]
async fn syncs_diff_when_some_prices_already_exist() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    store_usd(&db, &security, ago(3), 140).await;
    store_usd(&db, &security, ago(2), 145).await;
    let prov = provider(answering(vec![quote(ago(1), 150, "USD")]));

    import(&db, &security, prov.clone(), ago(3), today()).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(ago(1)), today())]);
    let db_prices = prices(&db, &security).await;
    assert_eq!(db_prices.len(), 4);
    assert_eq!(
        db_prices.iter().map(|p| p.price).collect::<Vec<_>>(),
        vec![dec(140), dec(145), dec(150), dec(150)]
    );
}

/// Sure: "no provider calls when all prices exist"
#[tokio::test]
async fn no_provider_calls_when_all_prices_exist() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    for (idx, day) in (0..=3).map(|i| (i, ago(3) + Duration::days(i))) {
        store_usd(&db, &security, day, 100 + idx).await;
    }
    let prov = provider(answering(Vec::new()));

    import(&db, &security, prov.clone(), ago(3), today()).await;

    assert!(prov.calls().is_empty());
}

/// Sure: "logs provider fetch failures to debug log"
#[tokio::test]
async fn logs_provider_fetch_failures_to_debug_log() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let prov = provider(Answer::Failure(ProviderError::new(
        "mock",
        ErrorKind::RateLimit,
        "Rate limit exceeded",
    )));

    let before = debug_log_count(&db).await;
    import(&db, &security, prov, ago(2), today()).await;
    assert_eq!(debug_log_count(&db).await, before + 1);

    let (category, level, message, source, metadata): (String, String, String, String, Value) =
        sqlx::query_as(
            "SELECT category, level, message, source, metadata FROM debug_log_entries \
             ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&*db)
        .await
        .expect("entry");
    assert_eq!(category, "security_price_fetch");
    assert_eq!(level, "warn");
    assert_eq!(message, "Could not fetch prices for ticker");
    assert_eq!(source, "Security::Price::Importer");
    assert_eq!(metadata["security_id"], json!(security.id));
    assert_eq!(metadata["ticker"], json!(security.ticker));
    assert_eq!(metadata["provider_error"], json!("Rate limit exceeded"));
}

/// Sure: "writes post-listing prices when holding predates provider history"
#[tokio::test]
async fn writes_post_listing_prices_when_holding_predates_provider_history() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    let listing = date("2020-01-03");
    let end = listing + Duration::days(2);
    let prov = provider(answering(vec![
        quote(listing, 6568, "EUR"),
        quote(listing + Duration::days(1), 6700, "EUR"),
        quote(end, 6800, "EUR"),
    ]));

    let upserted = import(&db, &security, prov.clone(), start, end).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(start), end)]);
    let db_prices = prices(&db, &security).await;
    assert_eq!(db_prices.len(), 3);
    assert_eq!(
        db_prices.iter().map(|p| p.date).collect::<Vec<_>>(),
        vec![listing, listing + Duration::days(1), end]
    );
    assert_eq!(
        db_prices.iter().map(|p| p.price).collect::<Vec<_>>(),
        vec![dec(6568), dec(6700), dec(6800)]
    );
    assert!(db_prices.iter().all(|p| p.currency == "EUR"));
    assert_eq!(
        prices_between(&db, &security, start, listing - Duration::days(1))
            .await
            .len(),
        0
    );
    assert_eq!(upserted, 3);
    assert_eq!(
        reload(&db, security.id).await.first_provider_price_on,
        Some(listing)
    );
}

/// Sure: "the keyless substitute records first_provider_price_on with its source"
#[tokio::test]
async fn the_keyless_substitute_records_first_provider_price_on_with_its_source() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    let listing = date("2020-01-03");
    let prov = fake(
        "yahoo_finance",
        None,
        answering(vec![
            quote(listing, 6568, "EUR"),
            quote(listing + Duration::days(1), 6700, "EUR"),
        ]),
    );

    import(&db, &security, prov, start, listing + Duration::days(1)).await;

    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(listing));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("yahoo_finance")
    );
}

/// Sure: "a date another provider recorded does not clamp the current provider"
#[tokio::test]
async fn a_date_another_provider_recorded_does_not_clamp_the_current_provider() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let listing = date("2020-01-03");
    let end = listing + Duration::days(2);
    set_first_provider_price(&db, security.id, Some(listing), Some("yahoo_finance")).await;
    let security = reload(&db, security.id).await;
    for offset in 0..=2 {
        store(
            &db,
            &security,
            listing + Duration::days(offset),
            6568,
            "EUR",
            false,
            false,
        )
        .await;
    }
    let prov = provider(answering(Vec::new()));

    import(&db, &security, prov.clone(), date("2018-06-15"), end).await;

    assert_eq!(prov.calls().len(), 1);
}

/// Sure: "a later first date from a different provider replaces the stored one"
#[tokio::test]
async fn a_later_first_date_from_a_different_provider_replaces_the_stored_one() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let stored = date("2020-01-03");
    let listing = date("2021-01-04");
    set_first_provider_price(&db, security.id, Some(stored), Some("yahoo_finance")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(listing, 50, "USD"),
        quote(listing + Duration::days(1), 51, "USD"),
    ]));

    import(
        &db,
        &security,
        prov.clone(),
        date("2018-06-15"),
        listing + Duration::days(1),
    )
    .await;

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(listing));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("mock")
    );
}

/// Sure: "a full backfill clears a first date another provider recorded"
#[tokio::test]
async fn a_full_backfill_clears_a_first_date_another_provider_recorded() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    set_first_provider_price(
        &db,
        security.id,
        Some(date("2020-01-03")),
        Some("yahoo_finance"),
    )
    .await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(start, 50, "USD"),
        quote(start + Duration::days(1), 51, "USD"),
    ]));

    import(&db, &security, prov, start, start + Duration::days(1)).await;

    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, None);
    assert_eq!(first_provider_source(&db, security.id).await, None);
}

/// Sure: "a full backfill keeps a first date the current provider recorded"
#[tokio::test]
async fn a_full_backfill_keeps_a_first_date_the_current_provider_recorded() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    let listing = date("2020-01-03");
    set_first_provider_price(&db, security.id, Some(listing), Some("mock")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(listing, 50, "USD"),
        quote(listing + Duration::days(1), 51, "USD"),
    ]));

    import(&db, &security, prov, start, listing + Duration::days(1)).await;

    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(listing));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("mock")
    );
}

/// Sure: "an import that only fills a recent window keeps another provider's first date"
#[tokio::test]
async fn an_import_that_only_fills_a_recent_window_keeps_another_provider_s_first_date() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    let end = date("2020-06-15");
    let window_start = end - Duration::days(10);
    set_first_provider_price(
        &db,
        security.id,
        Some(date("2020-01-03")),
        Some("yahoo_finance"),
    )
    .await;
    let security = reload(&db, security.id).await;
    store_usd(&db, &security, window_start - Duration::days(5), 40).await;
    let prov = fake(
        "mock",
        Some(10),
        answering(vec![
            quote(window_start, 50, "USD"),
            quote(window_start + Duration::days(1), 51, "USD"),
        ]),
    );

    import(&db, &security, prov.clone(), start, end).await;

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(date("2020-01-03")));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("yahoo_finance")
    );
}

/// Sure: "an import anchored at the start keeps the current provider's own first date"
#[tokio::test]
async fn an_import_anchored_at_the_start_keeps_the_current_provider_s_own_first_date() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let listing = date("2020-01-03");
    set_first_provider_price(&db, security.id, Some(listing), Some("mock")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(listing, 50, "USD"),
        quote(listing + Duration::days(1), 51, "USD"),
    ]));

    import(
        &db,
        &security,
        prov.clone(),
        listing,
        listing + Duration::days(1),
    )
    .await;

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(listing));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("mock")
    );
}

/// Sure: "a refresh that starts after another provider's first date keeps it"
#[tokio::test]
async fn a_refresh_that_starts_after_another_provider_s_first_date_keeps_it() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let first_on = date("2020-01-03");
    let refresh_start = first_on + Duration::days(60);
    set_first_provider_price(&db, security.id, Some(first_on), Some("yahoo_finance")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(refresh_start, 50, "USD"),
        quote(refresh_start + Duration::days(1), 51, "USD"),
    ]));

    PriceImporter::new(
        security.clone(),
        prov.clone(),
        refresh_start,
        refresh_start + Duration::days(1),
        true,
    )
    .import_provider_prices(&db)
    .await
    .expect("import runs");

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(first_on));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("yahoo_finance")
    );
}

/// Sure: "an import that starts after another provider's first date keeps it"
#[tokio::test]
async fn an_import_that_starts_after_another_provider_s_first_date_keeps_it() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let first_on = date("2020-01-03");
    set_first_provider_price(&db, security.id, Some(first_on), Some("yahoo_finance")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![quote(date("2026-11-20"), 50, "USD")]));

    import(
        &db,
        &security,
        prov.clone(),
        date("2026-11-10"),
        date("2026-11-20"),
    )
    .await;

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(first_on));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("yahoo_finance")
    );
}

/// Sure: "a capped import with no earlier price keeps another provider's first date"
#[tokio::test]
async fn a_capped_import_with_no_earlier_price_keeps_another_provider_s_first_date() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let end = date("2020-06-15");
    let window_start = end - Duration::days(10);
    set_first_provider_price(
        &db,
        security.id,
        Some(date("2020-01-03")),
        Some("yahoo_finance"),
    )
    .await;
    let security = reload(&db, security.id).await;
    let prov = fake(
        "mock",
        Some(10),
        answering(vec![quote(window_start, 50, "USD")]),
    );

    import(&db, &security, prov.clone(), date("2018-06-15"), end).await;

    assert_eq!(prov.calls().len(), 1);
    let reloaded = reload(&db, security.id).await;
    assert_eq!(reloaded.first_provider_price_on, Some(date("2020-01-03")));
    assert_eq!(
        first_provider_source(&db, security.id).await.as_deref(),
        Some("yahoo_finance")
    );
}

/// Sure: "an import anchored on another provider's first date clears it"
#[tokio::test]
async fn an_import_anchored_on_another_provider_s_first_date_clears_it() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let first_on = date("2020-01-03");
    set_first_provider_price(&db, security.id, Some(first_on), Some("yahoo_finance")).await;
    let security = reload(&db, security.id).await;
    let prov = provider(answering(vec![
        quote(first_on, 50, "USD"),
        quote(first_on + Duration::days(1), 51, "USD"),
    ]));

    PriceImporter::new(
        security.clone(),
        prov,
        first_on,
        first_on + Duration::days(1),
        true,
    )
    .import_provider_prices(&db)
    .await
    .expect("import runs");

    assert_eq!(reload(&db, security.id).await.first_provider_price_on, None);
}

/// Sure: "prices stored in two currencies on one day do not count as two days"
#[tokio::test]
async fn prices_stored_in_two_currencies_on_one_day_do_not_count_as_two_days() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let day1 = date("2024-03-04");
    for offset in 0..=1 {
        let day = day1 + Duration::days(offset);
        store(&db, &security, day, 100, "USD", false, false).await;
        store(&db, &security, day, 150, "AUD", false, false).await;
    }
    let prov = provider(answering(vec![
        quote(day1 + Duration::days(2), 110, "USD"),
        quote(day1 + Duration::days(3), 120, "USD"),
    ]));

    import(&db, &security, prov, day1, day1 + Duration::days(3)).await;

    let stored: Vec<SecurityPrice> = prices_between(
        &db,
        &security,
        day1 + Duration::days(2),
        day1 + Duration::days(3),
    )
    .await
    .into_iter()
    .filter(|p| p.currency == "USD")
    .collect();
    assert_eq!(
        stored.iter().map(|p| p.price).collect::<Vec<_>>(),
        vec![dec(110), dec(120)]
    );
}

/// Sure: "pre-listing fallback picks earliest VALID provider row, skipping nil/zero leaders"
///
/// Sure's leading row has a nil price as well as a zero. A `Price` always carries a decimal here,
/// so the nil case cannot occur and the second leader is a zero too.
#[tokio::test]
async fn pre_listing_fallback_picks_earliest_valid_provider_row_skipping_nil_zero_leaders() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = date("2018-06-15");
    let listing = date("2020-01-03");
    let end = listing + Duration::days(3);
    let prov = provider(answering(vec![
        quote(listing, 0, "EUR"),
        quote(listing + Duration::days(1), 0, "EUR"),
        quote(listing + Duration::days(2), 6700, "EUR"),
        quote(end, 6800, "EUR"),
    ]));

    let upserted = import(&db, &security, prov.clone(), start, end).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(start), end)]);
    let db_prices = prices(&db, &security).await;
    assert_eq!(db_prices.len(), 2);
    assert_eq!(
        db_prices.iter().map(|p| p.date).collect::<Vec<_>>(),
        vec![listing + Duration::days(2), end]
    );
    assert_eq!(
        db_prices.iter().map(|p| p.price).collect::<Vec<_>>(),
        vec![dec(6700), dec(6800)]
    );
    assert_eq!(upserted, 2);
    assert_eq!(
        reload(&db, security.id).await.first_provider_price_on,
        Some(listing + Duration::days(2))
    );
}

/// Sure: "first_provider_price_on is moved earlier when provider extends backward coverage"
#[tokio::test]
async fn first_provider_price_on_is_moved_earlier_when_provider_extends_backward_coverage() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    set_first_provider_price(&db, security.id, Some(date("2024-10-01")), None).await;
    let security = reload(&db, security.id).await;
    let start = date("2018-06-15");
    let earlier = date("2020-01-03");
    let end = earlier + Duration::days(2);
    let prov = provider(answering(vec![
        quote(earlier, 6568, "EUR"),
        quote(earlier + Duration::days(1), 6700, "EUR"),
        quote(end, 6800, "EUR"),
    ]));

    PriceImporter::new(security.clone(), prov.clone(), start, end, true)
        .import_provider_prices(&db)
        .await
        .expect("import runs");

    assert_eq!(prov.calls(), vec![call(fetch_start(start), end)]);
    assert_eq!(
        reload(&db, security.id).await.first_provider_price_on,
        Some(earlier)
    );
}

/// Sure: "first_provider_price_on is NOT moved forward when provider shrinks coverage"
#[tokio::test]
async fn first_provider_price_on_is_not_moved_forward_when_provider_shrinks_coverage() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    set_first_provider_price(&db, security.id, Some(date("2020-01-03")), None).await;
    let security = reload(&db, security.id).await;
    let start = date("2018-06-15");
    let later = date("2022-06-01");
    let end = later + Duration::days(2);
    let prov = provider(answering(vec![
        quote(later, 20000, "EUR"),
        quote(later + Duration::days(1), 20500, "EUR"),
        quote(end, 21000, "EUR"),
    ]));

    PriceImporter::new(security.clone(), prov.clone(), start, end, true)
        .import_provider_prices(&db)
        .await
        .expect("import runs");

    assert_eq!(prov.calls(), vec![call(fetch_start(start), end)]);
    assert_eq!(
        reload(&db, security.id).await.first_provider_price_on,
        Some(date("2020-01-03"))
    );
}

/// Sure: "incremental sync on pre-listing holding does NOT re-fetch pre-listing window"
#[tokio::test]
async fn incremental_sync_on_pre_listing_holding_does_not_re_fetch_pre_listing_window() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let pinned = date("2024-06-01");
    let listing = date("2024-05-25");
    let start = date("2018-06-15");
    set_first_provider_price(&db, security.id, Some(listing), None).await;
    let security = reload(&db, security.id).await;
    let mut day = listing;
    while day <= pinned - Duration::days(1) {
        store(&db, &security, day, 6568, "EUR", false, false).await;
        day += Duration::days(1);
    }
    let prov = provider(answering(vec![quote(pinned, 70_000, "EUR")]));

    let upserted = import_on(&db, &security, prov.clone(), start, pinned, pinned).await;

    // The provider is asked from the clamped start less the lookback, not from the pre-listing start.
    assert_eq!(
        prov.calls(),
        vec![call(
            pinned - Duration::days(PROVISIONAL_LOOKBACK_DAYS),
            pinned
        )]
    );
    // Only today's row is upserted, not the full listing..end range.
    assert_eq!(upserted, 1);
}

/// Sure: "skips re-sync for pre-listing holding once first_provider_price_on is set"
#[tokio::test]
async fn skips_re_sync_for_pre_listing_holding_once_first_provider_price_on_is_set() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let listing = date("2020-01-03");
    let end = listing + Duration::days(2);
    set_first_provider_price(&db, security.id, Some(listing), None).await;
    let security = reload(&db, security.id).await;
    for offset in 0..=2 {
        store(
            &db,
            &security,
            listing + Duration::days(offset),
            6568,
            "EUR",
            false,
            false,
        )
        .await;
    }
    let prov = provider(answering(Vec::new()));

    let result = import(&db, &security, prov.clone(), date("2018-06-15"), end).await;

    assert!(prov.calls().is_empty());
    assert_eq!(result, 0);
}

/// Sure: "full upsert if clear_cache is true"
#[tokio::test]
async fn full_upsert_if_clear_cache_is_true() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    for offset in 0..=2 {
        store_usd(&db, &security, ago(2) + Duration::days(offset), 100).await;
    }
    let prov = provider(answering(vec![
        quote(ago(2), 150, "USD"),
        quote(ago(1), 155, "USD"),
        quote(today(), 160, "USD"),
    ]));

    import_clearing(&db, &security, prov.clone(), ago(2), today()).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(ago(2)), today())]);
    assert_eq!(
        prices(&db, &security)
            .await
            .iter()
            .map(|p| p.price)
            .collect::<Vec<_>>(),
        vec![dec(150), dec(155), dec(160)]
    );
}

/// Sure: "clear_cache keeps stored prices from before the provider's first price"
#[tokio::test]
async fn clear_cache_keeps_stored_prices_from_before_the_provider_s_first_price() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    store_usd(&db, &security, ago(10), 90).await;
    store_usd(&db, &security, ago(9), 95).await;
    store_usd(&db, &security, ago(1), 100).await;
    let prov = provider(answering(vec![
        quote(ago(1), 155, "USD"),
        quote(today(), 160, "USD"),
    ]));

    import_clearing(&db, &security, prov.clone(), ago(10), today()).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(ago(10)), today())]);
    let stored: std::collections::BTreeMap<NaiveDate, Decimal> = prices(&db, &security)
        .await
        .into_iter()
        .map(|p| (p.date, p.price))
        .collect();
    assert_eq!(stored[&ago(10)], dec(90));
    assert_eq!(stored[&ago(9)], dec(95));
    assert_eq!(stored[&ago(8)], dec(95));
    assert_eq!(stored[&ago(1)], dec(155));
    assert_eq!(stored[&today()], dec(160));
}

/// Sure: "clamps end_date to today when future date is provided"
#[tokio::test]
async fn clamps_end_date_to_today_when_future_date_is_provided() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let prov = provider(answering(vec![quote(today(), 165, "USD")]));

    import(
        &db,
        &security,
        prov.clone(),
        today(),
        today() + Duration::days(3),
    )
    .await;

    assert_eq!(prov.calls(), vec![call(fetch_start(today()), today())]);
    assert_eq!(price_count(&db).await, 1);
}

/// Sure: "marks prices as not provisional when from provider"
#[tokio::test]
async fn marks_prices_as_not_provisional_when_from_provider() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let prov = provider(answering(vec![
        quote(ago(1), 150, "USD"),
        quote(today(), 155, "USD"),
    ]));

    import(&db, &security, prov.clone(), ago(1), today()).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(ago(1)), today())]);
    assert!(prices(&db, &security).await.iter().all(|p| !p.provisional));
}

/// Sure: "marks gap-filled weekend prices as provisional"
#[tokio::test]
async fn marks_gap_filled_weekend_prices_as_provisional() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let saturday = recent_day(|d| d.weekday() == Weekday::Sat, 0);
    let friday = saturday - Duration::days(1);
    let prov = provider(answering(vec![quote(friday, 150, "USD")]));

    import(&db, &security, prov.clone(), friday, saturday).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(friday), saturday)]);
    assert!(price_on(&db, &security, saturday).await.provisional);
}

/// Sure: "marks gap-filled recent weekday prices as provisional"
#[tokio::test]
async fn marks_gap_filled_recent_weekday_prices_as_provisional() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let weekday = recent_day(is_weekday, 1);
    let start = previous_weekday(weekday);
    let prov = provider(answering(vec![quote(start, 150, "USD")]));

    import(&db, &security, prov.clone(), start, weekday).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(start), weekday)]);
    let weekday_price = price_on(&db, &security, weekday).await;
    if weekday >= ago(3) {
        assert!(
            weekday_price.provisional,
            "gap-filled recent weekday price should be provisional"
        );
    } else {
        assert!(
            !weekday_price.provisional,
            "gap-filled old weekday price should not be provisional"
        );
    }
}

/// Sure: "retries fetch when refetchable provisional prices exist"
#[tokio::test]
async fn retries_fetch_when_refetchable_provisional_prices_exist() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let pinned = next_weekday();
    store(&db, &security, pinned, 100, "USD", true, false).await;
    let prov = provider(answering(vec![quote(pinned, 165, "USD")]));

    import_on(&db, &security, prov.clone(), pinned, pinned, pinned).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(pinned), pinned)]);
    let db_price = price_on(&db, &security, pinned).await;
    assert_eq!(
        db_price.price,
        dec(165),
        "price should be updated from provider"
    );
    assert!(
        !db_price.provisional,
        "price should no longer be provisional"
    );
}

/// Sure: "skips fetch when all prices are non-provisional"
#[tokio::test]
async fn skips_fetch_when_all_prices_are_non_provisional() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    for offset in 0..=3 {
        store(
            &db,
            &security,
            ago(3) + Duration::days(offset),
            100 + offset,
            "USD",
            false,
            false,
        )
        .await;
    }
    let prov = provider(answering(Vec::new()));

    import(&db, &security, prov.clone(), ago(3), today()).await;

    assert!(prov.calls().is_empty());
}

/// Sure: "does not mark old gap-filled prices as provisional"
#[tokio::test]
async fn does_not_mark_old_gap_filled_prices_as_provisional() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let old = recent_day(is_weekday, 10);
    let start = previous_weekday(old);
    let prov = provider(answering(vec![quote(start, 150, "USD")]));

    import(&db, &security, prov.clone(), start, old).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(start), old)]);
    assert!(!price_on(&db, &security, old).await.provisional);
}

/// Sure: "an old gap-filled price is carried forward, the quote it repeats is not"
#[tokio::test]
async fn an_old_gap_filled_price_is_carried_forward_the_quote_it_repeats_is_not() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = ago(20);
    let end = start + Duration::days(2);
    let prov = provider(answering(vec![quote(start, 150, "USD")]));

    import(&db, &security, prov.clone(), start, end).await;

    assert_eq!(prov.calls().len(), 1);
    let rows: Vec<(NaiveDate, bool, bool)> = prices(&db, &security)
        .await
        .iter()
        .map(|p| (p.date, p.carried_forward, p.provisional))
        .collect();
    assert_eq!(
        rows,
        vec![
            (start, false, false),
            (start + Duration::days(1), true, false),
            (end, true, false),
        ],
        "the filled days are carried forward though too old to be provisional"
    );
}

/// Sure: "a stored price the provider has no quote for is not marked carried forward"
#[tokio::test]
async fn a_stored_price_the_provider_has_no_quote_for_is_not_marked_carried_forward() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = ago(20);
    let user_date = start + Duration::days(1);
    let end = start + Duration::days(2);
    store_usd(&db, &security, user_date, 120).await;
    let prov = provider(answering(vec![quote(start, 150, "USD")]));

    import(&db, &security, prov.clone(), start, end).await;

    assert_eq!(prov.calls().len(), 1);
    let kept = price_on(&db, &security, user_date).await;
    let filled = price_on(&db, &security, end).await;
    assert_eq!(
        (kept.price, kept.carried_forward),
        (dec(120), false),
        "the stored price is kept as a real one"
    );
    assert_eq!(
        (filled.price, filled.carried_forward),
        (dec(120), true),
        "the day after repeats it"
    );
}

/// Sure: "a carried-forward price the provider later quotes is no longer carried forward"
#[tokio::test]
async fn a_carried_forward_price_the_provider_later_quotes_is_no_longer_carried_forward() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let pinned = next_weekday();
    store(&db, &security, pinned, 100, "USD", true, true).await;
    let prov = provider(answering(vec![quote(pinned, 165, "USD")]));

    import_on(&db, &security, prov.clone(), pinned, pinned, pinned).await;

    assert_eq!(prov.calls(), vec![call(fetch_start(pinned), pinned)]);
    let price = price_on(&db, &security, pinned).await;
    assert_eq!(
        (price.price, price.provisional, price.carried_forward),
        (dec(165), false, false)
    );
}

/// Sure: "a fill anchors on the last real quote, not a carried-forward one"
#[tokio::test]
async fn a_fill_anchors_on_the_last_real_quote_not_a_carried_forward_one() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let quote_date = ago(20);
    store_usd(&db, &security, quote_date, 110).await;
    store(
        &db,
        &security,
        quote_date + Duration::days(1),
        100,
        "USD",
        false,
        true,
    )
    .await;
    let end = quote_date + Duration::days(4);
    let prov = provider(answering(vec![quote(end, 130, "USD")]));

    import(&db, &security, prov, quote_date, end).await;

    let filled: Vec<Decimal> = prices_between(&db, &security, quote_date + Duration::days(2), end)
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(filled, vec![dec(110), dec(110), dec(130)]);
}

/// Sure: "a fill with only carried-forward prices before it anchors on the latest one"
#[tokio::test]
async fn a_fill_with_only_carried_forward_prices_before_it_anchors_on_the_latest_one() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let first_date = ago(40);
    store(&db, &security, first_date, 100, "USD", false, true).await;
    store(
        &db,
        &security,
        first_date + Duration::days(1),
        105,
        "USD",
        false,
        true,
    )
    .await;
    let end = first_date + Duration::days(4);
    let prov = provider(answering(vec![quote(end, 130, "USD")]));

    import(&db, &security, prov, first_date, end).await;

    let filled: Vec<Decimal> = prices_between(&db, &security, first_date + Duration::days(2), end)
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(filled, vec![dec(105), dec(105), dec(130)]);
    assert_eq!(
        reload(&db, security.id).await.first_provider_price_on,
        None,
        "the stored history is not treated as pre-listing"
    );
}

/// Sure: "a carried-forward tail is replaced by a quote the provider publishes later"
#[tokio::test]
async fn a_carried_forward_tail_is_replaced_by_a_quote_the_provider_publishes_later() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let saturday = recent_day(|d| d.weekday() == Weekday::Sat, 8);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![
                (saturday - Duration::days(1), 100, false),
                (saturday, 100, true),
            ],
            quotes: Some(vec![(saturday, 104)]),
            fetch_from: Some(saturday),
            ..Default::default()
        },
    )
    .await;

    let price = price_on(&db, &security, saturday).await;
    assert_eq!((price.price, price.carried_forward), (dec(104), false));
}

/// Sure: "a carried weekday before later quotes, a holiday, is not asked for again"
#[tokio::test]
async fn a_carried_weekday_before_later_quotes_a_holiday_is_not_asked_for_again() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let monday = recent_day(|d| d.weekday() == Weekday::Mon, 14);
    let rows = (0..=4)
        .map(|day| (monday + Duration::days(day), 100, day == 2))
        .collect();
    import_with(
        &db,
        &security,
        ImportWith {
            rows,
            quotes: None,
            ..Default::default()
        },
    )
    .await;
}

/// Sure: "a carried Friday before the next quote is settled"
#[tokio::test]
async fn a_carried_friday_before_the_next_quote_is_settled() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let thursday = recent_day(|d| d.weekday() == Weekday::Thu, 14);
    let rows = vec![
        (thursday, 100, false),
        (thursday + Duration::days(1), 100, true),
        (thursday + Duration::days(2), 100, true),
        (thursday + Duration::days(3), 101, false),
    ];
    import_with(
        &db,
        &security,
        ImportWith {
            rows,
            quotes: None,
            ..Default::default()
        },
    )
    .await;
}

/// Sure: "a provisional weekend price older than the lookback is not asked for again"
#[tokio::test]
async fn a_provisional_weekend_price_older_than_the_lookback_is_not_asked_for_again() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let saturday = recent_day(|d| d.weekday() == Weekday::Sat, 8);
    let rows = (-1..=2)
        .map(|day| (saturday + Duration::days(day), 100, day == 0))
        .collect();
    import_with(
        &db,
        &security,
        ImportWith {
            rows,
            quotes: None,
            provisional: Some(saturday),
            ..Default::default()
        },
    )
    .await;
}

/// Sure: "the tail is asked for only within the refetch window, and the days after a new quote follow it"
#[tokio::test]
async fn the_tail_is_asked_for_only_within_the_refetch_window_and_the_days_after_a_new_quote_follow_it()
 {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let window = CARRIED_FORWARD_REFETCH_DAYS;
    let last_quote = ago(window + 5);
    let outside = ago(window + 2);
    let inside = ago(window - 1);
    let rows = (0..=(window + 5))
        .map(|offset| {
            let day = last_quote + Duration::days(offset);
            (day, 100, day != last_quote)
        })
        .collect();

    import_with(
        &db,
        &security,
        ImportWith {
            rows,
            quotes: Some(vec![(outside, 90), (inside, 110)]),
            fetch_from: Some(ago(window)),
            end: Some(today()),
            ..Default::default()
        },
    )
    .await;

    let mut actual = Vec::new();
    for day in [outside, inside, today()] {
        let p = price_on(&db, &security, day).await;
        actual.push((p.price, p.carried_forward));
    }
    assert_eq!(
        actual,
        vec![(dec(100), true), (dec(110), false), (dec(110), true)]
    );
}

/// Sure: "carried prices an import passes through follow a corrected price before them"
#[tokio::test]
async fn carried_prices_an_import_passes_through_follow_a_corrected_price_before_them() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let monday = recent_day(|d| d.weekday() == Weekday::Mon, 8);
    let wednesday = monday - Duration::days(5);
    let thursday = monday - Duration::days(4);
    let friday = monday - Duration::days(3);
    let stored = vec![
        (thursday, 100, false),
        (friday, 100, true),
        (friday + Duration::days(1), 100, true),
        (friday + Duration::days(2), 100, true),
        (monday, 100, false),
    ];
    import_with(
        &db,
        &security,
        ImportWith {
            rows: stored,
            quotes: Some(vec![(wednesday, 100), (thursday, 100), (friday, 110)]),
            start: Some(wednesday),
            ..Default::default()
        },
    )
    .await;

    let rows: Vec<(Decimal, bool)> = prices_between(&db, &security, friday, monday)
        .await
        .iter()
        .map(|p| (p.price, p.carried_forward))
        .collect();
    assert_eq!(
        rows,
        vec![
            (dec(110), false),
            (dec(110), true),
            (dec(110), true),
            (dec(100), false)
        ]
    );
}

/// Sure: "a stored real quote survives a contradicting provider quote"
#[tokio::test]
async fn a_stored_real_quote_survives_a_contradicting_provider_quote() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let tail = recent_day(|d| d.weekday() == Weekday::Tue, 8);
    let real = tail - Duration::days(1);
    let start = tail - Duration::days(2);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(real, 120, false), (tail, 100, true)],
            quotes: Some(vec![(start, 100), (real, 999), (tail, 104)]),
            start: Some(start),
            ..Default::default()
        },
    )
    .await;

    let values: Vec<Decimal> = prices_between(&db, &security, real, tail)
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(values, vec![dec(120), dec(104)]);
}

/// Sure: "a refetched tail anchors on the stored real quote, not a contradicting provider close"
#[tokio::test]
async fn a_refetched_tail_anchors_on_the_stored_real_quote_not_a_contradicting_provider_close() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(9);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(real, 120, false), (real + Duration::days(1), 120, true)],
            quotes: Some(vec![(real, 100)]),
            ..Default::default()
        },
    )
    .await;

    let values: Vec<Decimal> = prices(&db, &security)
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(values, vec![dec(120), dec(120)]);
}

/// Sure: "a refetched tail does not anchor on a stored zero"
#[tokio::test]
async fn a_refetched_tail_does_not_anchor_on_a_stored_zero() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(10);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![
                (real, 120, false),
                (real + Duration::days(1), 0, false),
                (real + Duration::days(2), 120, true),
            ],
            quotes: Some(vec![(real, 100)]),
            ..Default::default()
        },
    )
    .await;

    assert_eq!(
        price_on(&db, &security, real + Duration::days(2))
            .await
            .price,
        dec(120)
    );
}

/// Sure: "an import starting on a carried day anchors on the stored real quote before it"
#[tokio::test]
async fn an_import_starting_on_a_carried_day_anchors_on_the_stored_real_quote_before_it() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(9);
    store_usd(&db, &security, real, 120).await;
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(real + Duration::days(1), 120, true)],
            quotes: Some(vec![(real, 100)]),
            ..Default::default()
        },
    )
    .await;

    assert_eq!(
        price_on(&db, &security, real + Duration::days(1))
            .await
            .price,
        dec(120)
    );
}

/// Sure: "an import starting on a carried day takes the provider's quote for that day"
#[tokio::test]
async fn an_import_starting_on_a_carried_day_takes_the_provider_s_quote_for_that_day() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(9);
    store_usd(&db, &security, real, 120).await;
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(real + Duration::days(1), 120, true)],
            quotes: Some(vec![(real, 100), (real + Duration::days(1), 104)]),
            ..Default::default()
        },
    )
    .await;

    let price = price_on(&db, &security, real + Duration::days(1)).await;
    assert_eq!((price.price, price.carried_forward), (dec(104), false));
}

/// Sure: "a stored zero does not settle the carried price before it"
#[tokio::test]
async fn a_stored_zero_does_not_settle_the_carried_price_before_it() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(20);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![
                (real, 120, false),
                (real + Duration::days(1), 120, true),
                (real + Duration::days(2), 0, false),
            ],
            quotes: Some(vec![(real + Duration::days(1), 125)]),
            ..Default::default()
        },
    )
    .await;

    let price = price_on(&db, &security, real + Duration::days(1)).await;
    assert_eq!((price.price, price.carried_forward), (dec(125), false));
}

/// Sure: "a refetched tail does not anchor on a stored quote in another currency"
#[tokio::test]
async fn a_refetched_tail_does_not_anchor_on_a_stored_quote_in_another_currency() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(9);
    store(&db, &security, real, 90, "EUR", false, false).await;
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(real + Duration::days(1), 120, true)],
            quotes: Some(vec![(real - Duration::days(1), 100)]),
            start: Some(real),
            ..Default::default()
        },
    )
    .await;

    let price = price_on(&db, &security, real + Duration::days(1)).await;
    assert_eq!((price.price, price.currency.as_str()), (dec(100), "USD"));
}

/// Sure: "a refetched tail anchors on a provider close newer than the stored real quote"
#[tokio::test]
async fn a_refetched_tail_anchors_on_a_provider_close_newer_than_the_stored_real_quote() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let real = ago(40);
    let mut rows = vec![(real, 120, false)];
    rows.extend((1..=11).map(|day| (real + Duration::days(day), 120, true)));
    import_with(
        &db,
        &security,
        ImportWith {
            rows,
            quotes: Some(vec![(ago(31), 130)]),
            ..Default::default()
        },
    )
    .await;

    let tail: Vec<Decimal> = prices_between(&db, &security, ago(30), today())
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(tail, vec![dec(130), dec(130)]);
}

/// Sure: "a first import fills from a carried price at its start date"
#[tokio::test]
async fn a_first_import_fills_from_a_carried_price_at_its_start_date() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let start = recent_day(|d| d.weekday() == Weekday::Tue, 10);
    import_with(
        &db,
        &security,
        ImportWith {
            rows: vec![(start, 100, true)],
            quotes: Some(vec![(start + Duration::days(3), 130)]),
            end: Some(start + Duration::days(3)),
            ..Default::default()
        },
    )
    .await;

    let values: Vec<Decimal> = prices(&db, &security)
        .await
        .iter()
        .map(|p| p.price)
        .collect();
    assert_eq!(values, vec![dec(100), dec(100), dec(100), dec(130)]);
    assert_eq!(reload(&db, security.id).await.first_provider_price_on, None);
}

/// Sure: "provisional weekend prices get fixed via cascade from Friday"
#[tokio::test]
async fn provisional_weekend_prices_get_fixed_via_cascade_from_friday() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let pinned = next_monday();
    let friday = pinned - Duration::days(3);
    let saturday = pinned - Duration::days(2);
    let sunday = pinned - Duration::days(1);
    // Stale weekend rows with wrong values, which the cascade must replace.
    store(&db, &security, saturday, 50, "USD", true, false).await;
    store(&db, &security, sunday, 50, "USD", true, false).await;
    let prov = provider(answering(vec![
        quote(friday, 150, "USD"),
        quote(pinned, 155, "USD"),
    ]));

    import_on(&db, &security, prov.clone(), friday, pinned, pinned).await;

    assert_eq!(prov.calls().len(), 1);
    let friday_price = price_on(&db, &security, friday).await;
    assert_eq!(friday_price.price, dec(150));
    assert!(
        !friday_price.provisional,
        "Friday should not be provisional (real price)"
    );

    let saturday_price = price_on(&db, &security, saturday).await;
    assert_eq!(
        saturday_price.price,
        dec(150),
        "Saturday should use Friday's price via cascade"
    );
    assert!(
        saturday_price.provisional,
        "Saturday should be provisional (gap-filled)"
    );

    let sunday_price = price_on(&db, &security, sunday).await;
    assert_eq!(
        sunday_price.price,
        dec(150),
        "Sunday should use Friday's price via cascade"
    );
    assert!(
        sunday_price.provisional,
        "Sunday should be provisional (gap-filled)"
    );

    let monday_price = price_on(&db, &security, pinned).await;
    assert_eq!(monday_price.price, dec(155));
    assert!(
        !monday_price.provisional,
        "Monday should not be provisional (real price)"
    );
}

/// Sure: "uses recent prices for gap-fill when effective_start_date skips old dates"
#[tokio::test]
async fn uses_recent_prices_for_gap_fill_when_effective_start_date_skips_old_dates() {
    let db = new_db().await;
    let security = security(&db, "AAPL").await;
    let pinned = next_weekday();
    let old = pinned - Duration::days(30);
    let mut day = old;
    while day <= pinned - Duration::days(1) {
        let price = if day < pinned - Duration::days(7) {
            50
        } else {
            150
        };
        store_usd(&db, &security, day, price).await;
        day += Duration::days(1);
    }
    let prov = provider(answering(vec![quote(
        pinned - Duration::days(1),
        155,
        "USD",
    )]));

    import_on(&db, &security, prov.clone(), old, pinned, pinned).await;

    assert_eq!(prov.calls().len(), 1);
    let today_price = price_on(&db, &security, pinned).await;
    assert_eq!(
        today_price.price,
        dec(155),
        "Gap-fill should use recent provider price, not stale old price"
    );
    assert!(
        today_price.provisional,
        "Current weekday gap-filled price should be provisional"
    );
}

fn dec(value: i64) -> Decimal {
    Decimal::from(value)
}
