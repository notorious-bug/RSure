//! `Security.search_provider`: the ticker search behind the securities combobox and the resolver's
//! provider lookup (Sure's `app/models/security/provided.rb`).
//!
//! Every securities provider is asked at once, each for at most the shared deadline, so one slow
//! provider cannot stall the search. Results are deduplicated per provider, scored for relevance
//! and capped at [`MAX_SEARCH_RESULTS`]. A provider that errors or misses the deadline is reported
//! as a technical failure, which the resolver needs to tell "searched, nothing found" from "the
//! search did not work".

use std::collections::HashSet;
use std::time::Duration;

use kernel::db::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::cache;
use crate::provider::{Providers, SecurityMatch, SecurityProvider};
use crate::providers::yahoo_finance::symbols::exchange_config;

/// `Security::Provided::SEARCH_CACHE_TTL`: results are reused this long, to spare provider rate
/// limits.
pub const SEARCH_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// `Security::Provided::MAX_SEARCH_RESULTS`: the most results the combobox shows.
pub const MAX_SEARCH_RESULTS: usize = 30;

/// `Security::Provided::PROVIDER_SEARCH_TIMEOUT`: the shared deadline for all providers together.
pub const PROVIDER_SEARCH_TIMEOUT: Duration = Duration::from_secs(8);

/// One search hit, carrying what Sure's unsaved `Security` results carry: the match's fields, the
/// search's currency and ISIN, and the provider key the result would be priced by.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    pub ticker: String,
    pub name: Option<String>,
    pub logo_url: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub country_code: Option<String>,
    /// `search_currency`.
    pub currency: Option<String>,
    /// `search_isin`.
    pub isin: Option<String>,
    /// `price_provider`: `None` for a keyless substitute, whose key is never stored.
    pub price_provider: Option<String>,
}

/// A search's results plus the keys of the providers whose search failed or timed out, which Sure
/// reports through the `technical_failure` callback.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchReport {
    pub results: Vec<SearchResult>,
    pub technical_failures: Vec<&'static str>,
}

/// `Security.search_provider`. The results are ranked and capped; a blank symbol searches nothing.
///
/// `_db` is not read: Sure's search writes no debug log entry. It keeps the signature the other
/// market data entry points share.
pub async fn search_provider(
    db: &Db,
    providers: &Providers,
    symbol: &str,
    country_code: Option<&str>,
    exchange_operating_mic: Option<&str>,
) -> anyhow::Result<Vec<SearchResult>> {
    Ok(
        search_provider_report(db, providers, symbol, country_code, exchange_operating_mic)
            .await?
            .results,
    )
}

/// [`search_provider`] with the technical failures the resolver needs.
pub async fn search_provider_report(
    _db: &Db,
    providers: &Providers,
    symbol: &str,
    country_code: Option<&str>,
    exchange_operating_mic: Option<&str>,
) -> anyhow::Result<SearchReport> {
    if symbol.trim().is_empty() || providers.securities.is_empty() {
        return Ok(SearchReport::default());
    }

    let params = SearchParams {
        country_code: present(country_code),
        exchange_operating_mic: present(exchange_operating_mic),
    };
    let deadline = tokio::time::Instant::now() + PROVIDER_SEARCH_TIMEOUT;
    let searches = providers.securities.iter().map(|provider| {
        let params = &params;
        async move {
            tokio::time::timeout_at(deadline, fetch_provider_results(provider, symbol, params))
                .await
                .ok()
                .flatten()
        }
    });
    let outcomes = futures::future::join_all(searches).await;

    let mut report = SearchReport::default();
    let mut seen = HashSet::new();
    for (provider, outcome) in providers.securities.iter().zip(outcomes) {
        let Some(hits) = outcome else {
            report.technical_failures.push(provider.name());
            continue;
        };
        // The keyless substitute's key is never stored, so a security found through it follows the
        // configured provider once that can be built. Its ticker loses Yahoo's exchange suffix,
        // which the configured provider's own symbol rules add back.
        let keyless = providers.keyless_substitute(provider.as_ref());
        let provider_key = (!keyless).then(|| provider.name().to_string());

        for hit in hits {
            let ticker = if keyless {
                strip_yahoo_suffix(&hit.symbol, hit.exchange_operating_mic.as_deref())
            } else {
                hit.symbol.clone()
            };
            // The same ticker on the same venue may appear once per provider: the user picks which
            // provider's price feed they want.
            let dedup_key = format!(
                "{ticker}|{}|{}",
                hit.exchange_operating_mic.as_deref().unwrap_or(""),
                provider_key.as_deref().unwrap_or("")
            )
            .to_uppercase();
            if !seen.insert(dedup_key) {
                continue;
            }
            report.results.push(SearchResult {
                ticker,
                name: hit.name,
                logo_url: hit.logo_url,
                exchange_operating_mic: hit.exchange_operating_mic,
                country_code: hit.country_code,
                currency: hit.currency,
                isin: hit.isin,
                price_provider: provider_key.clone(),
            });
        }
    }

    if report.results.is_empty() && !providers.securities.is_empty() {
        tracing::warn!(
            "Security search: all {} providers returned no results for '{symbol}'",
            providers.securities.len()
        );
    }

    report.results = rank_search_results(report.results, symbol, country_code);
    report.results.truncate(MAX_SEARCH_RESULTS);
    Ok(report)
}

