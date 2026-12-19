//! `Provider::YahooFinance`'s security search and security info: `search_securities` with its
//! direct chart fallback, the search cache, `fetch_security_info`, dual-listing de-duplication and
//! the security type mapping.
//!
//! Classification fields (sector, industry) are not ported with `fetch_security_info`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::chart::CACHE_DURATION;
use super::symbols::{exchange_config, map_country_code, map_exchange_mic, normalize_symbol};
use super::{PROVIDER, YahooFinance};
use crate::cache;
use crate::provider::{ErrorKind, ProviderError, ProviderResult, SecurityInfo, SecurityMatch};

/// The `quotesCount` of the search request (`Provider::YahooFinance#search_securities`).
const QUOTES_COUNT: &str = "25";
/// The modules of the `quoteSummary` request that `fetch_security_info` reads.
const QUOTE_SUMMARY_MODULES: &str = "assetProfile,price,quoteType";

/// `Security::EXCHANGES.dig(mic, "country")`: the country of each MIC in `config/exchanges.yml`.
/// Ported from that file, which RSure's exchange catalogue (names only) does not carry.
/// Sure's XOSL entry has no country and is absent here.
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

/// `Security::EXCHANGES.dig(mic, "country")`: the catalogue country of a MIC, if the file names one.
fn catalog_country(mic: &str) -> Option<&'static str> {
    EXCHANGE_COUNTRIES
        .iter()
        .find(|(key, _)| *key == mic)
        .map(|(_, country)| *country)
}

/// Ruby's `present?` for a JSON value: missing, null, false, blank strings and empty containers
/// are absent.
fn present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

/// A string member of a JSON object. Like Ruby's `||`, only a missing or null member falls through.
fn text<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str()
}

/// One cached search result. The cache holds these as JSON; an entry that does not fit this shape
/// is ignored and searched again (see `cached_matches`).
#[derive(Serialize, Deserialize)]
struct CachedMatch {
    symbol: String,
    name: Option<String>,
    logo_url: Option<String>,
    exchange_operating_mic: Option<String>,
    country_code: Option<String>,
    currency: Option<String>,
    isin: Option<String>,
}

impl From<&SecurityMatch> for CachedMatch {
    fn from(security: &SecurityMatch) -> Self {
        Self {
            symbol: security.symbol.clone(),
            name: security.name.clone(),
            logo_url: security.logo_url.clone(),
            exchange_operating_mic: security.exchange_operating_mic.clone(),
            country_code: security.country_code.clone(),
            currency: security.currency.clone(),
            isin: security.isin.clone(),
        }
    }
}

impl From<CachedMatch> for SecurityMatch {
    fn from(cached: CachedMatch) -> Self {
        Self {
            symbol: cached.symbol,
            name: cached.name,
            logo_url: cached.logo_url,
            exchange_operating_mic: cached.exchange_operating_mic,
            country_code: cached.country_code,
            currency: cached.currency,
            isin: cached.isin,
        }
    }
}

impl YahooFinance {
    /// `Provider::YahooFinance#search_securities`, behind the `SecurityProvider` trait. A failed
    /// request is an error; an empty index answer falls back to a direct chart lookup for
    /// exchange-qualified tickers.
    pub(crate) async fn security_search(
        &self,
        symbol: &str,
        country_code: Option<&str>,
        exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        // Ruby interpolates a nil filter as an empty string, so a missing one gives the same key.
        let key = format!(
            "search_v2_{symbol}_{}_{}",
            country_code.unwrap_or(""),
            exchange_operating_mic.unwrap_or("")
        );
        if let Some(cached) = self.cached_matches(&key) {
            return Ok(cached);
        }

        let url = format!("{}/v1/finance/search", self.base_url());
        let query = [
            ("q".to_string(), symbol.trim().to_uppercase()),
            ("quotesCount".to_string(), QUOTES_COUNT.to_string()),
        ];
        let data = self.client().get_json(&url, &query, None).await?;
        let quotes: &[Value] = match data.get("quotes") {
            None | Some(Value::Null) => &[],
            Some(Value::Array(quotes)) => quotes,
            Some(_) => {
                return Err(ProviderError::new(
                    PROVIDER,
                    ErrorKind::InvalidResponse,
                    "Invalid search response format: quotes is not a list",
                ));
            }
        };

        let mut securities: Vec<SecurityMatch> = quotes.iter().filter_map(search_match).collect();
        if securities.is_empty() {
            securities = self.direct_symbol_fallback(symbol).await;
        }
        if exchange_operating_mic.is_none_or(|mic| mic.trim().is_empty()) {
            securities = deduplicate_dual_listings(securities);
        }

        self.cache_matches(&key, &securities);
        Ok(securities)
    }

