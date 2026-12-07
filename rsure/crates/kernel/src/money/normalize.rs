//! Currency-code normalisation for provider data (Sure's `CurrencyNormalizable#parse_currency`).

use super::Currency;

/// `"  usd "` is `Some("USD")`. Blank values, anything that is not three letters, and codes
/// `Currency` does not know (such as ISO's "XXX") are `None`.
pub fn parse_currency(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty() {
        return None;
    }
    let normalized = value.trim().to_uppercase();
    if normalized.len() != 3 || !normalized.bytes().all(|b| b.is_ascii_uppercase()) {
        tracing::warn!("Invalid currency code '{value}', defaulting to fallback");
        return None;
    }
    if Currency::find(&normalized).is_none() {
        tracing::warn!("Invalid currency code '{value}', defaulting to fallback");
        return None;
    }
    Some(normalized)
}
