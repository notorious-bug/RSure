//! `Security::Resolver` (Sure's `app/models/security/resolver.rb`): turns a ticker, the venue the
//! caller names and the family's country into one `securities` row.
//!
//! The steps, in order:
//! 1. an exact match in the database,
//! 2. a provider search for an exact match on the venue,
//! 3. a provider search for the most relevant close match,
//! 4. a database row held back while its placeholder was retried,
//! 5. an offline security, marked `resolution_pending` when the search failed technically.
//!
//! A row is written only at the end of a resolution. Rows the resolver creates or changes are the
//! same ones Sure's model would write: the ticker upper-cased, the MIC canonicalized, the country
//! with its source, and the price provider. Sure's model validations and callbacks that RSure's
//! `Security` model does not run (region, classification, logos) are not repeated here.

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::debug_log::{self, DebugLog, Level};
use kernel::models::Security as Row;
use serde_json::json;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

use crate::provider::{Providers, SECURITY_PROVIDERS};
use crate::search::{SearchReport, SearchResult, search_provider_report};

/// `Security::RESOLUTION_PENDING`: the search failed technically, so the security is not known to
/// be a no-match.
const RESOLUTION_PENDING: &str = "resolution_pending";

/// The job that merges a placeholder into the listed security once the resolution commits
/// (Sure's `SecurityPlaceholderSettlementJob`). Its handler is not registered in this crate yet.
pub const PLACEHOLDER_SETTLEMENT_JOB: &str = "security_placeholder_settlement";

/// `Provider::BinancePublic::BINANCE_MIC`. Its listings are crypto; RSure does not build the
/// Binance provider, so no crypto listing has a price provider.
const BINANCE_MIC: &str = "BNCX";

/// `Provider::BinancePublic::CRYPTO_PREFIX`.
const CRYPTO_PREFIX: &str = "CRYPTO:";

/// `Security::MIC_ALIASES`: legacy MIC values mapped to their ISO MIC.
const MIC_ALIASES: &[(&str, &str)] = &[
    ("WAR", "XWAR"),
    ("GER", "XETR"),
    ("VAN", "XTSX"),
    ("CNQ", "XCNQ"),
    ("NEO", "NEOE"),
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
];

/// The country of each MIC in `config/exchanges.yml`. A user-hint country that matches the venue's
/// own country is the listing's country, not a hint.
const EXCHANGE_COUNTRIES: &[(&str, &str)] = &[
    ("XNAS", "US"),
    ("XNGS", "US"),
    ("XNMS", "US"),
    ("XNCM", "US"),
    ("XBOS", "US"),
    ("XPSX", "US"),
    ("XNDQ", "US"),
    ("XNYS", "US"),
    ("ARCX", "US"),
    ("XASE", "US"),
    ("XCHI", "US"),
    ("XCIS", "US"),
    ("AMXO", "US"),
    ("ARCO", "US"),
    ("OTCM", "US"),
    ("PINX", "US"),
    ("OTCQ", "US"),
    ("OTCB", "US"),
    ("PSGM", "US"),
    ("XCBO", "US"),
    ("XCME", "US"),
    ("XCBT", "US"),
    ("XNYM", "US"),
    ("BATS", "US"),
    ("EDGX", "US"),
    ("IEXG", "US"),
    ("MEMX", "US"),
    ("XLON", "GB"),
    ("XLME", "GB"),
    ("XETR", "DE"),
    ("XFRA", "DE"),
    ("XSTU", "DE"),
    ("XMUN", "DE"),
    ("XBER", "DE"),
    ("XHAM", "DE"),
    ("TGAT", "DE"),
    ("XDUS", "DE"),
    ("XHAN", "DE"),
    ("XPAR", "FR"),
    ("XAMS", "NL"),
    ("XBRU", "BE"),
    ("XLIS", "PT"),
    ("XDUB", "IE"),
    ("XOSL", "NO"),
    ("XMIL", "IT"),
    ("XSWX", "CH"),
    ("XVTX", "CH"),
    ("XMAD", "ES"),
    ("XWBO", "AT"),
    ("XCSE", "DK"),
    ("XHEL", "FI"),
    ("XSTO", "SE"),
    ("XICE", "IS"),
    ("XPRA", "CZ"),
    ("XWAR", "PL"),
    ("XATH", "GR"),
    ("XIST", "TR"),
    ("XTSE", "CA"),
    ("XTSX", "CA"),
    ("XCNQ", "CA"),
    ("NEOE", "CA"),
    ("XASX", "AU"),
    ("XNZE", "NZ"),
    ("XTKS", "JP"),
    ("XJPX", "JP"),
    ("XOSE", "JP"),
    ("XNGO", "JP"),
    ("XSAP", "JP"),
    ("XFKA", "JP"),
    ("XSHG", "CN"),
    ("XSHE", "CN"),
    ("XHKG", "HK"),
    ("XKRX", "KR"),
    ("XKOS", "KR"),
    ("XTAI", "TW"),
    ("XSES", "SG"),
    ("XBKK", "TH"),
    ("XIDX", "ID"),
    ("XKLS", "MY"),
    ("XPHS", "PH"),
    ("XBOM", "IN"),
    ("XNSE", "IN"),
    ("XMEX", "MX"),
    ("XBUE", "AR"),
    ("XBOG", "CO"),
    ("XSGO", "CL"),
    ("BVMF", "BR"),
    ("XLIM", "PE"),
    ("BNCX", "AE"),
    ("XTAE", "IL"),
    ("XDFM", "AE"),
    ("XADS", "AE"),
    ("XSAU", "SA"),
    ("XJSE", "ZA"),
    ("XNSA", "NG"),
    ("XGHA", "GH"),
    ("XNAI", "KE"),
    ("XMSW", "MW"),
    ("RSEX", "RW"),
    ("XCAI", "EG"),
    ("XCAS", "MA"),
    ("XDSX", "CM"),
    ("XLUS", "ZM"),
    ("XUGA", "UG"),
    ("XZIM", "ZW"),
    ("XMAU", "MU"),
    ("XSWA", "SZ"),
    ("XBVC", "CV"),
    ("XALG", "DZ"),
    ("XNAM", "NA"),
    ("XBRV", "CI"),
    ("XDAR", "TZ"),
    ("XBOT", "BW"),
    ("MISX", "RU"),
];