    /// `Provider::YahooFinance#fetch_security_info`, behind the `SecurityProvider` trait. The
    /// `quoteSummary` endpoint needs the cookie and crumb; an Unauthorized body clears the cached
    /// crumb and repeats the request once.
    pub(crate) async fn security_info(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        let symbol = normalize_symbol(symbol, exchange_operating_mic);

        let (cookie, crumb) = self.fetch_cookie_and_crumb().await?;
        let mut data = self.quote_summary(&symbol, &cookie, &crumb).await?;
        if is_unauthorized(&data) {
            self.clear_crumb_cache();
            let (cookie, crumb) = self.fetch_cookie_and_crumb().await?;
            data = self.quote_summary(&symbol, &cookie, &crumb).await?;
            if is_unauthorized(&data) {
                return Err(ProviderError::new(
                    PROVIDER,
                    ErrorKind::Authentication,
                    "Yahoo Finance authentication failed after crumb refresh",
                ));
            }
        }

        let result = data
            .pointer("/quoteSummary/result/0")
            .filter(|result| !result.is_null())
            .ok_or_else(|| {
                ProviderError::new(
                    PROVIDER,
                    ErrorKind::NotFound,
                    format!("No security info found for {symbol}"),
                )
            })?;
        let null = Value::Null;
        let asset_profile = result.get("assetProfile").unwrap_or(&null);
        let price = result.get("price").unwrap_or(&null);
        let quote_type = result.get("quoteType").unwrap_or(&null);

        Ok(SecurityInfo {
            name: text(price, "longName")
                .or(text(price, "shortName"))
                .or(text(quote_type, "longName"))
                .or(text(quote_type, "shortName"))
                .map(str::to_string),
            links: asset_profile
                .get("website")
                .filter(|website| !website.is_null())
                .cloned(),
            logo_url: None,
            description: text(asset_profile, "longBusinessSummary").map(str::to_string),
            kind: map_security_type(text(quote_type, "quoteType")),
            exchange_operating_mic: exchange_operating_mic.map(str::to_string),
            symbol,
        })
    }

    /// One `quoteSummary` request with the cookie and crumb.
    async fn quote_summary(
        &self,
        symbol: &str,
        cookie: &str,
        crumb: &str,
    ) -> ProviderResult<Value> {
        let url = format!("{}/v10/finance/quoteSummary/{symbol}", self.base_url());
        let query = [
            ("modules".to_string(), QUOTE_SUMMARY_MODULES.to_string()),
            ("crumb".to_string(), crumb.to_string()),
        ];
        self.client().get_json(&url, &query, Some(cookie)).await
    }

    /// `Provider::YahooFinance#direct_symbol_fallback`: a query shaped like an exchange-qualified
    /// ticker, looked up as a chart symbol. Best effort: any failure is no match, and the failure
    /// is logged.
    async fn direct_symbol_fallback(&self, query: &str) -> Vec<SecurityMatch> {
        let symbol = query.trim().to_uppercase();
        // The charset check also rejects a multi-word query, as Ruby's `include?(" ")` does.
        if symbol.is_empty() || !is_plain_ticker(&symbol) || !is_exchange_qualified(&symbol) {
            return Vec::new();
        }

        let params = [
            ("interval".to_string(), "1d".to_string()),
            ("range".to_string(), "5d".to_string()),
        ];
        match self.fetch_authenticated_chart(&symbol, &params).await {
            Ok(data) => fallback_match(&data, &symbol).into_iter().collect(),
            Err(error) => {
                tracing::warn!(
                    "Yahoo Finance direct symbol fallback failed for {symbol}: {}",
                    error.message
                );
                Vec::new()
            }
        }
    }

    /// The cached matches under this provider's prefix. An entry that does not decode is a miss,
    /// so a result written in an older shape is searched again.
    fn cached_matches(&self, key: &str) -> Option<Vec<SecurityMatch>> {
        let value = cache::read(&format!("{}_{key}", self.cache_prefix))?;
        let cached: Vec<CachedMatch> = serde_json::from_value(value).ok()?;
        Some(cached.into_iter().map(SecurityMatch::from).collect())
    }

    fn cache_matches(&self, key: &str, securities: &[SecurityMatch]) {
        let value: Vec<CachedMatch> = securities.iter().map(CachedMatch::from).collect();
        cache::write(
            &format!("{}_{key}", self.cache_prefix),
            json!(value),
            CACHE_DURATION,
        );
    }
}

