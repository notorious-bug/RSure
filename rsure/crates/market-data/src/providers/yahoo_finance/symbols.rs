//! The symbol, currency and exchange tables of `Provider::YahooFinance`: how a listing's ticker is
//! written for Yahoo, which currency a quote is in, and how Yahoo's exchange names map to MICs and
//! countries. Task G reuses these for search results and dual listings.

use rust_decimal::Decimal;

/// `Provider::YahooFinance::CRYPTO_PREFIX`-style prefix that marks a crypto ticker (`Provider::BinancePublic::CRYPTO_PREFIX`).
const CRYPTO_PREFIX: &str = "CRYPTO:";

/// The US MICs of `config/exchanges.yml`. Sure reads the list from that file's `country` field;
/// RSure's catalogue in `feat-investments` carries names only, so the list lives here.
pub const US_MICS: [&str; 27] = [
    "XNAS", "XNGS", "XNMS", "XNCM", "XBOS", "XPSX", "XNDQ", "XNYS", "ARCX", "XASE", "XCHI", "XCIS",
    "AMXO", "ARCO", "OTCM", "PINX", "OTCQ", "OTCB", "PSGM", "XCBO", "XCME", "XCBT", "XNYM", "BATS",
    "EDGX", "IEXG", "MEMX",
];

/// OTC codes that `config/exchanges.yml` lacks, and the Yahoo codes `map_exchange_mic` passes
/// through unmapped (`PNK` for Pink Sheets, `BTS` for Cboe BZX).
const EXTRA_UNSUFFIXED_MICS: [&str; 4] = ["OOTC", "XOTC", "PNK", "BTS"];

/// One entry of `Provider::YahooFinance::EXCHANGE_CONFIG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeConfig {
    /// Appended to the ticker for Yahoo (`.NS`).
    pub yahoo_suffix: &'static str,
    /// The currency when Yahoo omits one.
    pub default_currency: &'static str,
    /// Replaces the dots in a ticker, as Yahoo writes share classes and units (`-` in Canada).
    pub share_class_separator: Option<&'static str>,
    /// Exchanges in the same group list one company (NSE and BSE for India).
    pub dual_list_group: Option<&'static str>,
    /// Lower is preferred within a dual-listing group.
    pub preference_rank: Option<u8>,
}

const fn listing(yahoo_suffix: &'static str, default_currency: &'static str) -> ExchangeConfig {
    ExchangeConfig {
        yahoo_suffix,
        default_currency,
        share_class_separator: None,
        dual_list_group: None,
        preference_rank: None,
    }
}

/// Canadian venues write share classes and units with a dash: `CSH.UN` is `CSH-UN.TO`.
const fn canadian(yahoo_suffix: &'static str) -> ExchangeConfig {
    ExchangeConfig {
        share_class_separator: Some("-"),
        ..listing(yahoo_suffix, "CAD")
    }
}

/// `Provider::YahooFinance::EXCHANGE_CONFIG`, in Sure's order. A MIC missing here is sent to
/// Yahoo bare.
pub const EXCHANGE_CONFIG: &[(&str, ExchangeConfig)] = &[
    (
        "XNSE",
        ExchangeConfig {
            dual_list_group: Some("india"),
            preference_rank: Some(0),
            ..listing(".NS", "INR")
        },
    ),
    (
        "XBOM",
        ExchangeConfig {
            dual_list_group: Some("india"),
            preference_rank: Some(1),
            ..listing(".BO", "INR")
        },
    ),
    ("XBOG", listing(".CL", "COP")),
    ("XIDX", listing(".JK", "IDR")),
    // Yahoo quotes London in pence (GBp), which `normalize_currency_and_price` converts.
    ("XETR", listing(".DE", "EUR")),
    ("XFRA", listing(".F", "EUR")),
    ("XMUN", listing(".MU", "EUR")),
    ("XSTU", listing(".SG", "EUR")),
    ("XLON", listing(".L", "GBP")),
    ("XPAR", listing(".PA", "EUR")),
    ("XAMS", listing(".AS", "EUR")),
    ("XBRU", listing(".BR", "EUR")),
    ("XLIS", listing(".LS", "EUR")),
    ("XMAD", listing(".MC", "EUR")),
    ("XMIL", listing(".MI", "EUR")),
    ("XSWX", listing(".SW", "CHF")),
    ("XSTO", listing(".ST", "SEK")),
    ("XCSE", listing(".CO", "DKK")),
    ("XHEL", listing(".HE", "EUR")),
    ("XOSL", listing(".OL", "NOK")),
    ("XWBO", listing(".VI", "EUR")),
    ("XASX", listing(".AX", "AUD")),
    ("XTSE", canadian(".TO")),
    ("XTSX", canadian(".V")),
    ("XCNQ", canadian(".CN")),
    ("NEOE", canadian(".NE")),
];