/// `Security::Resolver#sorted_country_codes_by_relevance`'s base order, after the caller's country.
const BASE_COUNTRY_ORDER: &[&str] = &[
    "US", "CN", "JP", "IN", "GB", "CA", "FR", "DE", "CH", "SA", "TW", "AU", "NL", "SE", "KR", "IE",
    "ES", "AE", "IT", "HK", "BR", "DK", "SG", "MX", "RU", "IL", "ID", "BE", "TH", "NO",
];

/// `Security::Resolver#sorted_exchange_operating_mics_by_relevance`: the US venues first.
const MIC_RELEVANCE_ORDER: &[&str] = &[
    "XNYS", "XNAS", "XOTC", "OTCM", "OTCN", "OTCI", "OPRA", "MEMX", "IEXA", "IEXG", "EDXM", "XCME",
    "XCBT", "XPUS", "XPSE", "XTRD", "XTXD", "XARC", "XBOX", "XBXO",
];

/// The columns of `securities` that the resolver reads.
const COLUMNS: &str = "id, ticker, name, exchange_operating_mic, country_code, country_source, \
     price_provider, offline, offline_reason, failed_fetch_count, failed_fetch_at, kind";

/// `Security::Resolver`: one resolution request. The fields are the request as given, normalized
/// the way `Security::Resolver#initialize` normalizes them; the price provider is checked against
/// the settings when resolving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolver {
    symbol: String,
    exchange_operating_mic: Option<String>,
    country_code: Option<String>,
    price_provider: Option<String>,
}

impl Resolver {
    /// `Security::Resolver.new`. A blank symbol is refused, as Sure raises `ArgumentError`.
    pub fn new(
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        country_code: Option<&str>,
        price_provider: Option<&str>,
    ) -> anyhow::Result<Self> {
        let symbol = symbol.trim();
        anyhow::ensure!(!symbol.is_empty(), "Symbol is required and cannot be blank");
        Ok(Self {
            symbol: symbol.to_uppercase(),
            exchange_operating_mic: canonical_exchange_operating_mic(exchange_operating_mic),
            country_code: present(country_code),
            price_provider: present(price_provider),
        })
    }

    /// `Security::Resolver#resolve`: the security the request names, created or updated as needed.
    pub async fn resolve(&self, db: &Db, providers: &Providers) -> anyhow::Result<Row> {
        let mut attempt = Attempt {
            request: self,
            db,
            providers,
            price_provider: validated_price_provider(self.price_provider.as_deref(), providers),
            search: None,
            held: None,
        };
        attempt.run().await
    }
}