/// One `quotes` entry of the search answer. An entry without a symbol cannot name a security, so
/// it is skipped; Sure would keep it with a nil symbol.
fn search_match(quote: &Value) -> Option<SecurityMatch> {
    let symbol = text(quote, "symbol")?;
    let mic = text(quote, "exchange").and_then(map_exchange_mic);
    let country_code = mic
        .as_deref()
        .and_then(catalog_country)
        .or_else(|| text(quote, "exchDisp").and_then(map_country_code))
        .map(str::to_string);
    Some(SecurityMatch {
        symbol: symbol.to_string(),
        name: Some(
            text(quote, "longname")
                .or(text(quote, "shortname"))
                .unwrap_or(symbol)
                .to_string(),
        ),
        logo_url: None,
        exchange_operating_mic: mic,
        country_code,
        currency: None,
        isin: None,
    })
}

/// The one match a direct chart lookup of `symbol` gives, from the chart's `meta` block.
fn fallback_match(data: &Value, symbol: &str) -> Option<SecurityMatch> {
    if present(data.pointer("/chart/error")) {
        return None;
    }
    let meta = data
        .pointer("/chart/result/0/meta")
        .filter(|meta| present(Some(meta)))?;

    // "YHD" is Yahoo's placeholder for instruments not tied to an exchange (managed funds), so it
    // is not guessed as NASDAQ here.
    let mic = match text(meta, "exchangeName") {
        Some("YHD") | None => None,
        Some(exchange) => map_exchange_mic(exchange),
    };
    let country_code = mic.as_deref().and_then(catalog_country).map(str::to_string);
    Some(SecurityMatch {
        symbol: text(meta, "symbol").unwrap_or(symbol).to_string(),
        name: Some(
            text(meta, "longName")
                .or(text(meta, "shortName"))
                .unwrap_or(symbol)
                .to_string(),
        ),
        logo_url: None,
        exchange_operating_mic: mic,
        country_code,
        currency: text(meta, "currency").map(str::to_string),
        isin: None,
    })
}

/// `/\A[A-Z0-9.\-]{1,20}\z/`: a ticker-shaped query.
fn is_plain_ticker(symbol: &str) -> bool {
    (1..=20).contains(&symbol.len())
        && symbol.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
}

/// `/\A[A-Z0-9\-]+\.[A-Z0-9\-]+\z/`: one dot, with a non-empty part on each side.
fn is_exchange_qualified(symbol: &str) -> bool {
    let is_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
    };
    symbol
        .split_once('.')
        .is_some_and(|(base, suffix)| is_part(base) && is_part(suffix))
}

fn is_unauthorized(data: &Value) -> bool {
    data.pointer("/quoteSummary/error/code")
        .and_then(Value::as_str)
        == Some("Unauthorized")
}

/// `Provider::YahooFinance#map_security_type`: Yahoo's quote type as RSure's security kind.
/// Other types pass through in lower case, and a missing type stays missing.
pub fn map_security_type(quote_type: Option<&str>) -> Option<String> {
    let lower = quote_type?.to_lowercase();
    let kind = match lower.as_str() {
        "equity" => "common stock",
        "etf" => "etf",
        "mutualfund" => "mutual fund",
        "index" => "index",
        _ => return Some(lower),
    };
    Some(kind.to_string())
}

/// `Provider::YahooFinance#deduplicate_dual_listings`: within a dual-list group (NSE and BSE for
/// India), a company listed under the same name keeps only its most preferred exchange. Order is
/// kept.
pub fn deduplicate_dual_listings(securities: Vec<SecurityMatch>) -> Vec<SecurityMatch> {
    let mut groups: HashMap<(&'static str, String), Vec<usize>> = HashMap::new();
    for (index, security) in securities.iter().enumerate() {
        let Some(config) = security
            .exchange_operating_mic
            .as_deref()
            .and_then(exchange_config)
        else {
            continue;
        };
        let Some(group) = config.dual_list_group else {
            continue;
        };
        let name = security.name.as_deref().unwrap_or("").trim().to_lowercase();
        groups.entry((group, name)).or_default().push(index);
    }

    let rank = |index: usize| {
        securities[index]
            .exchange_operating_mic
            .as_deref()
            .and_then(exchange_config)
            .and_then(|config| config.preference_rank)
            .unwrap_or(u8::MAX)
    };
    let mut dominated = HashSet::new();
    for indices in groups.values().filter(|indices| indices.len() > 1) {
        // `min_by_key` keeps the first of equally ranked listings, as Ruby's `min_by` does.
        let Some(&preferred) = indices.iter().min_by_key(|&&index| rank(index)) else {
            continue;
        };
        dominated.extend(indices.iter().copied().filter(|&index| index != preferred));
    }

    securities
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !dominated.contains(index))
        .map(|(_, security)| security)
        .collect()
}