/// `EXCHANGE_CONFIG[mic]`.
pub fn exchange_config(mic: &str) -> Option<&'static ExchangeConfig> {
    EXCHANGE_CONFIG
        .iter()
        .find(|(key, _)| *key == mic)
        .map(|(_, config)| config)
}

/// `UNSUFFIXED_MICS.include?(mic)`: US venues Yahoo looks up without a suffix.
pub fn is_unsuffixed_mic(mic: &str) -> bool {
    US_MICS.contains(&mic) || EXTRA_UNSUFFIXED_MICS.contains(&mic)
}

/// `YAHOO_SUFFIXED_TICKER`: a ticker already in Yahoo's form, ending in `.` and one to three
/// capitals (`0005.HK`, `7203.T`).
pub fn has_yahoo_suffix(ticker: &str) -> bool {
    ticker.rsplit_once('.').is_some_and(|(_, suffix)| {
        (1..=3).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_uppercase())
    })
}

/// `Provider::YahooFinance.venue_supported?`: whether Yahoo can resolve this ticker on this venue.
/// A MIC with no suffix mapping is looked up bare, which can be another listing (`BHP` alone is
/// the NYSE ADR), unless the ticker already carries Yahoo's suffix. A security with no MIC is
/// looked up bare, as most of them are US shares entered by hand.
pub fn venue_supported(mic: Option<&str>, ticker: &str) -> bool {
    if ticker.starts_with(CRYPTO_PREFIX) {
        return false;
    }
    let blank = mic.is_none_or(|mic| mic.trim().is_empty());
    blank
        || mic.is_some_and(|mic| is_unsuffixed_mic(mic) || exchange_config(mic).is_some())
        || has_yahoo_suffix(ticker)
}

/// `Provider::YahooFinance#normalize_symbol`: whitespace becomes `-` (IBKR writes `BRK B`), then the
/// exchange's Yahoo suffix is attached once, with the exchange's share-class separator applied.
pub fn normalize_symbol(symbol: &str, mic: Option<&str>) -> String {
    let dashed = dash_whitespace(symbol);
    let Some(config) = mic.and_then(exchange_config) else {
        return dashed;
    };
    let base = dashed.strip_suffix(config.yahoo_suffix).unwrap_or(&dashed);
    let base = match config.share_class_separator {
        Some(separator) => base.replace('.', separator),
        None => base.to_string(),
    };
    format!("{base}{}", config.yahoo_suffix)
}

/// Each run of whitespace becomes one `-`, as Ruby's `gsub(/\s+/, "-")`.
fn dash_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push('-');
            }
            in_space = true;
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

/// `Provider::YahooFinance#normalize_currency_and_price`: Yahoo quotes some listings in minor units
/// (pence, cents), which become the major currency and a 1/100 price.
pub fn normalize_currency_and_price(currency: &str, price: Decimal) -> (String, Decimal) {
    let hundredth = Decimal::new(1, 2);
    match currency {
        "GBp" => ("GBP".to_string(), price * hundredth),
        "ZAc" => ("ZAR".to_string(), price * hundredth),
        _ => (currency.to_string(), price),
    }
}

/// `Provider::YahooFinance#default_currency_for_exchange`: resolves a Yahoo exchange name through
/// [`map_exchange_mic`]. `None` for an exchange RSure does not configure.
pub fn default_currency_for_exchange(yahoo_exchange_name: &str) -> Option<&'static str> {
    map_exchange_mic(yahoo_exchange_name)
        .and_then(|mic| exchange_config(&mic))
        .map(|config| config.default_currency)
}