/// One resolution. It holds what Sure keeps on the resolver instance: the memoized provider search
/// and the database row held back for a retry.
struct Attempt<'a> {
    request: &'a Resolver,
    db: &'a Db,
    providers: &'a Providers,
    /// The request's price provider once checked against the enabled providers.
    price_provider: Option<String>,
    /// `@provider_search_result` and its technical failures, searched at most once.
    search: Option<SearchReport>,
    /// `@db_match_held_for_retry`.
    held: Option<Entry>,
}

impl Attempt<'_> {
    async fn run(&mut self) -> anyhow::Result<Row> {
        let mut logged_pending = false;
        let entry = if let Some(found) = self.exact_match_from_db().await? {
            found
        } else if let Some(found) = self.exact_match_from_provider().await? {
            found
        } else if let Some(found) = self.close_match_from_provider().await? {
            found
        } else if let Some(held) = self.held.take() {
            self.use_db_match(held)
        } else {
            let failed = self.search_failed();
            let reason = failed.then_some(RESOLUTION_PENDING);
            logged_pending = failed;
            self.offline_security(reason).await?
        };

        let saved_id = row_id(&entry.save(self.db).await?)?;
        if logged_pending {
            self.log_resolution_pending(saved_id).await;
        }
        let row = sqlx::query_as::<_, Row>("SELECT * FROM securities WHERE id = $1")
            .bind(saved_id)
            .fetch_one(self.db)
            .await?;
        Ok(row)
    }

    /// `exact_match_from_db`: a row that matches the ticker, venue and country exactly.
    async fn exact_match_from_db(&mut self) -> anyhow::Result<Option<Entry>> {
        let request = self.request;
        let Some(security) = find_by_ticker_and_exchange(
            self.db,
            &request.symbol,
            request.exchange_operating_mic.as_deref(),
            request.country_code.as_deref(),
            false,
        )
        .await?
        else {
            return Ok(None);
        };
        let security = Entry::loaded(security);

        // Without a venue the lookup returns whichever row sorts first. While a placeholder exists,
        // the provider is retried, so a successful search can fold the placeholder into the listing.
        if request.exchange_operating_mic.is_none()
            && let Some(placeholder) = self.pending_placeholder(&request.symbol).await?
        {
            self.held = if resolution_pending(&security.row) {
                self.listed_row_besides(row_id(&placeholder)?)
                    .await?
                    .map(Entry::loaded)
            } else {
                Some(security)
            };
            return Ok(None);
        }

        // A pending row means the last search failed technically. Retry the provider rather than
        // return the same offline row.
        if resolution_pending(&security.row) {
            return Ok(None);
        }
        Ok(Some(self.use_db_match(security)))
    }

    /// `listed_row_besides`: the first row for the ticker, other than the placeholder, that is not
    /// itself pending.
    async fn listed_row_besides(&self, placeholder_id: Uuid) -> anyhow::Result<Option<Candidate>> {
        let request = self.request;
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT {COLUMNS} FROM securities WHERE UPPER(ticker) = "
        ));
        query.push_bind(request.symbol.clone());
        query.push(" AND id <> ").push_bind(placeholder_id);
        if let Some(country) = &request.country_code {
            query
                .push(" AND country_code = ")
                .push_bind(country.clone());
        }
        query.push(" ORDER BY id");
        let rows: Vec<Candidate> = query.build_query_as().fetch_all(self.db).await?;
        Ok(rows.into_iter().find(|row| !resolution_pending(row)))
    }

    /// `use_db_match`: the request's price provider is recorded on the row, and the row is brought
    /// back online when the request makes that safe.
    fn use_db_match(&self, mut security: Entry) -> Entry {
        if let Some(provider) = &self.price_provider
            && security.row.price_provider.as_deref() != Some(provider.as_str())
        {
            security.row.price_provider = Some(provider.clone());
        }
        self.reactivate_if_provider_available(&mut security.row);
        security
    }

    /// `exact_match_from_provider`: a search result on the same ticker, venue and (when given)
    /// country. Needs a venue, as without one no match can be known to be exact.
    async fn exact_match_from_provider(&mut self) -> anyhow::Result<Option<Entry>> {
        let Some(venue) = self.request.exchange_operating_mic.clone() else {
            return Ok(None);
        };
        let results = self.provider_results().await?;
        let symbol = &self.request.symbol;
        let country = self.request.country_code.as_deref();
        let found = results.iter().find(|result| {
            let ticker_matches = result.ticker.to_uppercase() == *symbol;
            let venue_matches =
                mics_equivalent(result.exchange_operating_mic.as_deref(), Some(&venue));
            match country {
                Some(country) => {
                    ticker_matches
                        && venue_matches
                        && country_matches(result.country_code.as_deref(), country)
                }
                None => ticker_matches && venue_matches,
            }
        });
        match found {
            Some(result) => Ok(Some(self.find_or_create_provider_match(result).await?)),
            None => Ok(None),
        }
    }

    /// `close_match_from_provider`: the most relevant result. The caller's country is required when
    /// given, but a result with no country is taken, as crypto results have none.
    async fn close_match_from_provider(&mut self) -> anyhow::Result<Option<Entry>> {
        let mut candidates = self.provider_results().await?;
        let request = self.request;
        if let Some(country) = &request.country_code {
            candidates.retain(|result| country_matches(result.country_code.as_deref(), country));
        }

        let country_order = self.country_order();
        let venue = request.exchange_operating_mic.as_deref();
        candidates.sort_by_key(|result| {
            let country_rank = country_order
                .iter()
                .position(|code| {
                    Some(code.as_str())
                        == result
                            .country_code
                            .as_deref()
                            .map(str::to_uppercase)
                            .as_deref()
                })
                .unwrap_or(country_order.len());
            let mic = canonical_exchange_operating_mic(result.exchange_operating_mic.as_deref());
            let mic_rank = mic
                .as_deref()
                .and_then(|mic| MIC_RELEVANCE_ORDER.iter().position(|known| *known == mic))
                .unwrap_or(MIC_RELEVANCE_ORDER.len());
            (
                u8::from(result.ticker.to_uppercase() != request.symbol),
                u8::from(!mics_equivalent(
                    result.exchange_operating_mic.as_deref(),
                    venue,
                )),
                country_rank,
                mic_rank,
            )
        });

        let Some(found) = candidates.first() else {
            return Ok(None);
        };
        // A row held back from the database fast path is an exact ticker match, which a search
        // offering only other tickers does not replace.
        if self.held.is_some() && found.ticker.to_uppercase() != request.symbol {
            return Ok(None);
        }
        let found = found.clone();
        Ok(Some(self.find_or_create_provider_match(&found).await?))
    }

    /// `find_or_create_provider_match!`: the row for a search result, with its country, name and
    /// price provider taken from the result when it has them.
    async fn find_or_create_provider_match(&self, found: &SearchResult) -> anyhow::Result<Entry> {
        let mut security = find_or_initialize(
            self.db,
            &found.ticker,
            found.exchange_operating_mic.as_deref(),
        )
        .await?;
        security = self.settle_pending_placeholder(security, found).await?;

        // A result with no country says nothing about the listing, so the row keeps its own.
        if let Some(country) = present(found.country_code.as_deref()) {
            assign_country(&mut security.row, Some(&country), "provider");
        }

        // The name is filled from the result, which is already known here. The logo is not: it comes
        // from the provider's details lookup.
        if let Some(name) = present(found.name.as_deref())
            && security
                .row
                .name
                .as_deref()
                .is_none_or(|n| n.trim().is_empty())
        {
            security.row.name = Some(name);
        }

        // An explicit request sets the provider. An automated lookup leaves an existing choice alone.
        let effective = self
            .price_provider
            .clone()
            .or_else(|| present(found.price_provider.as_deref()));
        if let Some(provider) = effective {
            security.row.price_provider = Some(provider);
        }

        self.reactivate_if_provider_available(&mut security.row);
        Ok(security)
    }

    /// `settle_pending_placeholder`: a placeholder from a failed exchange-less search becomes the
    /// listing, or is merged into it after the resolution. A lookup for an explicit venue says
    /// nothing about which listing the placeholder stood for, so it leaves the placeholder alone.
    async fn settle_pending_placeholder(
        &self,
        security: Entry,
        found: &SearchResult,
    ) -> anyhow::Result<Entry> {
        if self.request.exchange_operating_mic.is_some()
            || security.row.exchange_operating_mic.is_none()
        {
            return Ok(security);
        }
        let Some(placeholder) = self.pending_placeholder(&found.ticker).await? else {
            return Ok(security);
        };
        if security.is_new() {
            let mut listing = Entry::loaded(placeholder);
            listing.row.exchange_operating_mic = security.row.exchange_operating_mic.clone();
            return Ok(listing);
        }
        let Some(security_id) = security.row.id else {
            return Ok(security);
        };
        kernel::jobs::enqueue(
            self.db,
            PLACEHOLDER_SETTLEMENT_JOB,
            &json!({ "placeholder_id": placeholder.id, "security_id": security_id }),
        )
        .await?;
        Ok(security)
    }

    /// `pending_placeholder_for`: the blank-venue row for the ticker, when it is pending.
    async fn pending_placeholder(&self, ticker: &str) -> anyhow::Result<Option<Candidate>> {
        Ok(
            find_by_ticker_and_exchange(self.db, ticker, None, None, true)
                .await?
                .filter(resolution_pending),
        )
    }

    /// `reactivate_if_provider_available!`: a row that went offline is brought back when there is a
    /// reason to trust it. That is an explicit price provider, a provider that is available again,
    /// or a search that found the ticker after a technical failure. A row that went offline for
    /// another reason stays offline until someone confirms it.
    fn reactivate_if_provider_available(&self, row: &mut Candidate) {
        if !row.offline {
            return;
        }
        let reason_allows = matches!(
            row.offline_reason.as_deref(),
            Some("provider_disabled") | Some(RESOLUTION_PENDING)
        );
        if self.price_provider.is_none() && !reason_allows {
            return;
        }
        if !has_price_data_provider(row, self.providers) {
            return;
        }
        row.offline = false;
        row.offline_reason = None;
        row.failed_fetch_count = 0;
        row.failed_fetch_at = None;
    }

    /// `offline_security`: the row for the ticker and venue, marked offline. A row whose own country
    /// is trusted keeps it; the request's country is only a search hint.
    async fn offline_security(&self, reason: Option<&str>) -> anyhow::Result<Entry> {
        let request = self.request;
        let mut security = find_or_initialize(
            self.db,
            &request.symbol,
            request.exchange_operating_mic.as_deref(),
        )
        .await?;
        security.row.offline = true;
        if !trusted_country(&security.row) {
            assign_country(
                &mut security.row,
                request.country_code.as_deref(),
                "user_hint",
            );
        }
        match reason {
            Some(reason) => {
                if security
                    .row
                    .offline_reason
                    .as_deref()
                    .is_none_or(|r| r.trim().is_empty())
                {
                    security.row.offline_reason = Some(reason.to_string());
                }
            }
            None => {
                if security.row.offline_reason.as_deref() == Some(RESOLUTION_PENDING) {
                    security.row.offline_reason = None;
                }
            }
        }
        Ok(security)
    }

    /// `provider_search_result`: the search, run at most once per resolution.
    async fn provider_results(&mut self) -> anyhow::Result<Vec<SearchResult>> {
        if self.search.is_none() {
            let report = search_provider_report(
                self.db,
                self.providers,
                &self.request.symbol,
                self.request.country_code.as_deref(),
                self.request.exchange_operating_mic.as_deref(),
            )
            .await?;
            self.search = Some(report);
        }
        Ok(self
            .search
            .as_ref()
            .map(|report| report.results.clone())
            .unwrap_or_default())
    }

    fn search_failed(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|report| !report.technical_failures.is_empty())
    }

    /// `sorted_country_codes_by_relevance`: the caller's country first when given.
    fn country_order(&self) -> Vec<String> {
        match &self.request.country_code {
            Some(country) => {
                let user = country.to_uppercase();
                let mut order = vec![user.clone()];
                order.extend(
                    BASE_COUNTRY_ORDER
                        .iter()
                        .filter(|code| **code != user)
                        .map(|code| (*code).to_string()),
                );
                order
            }
            None => BASE_COUNTRY_ORDER
                .iter()
                .map(|code| (*code).to_string())
                .collect(),
        }
    }

    /// `DebugLogEntry.capture` for a resolution that failed technically: the security is not a
    /// confirmed no-match.
    async fn log_resolution_pending(&self, security_id: Uuid) {
        let failed: Vec<&str> = self
            .search
            .as_ref()
            .map(|report| report.technical_failures.clone())
            .unwrap_or_default();
        let request = self.request;
        debug_log::capture(
            self.db,
            DebugLog::new(
                "security_resolution",
                Level::Warn,
                "Could not resolve security: provider search failed technically (not a confirmed no-match)",
                "Security::Resolver",
            )
            .with_provider_key(failed.first().copied().unwrap_or_default())
            .with_metadata(json!({
                "security_id": security_id,
                "ticker": request.symbol,
                "exchange_operating_mic": request.exchange_operating_mic,
                "country_code": request.country_code,
                "failed_providers": failed,
            })),
        )
        .await;
    }
}

