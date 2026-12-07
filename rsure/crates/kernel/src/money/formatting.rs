//! Sure's `lib/money/formatting.rb`, including the parts of Rails' `number_to_currency`
//! (`ActiveSupport::NumberHelper`) that `Money#format` relies on.

use std::fmt;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;

use super::Money;
use crate::i18n;

const NBSP: &str = "\u{A0}";

/// Locale groups by formatting pattern.
const EUROPEAN_SYMBOL_AFTER: &[&str] = &["de", "es", "it", "tr", "ca", "ro", "pt-PT"];
const SPACE_DELIMITER_SYMBOL_AFTER: &[&str] = &["pl", "nb", "hu"];
const EUROPEAN_SYMBOL_BEFORE: &[&str] = &["nl", "pt-BR"];
const INDIAN_GROUPING_CURRENCIES: &[&str] = &["INR"];
const INDIAN_LOCALES: &[&str] = &[
    "en-IN", "en-IND", "hi", "hi-IN", "mr-IN", "ta", "te", "bn", "gu", "kn", "ml", "pa",
];

/// Options a caller may pass to `Money#format`; anything left `None` comes from the currency and locale.
#[derive(Debug, Clone, Default)]
pub struct FormatOptions {
    /// Format for this locale instead of the current one.
    pub locale: Option<String>,
    /// `Some(true)` or `Some(false)` overrides the grouping chosen from the currency (INR) and locale.
    pub indian_grouping: Option<bool>,
    pub unit: Option<String>,
    pub precision: Option<u32>,
    pub delimiter: Option<String>,
    pub separator: Option<String>,
    pub format: Option<String>,
    /// Treat `precision` as significant digits.
    pub significant: Option<bool>,
}

/// What `Money#format_options` resolves from the currency and locale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatSettings {
    pub unit: String,
    pub precision: u32,
    pub delimiter: String,
    pub separator: String,
    /// `%u` is the unit and `%n` the number.
    pub format: String,
    /// Group digits in twos after the first three (lakh and crore).
    pub indian_grouping: bool,
}

impl Money {
    /// Formats in the current locale (`kernel::i18n::current_locale`).
    pub fn format(&self) -> String {
        self.format_with(&FormatOptions::default())
    }

    pub fn format_with(&self, options: &FormatOptions) -> String {
        self.format_in(&i18n::current_locale(), options)
    }

    /// Formats as if `ambient` were the current locale.
    pub fn format_in(&self, ambient: &str, options: &FormatOptions) -> String {
        let locale = options.locale.as_deref().unwrap_or(ambient);
        let mut settings = self.format_options(locale, options.indian_grouping);
        if let Some(unit) = &options.unit {
            settings.unit = unit.clone();
        }
        if let Some(precision) = options.precision {
            settings.precision = precision;
        }
        if let Some(delimiter) = &options.delimiter {
            settings.delimiter = delimiter.clone();
        }
        if let Some(separator) = &options.separator {
            settings.separator = separator.clone();
        }
        if let Some(format) = &options.format {
            settings.format = format.clone();
        }

        // A locale other than the current one keeps money at decimal precision, instead of
        // letting a locale such as hu round to significant digits.
        let explicit_locale = options
            .locale
            .as_deref()
            .is_some_and(|requested| requested != ambient);
        let significant = options.significant.or(explicit_locale.then_some(false));
        number_to_currency(self.amount, &settings, locale, significant)
    }

    /// The unit, precision, delimiter, separator and format `format` uses in `locale`.
    pub fn format_options(&self, locale: &str, indian_grouping: Option<bool>) -> FormatSettings {
        let currency = self.currency;
        let mut settings = FormatSettings {
            unit: self.symbol(),
            precision: currency.default_precision,
            delimiter: currency.delimiter.clone(),
            separator: currency.separator.clone(),
            format: currency.default_format.clone(),
            indian_grouping: false,
        };
        self.apply_locale_options(&mut settings, locale);

        let indian = indian_grouping.unwrap_or_else(|| {
            INDIAN_GROUPING_CURRENCIES.contains(&currency.iso_code.as_str())
                || is_indian_locale(locale)
        });
        settings.indian_grouping = indian;

        // Indian grouping and Indian locales always use Indian punctuation. A currency's own
        // separators can otherwise produce mixed output such as "€12.34.567,00".
        if indian || is_indian_locale(locale) {
            settings.delimiter = ",".into();
            settings.separator = ".".into();
        }
        settings
    }

    fn symbol(&self) -> String {
        let currency = self.currency;
        if currency.symbol == "$" && currency.iso_code != "USD" {
            format!("{}{}", &currency.iso_code[..2], currency.symbol)
        } else {
            currency.symbol.clone()
        }
    }