/// `Provider::YahooFinance#map_exchange_mic`: Yahoo's exchange code to a MIC. An unknown code is
/// returned upcased, as Sure returns it; a blank one is `None`.
pub fn map_exchange_mic(exchange_code: &str) -> Option<String> {
    if exchange_code.trim().is_empty() {
        return None;
    }
    let upcased = exchange_code.to_uppercase();
    let mic = match upcased.trim() {
        "NMS" | "NGM" | "NCM" => "XNAS",
        "NYQ" => "XNYS",
        "PCX" | "PSX" => "ARCX",
        "ASE" | "AMX" => "XASE",
        // Yahoo's default venue, assumed to be NASDAQ.
        "YHD" => "XNAS",
        "TSE" | "TOR" => "XTSE",
        "CVE" | "VAN" => "XTSX",
        "CNQ" => "XCNQ",
        "NEO" => "NEOE",
        "LSE" | "LON" => "XLON",
        "GER" => "XETR",
        "FRA" => "XFRA",
        "PAR" => "XPAR",
        "AMS" => "XAMS",
        "BRU" => "XBRU",
        "SWX" => "XSWX",
        "HKG" => "XHKG",
        "TYO" => "XJPX",
        "ASX" => "XASX",
        "NSE" | "NSI" => "XNSE",
        "BSE" | "BOM" => "XBOM",
        "BVC" => "XBOG",
        "JKT" => "XIDX",
        _ => return Some(upcased),
    };
    Some(mic.to_string())
}

/// `Provider::YahooFinance#map_country_code`: a country from a Yahoo exchange name, by the first
/// pattern that matches (the order matters: `TSE` is Japan, `TSX` Canada).
pub fn map_country_code(exchange_name: &str) -> Option<&'static str> {
    if exchange_name.trim().is_empty() {
        return None;
    }
    let upcased = exchange_name.to_uppercase();
    let key = upcased.trim();
    let any = |words: &[&str]| words.iter().any(|word| key.contains(word));
    let country = if any(&["NASDAQ", "NYSE", "AMEX", "BATS", "IEX"]) {
        "US"
    } else if any(&["TSX", "TSXV", "CSE"]) {
        "CA"
    } else if any(&["LSE", "LONDON", "AIM"]) {
        "GB"
    } else if any(&["TOKYO", "TSE", "NIKKEI", "JASDAQ"]) {
        "JP"
    } else if any(&["ASX", "AUSTRALIA"]) {
        "AU"
    } else if any(&["EURONEXT", "PARIS", "AMSTERDAM", "BRUSSELS", "LISBON"]) {
        // Sure picks the Euronext country from the city, defaulting to France.
        if upcased.contains("AMSTERDAM") {
            "NL"
        } else if upcased.contains("BRUSSELS") {
            "BE"
        } else if upcased.contains("LISBON") {
            "PT"
        } else {
            "FR"
        }
    } else if any(&["FRANKFURT", "XETRA", "GETTEX"]) {
        "DE"
    } else if any(&["SIX", "ZURICH"]) {
        "CH"
    } else if any(&["BME", "MADRID"]) {
        "ES"
    } else if any(&["BORSA", "MILAN"]) {
        "IT"
    } else if any(&["OSLO", "OSE"]) {
        "NO"
    } else if any(&["STOCKHOLM", "OMX"]) {
        "SE"
    } else if any(&["COPENHAGEN"]) {
        "DK"
    } else if any(&["HELSINKI"]) {
        "FI"
    } else if any(&["VIENNA"]) {
        "AT"
    } else if any(&["WARSAW", "GPW"]) {
        "PL"
    } else if any(&["PRAGUE"]) {
        "CZ"
    } else if any(&["BUDAPEST"]) {
        "HU"
    } else if any(&["SHANGHAI", "SHENZHEN"]) {
        "CN"
    } else if words_with_gap(key, "HONG", "KONG") || any(&["HKG"]) {
        "HK"
    } else if any(&["KOREA", "KRX"]) {
        "KR"
    } else if any(&["SINGAPORE", "SGX"]) {
        "SG"
    } else if any(&["MUMBAI", "NSE", "BSE"]) {
        "IN"
    } else if words_with_gap(key, "SAO", "PAULO") || any(&["BOVESPA"]) {
        "BR"
    } else if any(&["MEXICO", "BMV"]) {
        "MX"
    } else if any(&["JSE", "JOHANNESBURG"]) {
        "ZA"
    } else if any(&["JAKARTA", "IDX"]) {
        "ID"
    } else {
        return None;
    };
    Some(country)
}

/// Whether `second` follows `first` in `text` with optional whitespace between (`HONG\s*KONG`).
fn words_with_gap(text: &str, first: &str, second: &str) -> bool {
    text.match_indices(first)
        .any(|(index, _)| text[index + first.len()..].trim_start().starts_with(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_pattern_needs_adjacent_words() {
        assert!(words_with_gap("HONG  KONG", "HONG", "KONG"));
        assert!(!words_with_gap("HON KONG", "HONG", "KONG"));
    }
}