/// The security row as the resolver works on it. `loaded` is the row as the database had it, so
/// a save writes only a change; `None` marks a row not yet inserted.
#[derive(Debug, Clone)]
struct Entry {
    row: Candidate,
    loaded: Option<Candidate>,
}

impl Entry {
    fn loaded(row: Candidate) -> Self {
        Self {
            loaded: Some(row.clone()),
            row,
        }
    }

    fn new_row(ticker: &str, exchange_operating_mic: Option<&str>) -> Self {
        Self {
            row: Candidate::new(ticker, exchange_operating_mic),
            loaded: None,
        }
    }

    fn is_new(&self) -> bool {
        self.loaded.is_none()
    }

    /// `save!`: a new row is inserted, a changed one updated, and an unchanged one left alone.
    async fn save(self, db: &Db) -> anyhow::Result<Candidate> {
        let Entry { mut row, loaded } = self;
        row.ticker = row.ticker.trim().to_uppercase();
        anyhow::ensure!(!row.ticker.is_empty(), "Ticker can't be blank");
        row.exchange_operating_mic =
            canonical_exchange_operating_mic(row.exchange_operating_mic.as_deref());

        match loaded {
            Some(before) if before == row => Ok(row),
            Some(_) => {
                let id = row
                    .id
                    .ok_or_else(|| anyhow::anyhow!("a stored security has no id"))?;
                let updated = sqlx::query_as::<_, Candidate>(sqlx::AssertSqlSafe(format!(
                    "UPDATE securities SET ticker = $2, name = $3, exchange_operating_mic = $4, \
                     country_code = $5, country_source = $6, price_provider = $7, offline = $8, \
                     offline_reason = $9, failed_fetch_count = $10, failed_fetch_at = $11, \
                     updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
                )))
                .bind(id)
                .bind(&row.ticker)
                .bind(&row.name)
                .bind(&row.exchange_operating_mic)
                .bind(&row.country_code)
                .bind(&row.country_source)
                .bind(&row.price_provider)
                .bind(row.offline)
                .bind(&row.offline_reason)
                .bind(row.failed_fetch_count)
                .bind(row.failed_fetch_at)
                .fetch_one(db)
                .await?;
                Ok(updated)
            }
            None => {
                let inserted = sqlx::query_as::<_, Candidate>(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO securities (ticker, name, exchange_operating_mic, country_code, \
                     country_source, price_provider, offline, offline_reason, failed_fetch_count, \
                     failed_fetch_at, kind, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now(), now()) \
                     RETURNING {COLUMNS}"
                )))
                .bind(&row.ticker)
                .bind(&row.name)
                .bind(&row.exchange_operating_mic)
                .bind(&row.country_code)
                .bind(&row.country_source)
                .bind(&row.price_provider)
                .bind(row.offline)
                .bind(&row.offline_reason)
                .bind(row.failed_fetch_count)
                .bind(row.failed_fetch_at)
                .bind(&row.kind)
                .fetch_one(db)
                .await;
                match inserted {
                    Ok(created) => Ok(created),
                    // A concurrent resolution inserted the same ticker on the same venue first, which
                    // the unique index refuses. Sure's validation would refuse it too; here the
                    // resolution takes the row that won, as a second lookup would.
                    Err(error) if is_unique_violation(&error) => find_by_ticker_and_exchange(
                        db,
                        &row.ticker,
                        row.exchange_operating_mic.as_deref(),
                        None,
                        row.exchange_operating_mic.is_none(),
                    )
                    .await?
                    .ok_or_else(|| anyhow::Error::new(error)),
                    Err(error) => Err(error.into()),
                }
            }
        }
    }
}