    fn apply_locale_options(&self, settings: &mut FormatSettings, locale: &str) {
        let set = |settings: &mut FormatSettings,
                   delimiter: &str,
                   separator: &str,
                   format: Option<&str>| {
            settings.delimiter = delimiter.into();
            settings.separator = separator.into();
            if let Some(format) = format {
                settings.format = format.into();
            }
        };
        let iso = self.currency.iso_code.as_str();

        if iso == "MXN" && locale == "es" {
            settings.format = "%n %u".into();
        } else if locale == "fr" {
            // French uses non-breaking spaces.
            set(settings, NBSP, ",", Some(&format!("%n{NBSP}%u")));
        } else if EUROPEAN_SYMBOL_AFTER.contains(&locale) {
            set(settings, ".", ",", Some("%n %u"));
        } else if SPACE_DELIMITER_SYMBOL_AFTER.contains(&locale) {
            set(settings, " ", ",", Some("%n %u"));
        } else if EUROPEAN_SYMBOL_BEFORE.contains(&locale) || (iso == "EUR" && locale == "pt") {
            set(settings, ".", ",", Some("%u %n"));
        } else if iso == "EUR" && matches!(locale, "en" | "en-IE" | "en_IE") {
            set(settings, ",", ".", None);
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

fn is_indian_locale(locale: &str) -> bool {
    INDIAN_LOCALES.contains(&locale)
}

/// Rails' number settings for a locale: `number.currency.format` over `number.format`, then
/// (for rounding only) `number.precision.format`. As in Rails, each of those is one whole hash
/// taken from the first locale in the fallback chain that has it, so a locale's `number.format`
/// is never mixed with English `number.currency.format` keys.
fn number_setting(locale: &str, name: &str, scopes: &[&str]) -> Option<Value> {
    scopes.iter().find_map(
        |scope| match i18n::find(locale, &format!("number.{scope}"))? {
            Value::Object(settings) => settings.get(name).cloned(),
            _ => None,
        },
    )
}

fn bool_setting(locale: &str, name: &str) -> bool {
    match number_setting(locale, name, &["currency.format", "format"]) {
        Some(Value::Bool(b)) => b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

fn round_strategy(locale: &str) -> RoundingStrategy {
    let mode = number_setting(
        locale,
        "round_mode",
        &["currency.format", "format", "precision.format"],
    );
    match mode.as_ref().and_then(Value::as_str).unwrap_or("default") {
        "half_even" | "banker" => RoundingStrategy::MidpointNearestEven,
        "half_down" => RoundingStrategy::MidpointTowardZero,
        "up" => RoundingStrategy::AwayFromZero,
        "down" | "truncate" => RoundingStrategy::ToZero,
        "ceiling" | "ceil" => RoundingStrategy::ToPositiveInfinity,
        "floor" => RoundingStrategy::ToNegativeInfinity,
        _ => RoundingStrategy::MidpointAwayFromZero, // "default" and "half_up"
    }
}

/// Rails' `number_to_currency` with the options `Money#format` passes.
fn number_to_currency(
    amount: Decimal,
    settings: &FormatSettings,
    locale: &str,
    significant: Option<bool>,
) -> String {
    let significant = significant.unwrap_or_else(|| bool_setting(locale, "significant"));
    let strip_insignificant_zeros = bool_setting(locale, "strip_insignificant_zeros");
    let strategy = round_strategy(locale);
    let precision = settings.precision as i32;

    let negative = amount.is_sign_negative() && !amount.is_zero();
    let number = amount.abs();
    // A negative that rounds to zero is shown without its sign.
    let half = Decimal::new(5, 1);
    let format = if negative && number * pow10(precision as u32) >= half {
        format!("-{}", settings.format)
    } else {
        settings.format.clone()
    };

    let absolute_precision = if significant && precision > 0 {
        precision - digit_count(number)
    } else {
        precision
    };
    let rounded = round_to(number, absolute_precision, strategy);

    let mut shown_precision = precision;
    if significant && precision > 0 {
        shown_precision = (precision - digit_count(rounded)).max(0);
    }
    let text = format!("{:.*}", shown_precision as usize, rounded);
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole.to_string(), Some(fraction.to_string())),
        None => (text, None),
    };
    let mut number_s = group_digits(&whole, &settings.delimiter, settings.indian_grouping);
    if let Some(fraction) = fraction {
        number_s.push_str(&settings.separator);
        number_s.push_str(&fraction);
    }
    if strip_insignificant_zeros {
        number_s = strip_zeros(number_s, &settings.separator);
    }

    format
        .replace("%n", &number_s)
        .replace("%u", &settings.unit)
}

/// Rounds to `dp` decimals; a negative `dp` rounds to tens, hundreds, and so on.
fn round_to(value: Decimal, dp: i32, strategy: RoundingStrategy) -> Decimal {
    if dp >= 0 {
        return value.round_dp_with_strategy(dp as u32, strategy);
    }
    let unit = pow10((-dp) as u32);
    (value / unit).round_dp_with_strategy(0, strategy) * unit
}

/// Rails' `RoundingHelper#digit_count`: `(Math.log10(n.abs) + 1).floor`.
fn digit_count(value: Decimal) -> i32 {
    if value.is_zero() {
        return 1;
    }
    (value.abs().to_f64().unwrap_or(1.0).log10() + 1.0).floor() as i32
}

fn pow10(n: u32) -> Decimal {
    Decimal::from_i128_with_scale(10_i128.pow(n), 0)
}

fn group_digits(whole: &str, delimiter: &str, indian: bool) -> String {
    let digits: Vec<char> = whole.chars().collect();
    let mut groups: Vec<String> = Vec::new();
    let mut end = digits.len();
    let mut size = 3;
    while end > 0 {
        let start = end.saturating_sub(size);
        groups.push(digits[start..end].iter().collect());
        end = start;
        if indian {
            size = 2;
        }
    }
    groups.reverse();
    groups.join(delimiter)
}

/// `1.200,50` becomes `1.200,5`, `1.200,00` becomes `1.200`.
fn strip_zeros(number: String, separator: &str) -> String {
    let Some(at) = number.rfind(separator) else {
        return number;
    };
    let fraction = &number[at + separator.len()..];
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return number;
    }
    let kept = fraction.trim_end_matches('0');
    if kept.is_empty() {
        number[..at].to_string()
    } else {
        format!("{}{}", &number[..at + separator.len()], kept)
    }
}