/// The search parameters a provider is asked with. Blank values are absent, as `compact_blank`.
struct SearchParams {
    country_code: Option<String>,
    exchange_operating_mic: Option<String>,
}

impl SearchParams {
    /// `params.sort_by { |k, _| k }.to_json`: the cache key's digest input, sorted pairs.
    fn digest_input(&self) -> String {
        let mut pairs: Vec<Value> = Vec::new();
        if let Some(country) = &self.country_code {
            pairs.push(json!(["country_code", country]));
        }
        if let Some(mic) = &self.exchange_operating_mic {
            pairs.push(json!(["exchange_operating_mic", mic]));
        }
        Value::Array(pairs).to_string()
    }
}

/// One provider hit as the cache keeps it: the fields Sure's `fetch_provider_results` stores.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Hit {
    symbol: String,
    name: Option<String>,
    logo_url: Option<String>,
    exchange_operating_mic: Option<String>,
    country_code: Option<String>,
    currency: Option<String>,
    isin: Option<String>,
}

impl From<SecurityMatch> for Hit {
    fn from(found: SecurityMatch) -> Self {
        Self {
            symbol: found.symbol,
            name: found.name,
            logo_url: found.logo_url,
            exchange_operating_mic: found.exchange_operating_mic,
            country_code: found.country_code,
            currency: found.currency,
            isin: found.isin,
        }
    }
}

/// `Security::Provided#fetch_provider_results`: one provider's hits, from the cache when fresh.
/// `None` when the provider errored, so the caller records a technical failure. Errors are not
/// cached.
async fn fetch_provider_results(
    provider: &std::sync::Arc<dyn SecurityProvider>,
    symbol: &str,
    params: &SearchParams,
) -> Option<Vec<Hit>> {
    let key = format!(
        "security_search:{}:{}:{}",
        provider.name(),
        symbol.to_uppercase(),
        sha256_hex(&params.digest_input())
    );
    if let Some(cached) = cache::read(&key)
        && let Ok(hits) = serde_json::from_value::<Vec<Hit>>(cached)
    {
        return Some(hits);
    }

    match provider
        .search_securities(
            symbol,
            params.country_code.as_deref(),
            params.exchange_operating_mic.as_deref(),
        )
        .await
    {
        Ok(found) => {
            let hits: Vec<Hit> = found.into_iter().map(Hit::from).collect();
            if let Ok(value) = serde_json::to_value(&hits) {
                cache::write(&key, value, SEARCH_CACHE_TTL);
            }
            Some(hits)
        }
        Err(error) => {
            tracing::warn!("Security search failed for {}: {error}", provider.name());
            None
        }
    }
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn present(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// `Security.strip_yahoo_suffix` (private in Sure): removes the venue's Yahoo suffix when present.
fn strip_yahoo_suffix(symbol: &str, mic: Option<&str>) -> String {
    let suffix = mic
        .and_then(exchange_config)
        .map(|config| config.yahoo_suffix)
        .filter(|suffix| !suffix.is_empty());
    match suffix {
        Some(suffix) if symbol.ends_with(suffix) => {
            symbol[..symbol.len() - suffix.len()].to_string()
        }
        _ => symbol.to_string(),
    }
}

/// `Security::Provided#isin_query?`: a well-formed ISIN, two letters, nine alphanumerics and a
/// check digit that passes the Luhn test once letters expand to two digits.
pub fn isin_query(query: &str) -> bool {
    let bytes = query.as_bytes();
    if bytes.len() != 12
        || !bytes[..2].iter().all(u8::is_ascii_uppercase)
        || !bytes[2..11]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || !bytes[11].is_ascii_digit()
    {
        return false;
    }

    let digits: Vec<u32> = query
        .chars()
        .flat_map(|c| match c.to_digit(10) {
            Some(digit) => vec![digit],
            None => {
                let value = c as u32 - 55;
                vec![value / 10, value % 10]
            }
        })
        .collect();
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, &digit)| {
            let doubled = if index % 2 == 1 { digit * 2 } else { digit };
            if doubled > 9 { doubled - 9 } else { doubled }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// `Security::Provided#rank_search_results`: most relevant first. Lower relevance is better:
///  -1 the query is an ISIN and the result carries it,
///   0 an exact ticker match, 1 a ticker starting with the query, 2 a name containing it, 3 other.
/// Within a tier the user's country comes first, then the ticker.
pub fn rank_search_results(
    mut results: Vec<SearchResult>,
    symbol: &str,
    country_code: Option<&str>,
) -> Vec<SearchResult> {
    let query = symbol.to_uppercase();
    let user_country = country_code
        .map(str::to_uppercase)
        .filter(|c| !c.is_empty());
    let isin_search = isin_query(&query);

    results.sort_by_cached_key(|result| {
        let ticker_up = result.ticker.to_uppercase();
        let relevance = if isin_search
            && result
                .isin
                .as_deref()
                .is_some_and(|isin| !isin.is_empty() && isin.to_uppercase() == query)
        {
            -1
        } else if ticker_up == query {
            0
        } else if ticker_up.starts_with(&query) {
            1
        } else if result
            .name
            .as_deref()
            .is_some_and(|name| name.to_uppercase().contains(&query))
        {
            2
        } else {
            3
        };
        let country_match = match (&user_country, &result.country_code) {
            (Some(user), Some(code)) if code.to_uppercase() == *user => 0,
            _ => 1,
        };
        (relevance, country_match, ticker_up)
    });
    results
}