/// A `securities` row as the resolver reads and writes it. The kernel's `Security` row has no
/// `country_source`, which the country rules need.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
struct Candidate {
    id: Option<Uuid>,
    ticker: String,
    name: Option<String>,
    exchange_operating_mic: Option<String>,
    country_code: Option<String>,
    country_source: Option<String>,
    price_provider: Option<String>,
    offline: bool,
    offline_reason: Option<String>,
    failed_fetch_count: i32,
    failed_fetch_at: Option<NaiveDateTime>,
    kind: String,
}

impl Candidate {
    /// `Security.new(ticker:, exchange_operating_mic:)` with Sure's column defaults.
    fn new(ticker: &str, exchange_operating_mic: Option<&str>) -> Self {
        Self {
            id: None,
            ticker: ticker.to_string(),
            name: None,
            exchange_operating_mic: canonical_exchange_operating_mic(exchange_operating_mic),
            country_code: None,
            country_source: None,
            price_provider: None,
            offline: false,
            offline_reason: None,
            failed_fetch_count: 0,
            failed_fetch_at: None,
            kind: "standard".to_string(),
        }
    }
}

/// `Security.find_by_ticker_and_exchange`. A legacy MIC row found for a canonical venue is upgraded
/// to the canonical MIC, unless a canonical row already exists and wins. With no venue,
/// `match_blank_mic` limits the search to rows without one.
async fn find_by_ticker_and_exchange(
    db: &Db,
    ticker: &str,
    exchange_operating_mic: Option<&str>,
    country_code: Option<&str>,
    match_blank_mic: bool,
) -> anyhow::Result<Option<Candidate>> {
    let ticker = ticker.trim().to_uppercase();
    if ticker.is_empty() {
        return Ok(None);
    }
    let canonical = canonical_exchange_operating_mic(exchange_operating_mic);

    let mut query = QueryBuilder::<Postgres>::new(format!(
        "SELECT {COLUMNS} FROM securities WHERE UPPER(ticker) = "
    ));
    query.push_bind(ticker.clone());
    match &canonical {
        Some(_) => {
            let values: Vec<String> = exchange_operating_mic_lookup_values(exchange_operating_mic);
            query
                .push(" AND UPPER(exchange_operating_mic) = ANY(")
                .push_bind(values)
                .push(")");
        }
        None if match_blank_mic => {
            query.push(" AND (exchange_operating_mic IS NULL OR exchange_operating_mic = '')");
        }
        None => {}
    }
    if let Some(country) = country_code {
        query
            .push(" AND country_code = ")
            .push_bind(country.to_string());
    }
    match &canonical {
        Some(canonical) => {
            query
                .push(" ORDER BY CASE WHEN UPPER(COALESCE(exchange_operating_mic, '')) = ")
                .push_bind(canonical.clone())
                .push(" THEN 0 ELSE 1 END, id LIMIT 1");
        }
        None => {
            query.push(" ORDER BY id LIMIT 1");
        }
    }
    let Some(security) = query
        .build_query_as::<Candidate>()
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };

    let Some(canonical) = canonical else {
        return Ok(Some(security));
    };
    if security
        .exchange_operating_mic
        .as_deref()
        .unwrap_or("")
        .to_uppercase()
        == canonical
    {
        return Ok(Some(security));
    }

    let existing_canonical = sqlx::query_as::<_, Candidate>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM securities WHERE ticker = $1 AND exchange_operating_mic = $2 LIMIT 1"
    )))
    .bind(&security.ticker)
    .bind(&canonical)
    .fetch_optional(db)
    .await?;
    if existing_canonical.is_some() {
        return Ok(existing_canonical);
    }

    let upgraded = sqlx::query_as::<_, Candidate>(sqlx::AssertSqlSafe(format!(
        "UPDATE securities SET exchange_operating_mic = $2, updated_at = now() \
         WHERE id = $1 RETURNING {COLUMNS}"
    )))
    .bind(security.id)
    .bind(&canonical)
    .fetch_one(db)
    .await?;
    Ok(Some(upgraded))
}

