//! Sure's `config/currencies.yml` (copied to `data/currencies.yml`) as `Currency` values.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub struct Currency {
    pub name: String,
    pub priority: i64,
    pub iso_code: String,
    pub iso_numeric: String,
    pub html_code: String,
    pub symbol: String,
    pub minor_unit: String,
    pub minor_unit_conversion: u64,
    /// Blank for some cryptocurrencies.
    pub smallest_denomination: Option<i64>,
    pub separator: String,
    pub delimiter: String,
    pub default_format: String,
    pub default_precision: u32,
}

#[derive(Deserialize)]
struct Raw {
    name: Option<String>,
    priority: Option<i64>,
    iso_code: String,
    #[serde(default)]
    iso_numeric: Value,
    #[serde(default)]
    html_code: Option<String>,
    symbol: Option<String>,
    #[serde(default)]
    minor_unit: Option<String>,
    minor_unit_conversion: Option<u64>,
    #[serde(default)]
    smallest_denomination: Value,
    separator: Option<String>,
    delimiter: Option<String>,
    default_format: Option<String>,
    default_precision: Option<u32>,
}

impl From<Raw> for Currency {
    fn from(raw: Raw) -> Self {
        Currency {
            name: raw.name.unwrap_or_default(),
            priority: raw.priority.unwrap_or(100),
            iso_code: raw.iso_code,
            iso_numeric: match raw.iso_numeric {
                Value::String(s) => s,
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            },
            html_code: raw.html_code.unwrap_or_default(),
            symbol: raw.symbol.unwrap_or_default(),
            minor_unit: raw.minor_unit.unwrap_or_default(),
            minor_unit_conversion: raw.minor_unit_conversion.unwrap_or(1),
            smallest_denomination: raw.smallest_denomination.as_i64(),
            separator: raw.separator.unwrap_or_else(|| ".".into()),
            delimiter: raw.delimiter.unwrap_or_else(|| ",".into()),
            default_format: raw.default_format.unwrap_or_else(|| "%u%n".into()),
            default_precision: raw.default_precision.unwrap_or(2),
        }
    }
}

/// Keyed by lowercase ISO code, in file order of the keys sorted alphabetically.
static CURRENCIES: LazyLock<BTreeMap<String, Currency>> = LazyLock::new(|| {
    let raw: BTreeMap<String, Raw> =
        serde_saphyr::from_str(include_str!("../../data/currencies.yml"))
            .expect("data/currencies.yml parses");
    raw.into_iter()
        .map(|(key, raw)| (key, raw.into()))
        .collect()
});

impl Currency {
    /// Looks a currency up by ISO code, in any case.
    pub fn find(iso: &str) -> Option<&'static Currency> {
        CURRENCIES.get(&iso.to_lowercase())
    }

    pub fn all() -> impl ExactSizeIterator<Item = &'static Currency> {
        CURRENCIES.values()
    }

    /// For select boxes: by priority, then name.
    pub fn as_options() -> Vec<&'static Currency> {
        let mut all: Vec<_> = Self::all().collect();
        all.sort_by(|a, b| (a.priority, &a.name).cmp(&(b.priority, &b.name)));
        all
    }

    /// The twelve highest-priority currencies.
    pub fn popular() -> Vec<&'static Currency> {
        let mut all: Vec<_> = Self::all().collect();
        all.sort_by_key(|currency| currency.priority);
        all.truncate(12);
        all
    }

    /// The smallest amount shown: `10^-default_precision`.
    pub fn step(&self) -> Decimal {
        Decimal::new(1, self.default_precision)
    }
}