/// `Security.find_or_initialize_by_ticker_and_exchange`.
async fn find_or_initialize(
    db: &Db,
    ticker: &str,
    exchange_operating_mic: Option<&str>,
) -> anyhow::Result<Entry> {
    let blank = exchange_operating_mic.is_none_or(|mic| mic.trim().is_empty());
    match find_by_ticker_and_exchange(db, ticker, exchange_operating_mic, None, blank).await? {
        Some(existing) => Ok(Entry::loaded(existing)),
        None => Ok(Entry::new_row(ticker, exchange_operating_mic)),
    }
}

/// `Security#assign_country`: the country and where it came from. A blank country has no source.
fn assign_country(row: &mut Candidate, code: Option<&str>, source: &str) {
    row.country_code = code.map(str::to_string);
    row.country_source = code.filter(|c| !c.is_empty()).map(|_| source.to_string());
}

/// `Security#trusted_country?`: a country that is not only a family's search hint.
fn trusted_country(row: &Candidate) -> bool {
    row.country_code.as_deref().is_some_and(|c| !c.is_empty()) && !country_hint(row)
}

/// `Security#country_hint?`: a user hint the venue's own country does not confirm.
fn country_hint(row: &Candidate) -> bool {
    let code = row.country_code.as_deref().unwrap_or("").to_uppercase();
    row.country_source.as_deref() == Some("user_hint")
        && exchange_country(row.exchange_operating_mic.as_deref()) != Some(code.as_str())
}

/// `Security.exchange_name_for`'s country: the country the venue's MIC belongs to.
fn exchange_country(mic: Option<&str>) -> Option<&'static str> {
    let canonical = canonical_exchange_operating_mic(mic)?;
    EXCHANGE_COUNTRIES
        .iter()
        .find(|(known, _)| *known == canonical)
        .map(|(_, country)| *country)
}

/// `Security#price_data_provider` present: whether the row can be priced. Mirrors the provider
/// lookup, against the providers RSure builds.
fn has_price_data_provider(row: &Candidate, providers: &Providers) -> bool {
    if let Some(name) = row.price_provider.as_deref().filter(|n| !n.is_empty()) {
        return providers.security_provider_for(name).is_some();
    }
    let Some(default) = providers.security_provider() else {
        return false;
    };
    if !providers.keyless_substitute(default.as_ref()) {
        return true;
    }
    // Yahoo stands in for a provider with no key. Crypto would go to Binance, which RSure lacks.
    if is_crypto(row) {
        return false;
    }
    default.venue_supported(row.exchange_operating_mic.as_deref(), &row.ticker)
}

fn is_crypto(row: &Candidate) -> bool {
    row.exchange_operating_mic.as_deref() == Some(BINANCE_MIC)
        || row.ticker.starts_with(CRYPTO_PREFIX)
}

/// `Security::Resolver#validated_price_provider`: only a known provider that is enabled is kept.
fn validated_price_provider(value: Option<&str>, providers: &Providers) -> Option<String> {
    let value = value?;
    if !SECURITY_PROVIDERS.contains(&value) {
        return None;
    }
    providers
        .enabled_security_providers
        .iter()
        .any(|enabled| enabled == value)
        .then(|| value.to_string())
}

/// `Security.canonical_exchange_operating_mic`: upper case, with a legacy alias mapped to its ISO
/// MIC. `None` for a blank value.
pub fn canonical_exchange_operating_mic(mic: Option<&str>) -> Option<String> {
    let key = present(mic)?.to_uppercase();
    let canonical = MIC_ALIASES
        .iter()
        .find(|(legacy, _)| *legacy == key)
        .map(|(_, canonical)| (*canonical).to_string())
        .unwrap_or(key);
    Some(canonical)
}

/// `Security.exchange_operating_mic_lookup_values`: the canonical MIC and each legacy alias of it.
fn exchange_operating_mic_lookup_values(mic: Option<&str>) -> Vec<String> {
    let Some(canonical) = canonical_exchange_operating_mic(mic) else {
        return Vec::new();
    };
    let mut values = vec![canonical.clone()];
    for (legacy, target) in MIC_ALIASES {
        if *target == canonical && !values.iter().any(|v| v == legacy) {
            values.push((*legacy).to_string());
        }
    }
    values
}

/// `exchange_operating_mics_equivalent?`: both present and the same venue once canonical.
fn mics_equivalent(left: Option<&str>, right: Option<&str>) -> bool {
    match (
        canonical_exchange_operating_mic(left),
        canonical_exchange_operating_mic(right),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// `country_matches?`: a result with no country matches any country.
fn country_matches(candidate: Option<&str>, country: &str) -> bool {
    match candidate.filter(|c| !c.is_empty()) {
        None => true,
        Some(candidate) => candidate.to_uppercase() == country.to_uppercase(),
    }
}

fn resolution_pending(row: &Candidate) -> bool {
    row.offline && row.offline_reason.as_deref() == Some(RESOLUTION_PENDING)
}

/// The id of a stored row. Every row the resolver returns has one.
fn row_id(row: &Candidate) -> anyhow::Result<Uuid> {
    row.id
        .ok_or_else(|| anyhow::anyhow!("the security row was not stored"))
}

fn present(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| code == "23505")
}
