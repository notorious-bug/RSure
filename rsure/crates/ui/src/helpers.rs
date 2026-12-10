//! Sure's shared view helpers (`ApplicationHelper`, `CustomConfirm`) as plain functions. Askama
//! templates call them directly (`{{ helpers::mask_last4(v) }}`); `Html`-returning ones need no
//! `|safe`.

use chrono::NaiveDate;
use kernel::{
    i18n,
    money::{Currency, Money},
};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::i18n::t;

/// Masks an identifier down to its last 4 characters (`•••1234`); `None` for blank input.
pub fn mask_last4(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    let chars: Vec<char> = value.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    Some(format!("•••{tail}"))
}

/// Locale-aware ordinal, as Sure's `localized_ordinal`: Catalan has its own suffixes; a locale that
/// defines `number.nth.ordinals` (Spanish leaves it empty) uses that suffix; English is the default.
pub fn localized_ordinal(number: i64) -> String {
    i18n::ensure_loaded();
    let locale = i18n::current_locale();
    if locale != "ca" && i18n::has_key(&locale, "number.nth.ordinals") {
        return format!("{number}{}", i18n::t_in(&locale, "number.nth.ordinals"));
    }
    if locale == "ca" {
        let suffix = match number {
            1 | 3 => "r",
            2 => "n",
            4 => "t",
            _ => "è",
        };
        return format!("{number}{suffix}");
    }
    let tens = number.abs() % 100;
    let suffix = if (11..=13).contains(&tens) {
        "th"
    } else {
        match number.abs() % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{number}{suffix}")
}

/// Appends `alpha` (0 to 1) to a hex colour as two hex digits.
pub fn hex_with_alpha(hex: &str, alpha: f64) -> String {
    format!("{hex}{:02x}", (alpha * 255.0).round() as u8)
}

/// Whether the nav entry at `path` is the current page: an exact match, or a prefix match for
/// anything but the root.
pub fn page_active(current_path: &str, path: &str) -> bool {
    current_path == path || (current_path.starts_with(path) && path != "/")
}

/// `format_date`: the family's own strftime pattern when it has one, else the locale's format
/// (`default`, `long`, `short`, or a pattern).
pub fn format_date(date: NaiveDate, format: &str, family_date_format: Option<&str>) -> String {
    match family_date_format.filter(|f| !f.is_empty()) {
        Some(pattern) => date.format(pattern).to_string(),
        None => {
            i18n::ensure_loaded();
            i18n::l_date(date, format)
        }
    }
}

pub fn format_money(money: Option<&Money>) -> Option<String> {
    money.map(Money::format)
}

/// Each native currency's total formatted on its own, in order of first appearance.
/// Callers leave out transfers first. An empty collection gives an empty string.
pub fn totals_by_currency(items: &[Money], separator: &str, negate: bool) -> String {
    let mut totals: Vec<(String, Money)> = Vec::new();
    for item in items {
        let code = item.currency().iso_code.clone();
        match totals.iter_mut().find(|(c, _)| *c == code) {
            Some((_, total)) => *total = *total + *item,
            None => totals.push((code, *item)),
        }
    }
    totals
        .into_iter()
        .map(|(_, total)| if negate { -total } else { total }.format())
        .collect::<Vec<_>>()
        .join(separator)
}

/// `"Euro (EUR)"`.
pub fn currency_label(code: &str) -> String {
    match Currency::find(code) {
        Some(currency) => format!("{} ({})", currency.name, currency.iso_code),
        None => code.to_string(),
    }
}

/// The currency codes a family can pick: its own and the enabled ones, plus `extra`. A family with
/// no custom list (`enabled` is `None`) and no family at all get every currency.
pub fn currency_picker_options(
    primary: Option<&str>,
    enabled: Option<&[String]>,
    extra: &[&str],
) -> Vec<String> {
    let (Some(primary), Some(enabled)) = (primary, enabled) else {
        return Currency::as_options()
            .iter()
            .map(|c| c.iso_code.clone())
            .collect();
    };
    let mut codes: Vec<String> = Vec::new();
    for code in std::iter::once(primary)
        .chain(enabled.iter().map(String::as_str))
        .chain(extra.iter().copied())
    {
        let code = code.trim().to_uppercase();
        if Currency::find(&code).is_some() && !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

/// A holding quantity with precision adapted to its size (more decimals for small crypto amounts).
pub fn format_quantity(qty: Decimal, exact: bool) -> String {
    if qty.is_zero() {
        return "0".into();
    }
    let abs = qty.abs();
    let precision = if exact {
        18
    } else if abs >= Decimal::ONE {
        1
    } else if abs >= Decimal::new(1, 2) {
        2
    } else if abs >= Decimal::new(1, 4) {
        4
    } else {
        8
    };
    qty.round_dp_with_strategy(precision, RoundingStrategy::MidpointAwayFromZero)
        .normalize()
        .to_string()
}

pub fn family_moniker(label: Option<&str>) -> String {
    label
        .map(str::to_string)
        .unwrap_or_else(|| t("shared.family_moniker.singular"))
}

pub fn family_moniker_downcase(label: Option<&str>) -> String {
    family_moniker(label).to_lowercase()
}

pub fn family_moniker_plural(label: Option<&str>) -> String {
    label
        .map(str::to_string)
        .unwrap_or_else(|| t("shared.family_moniker.plural"))
}

pub fn family_moniker_plural_downcase(label: Option<&str>) -> String {
    family_moniker_plural(label).to_lowercase()
}

/// `String#titleize` as far as record names need it.
fn titleize(text: &str) -> String {
    let mut underscored = String::new();
    let mut prev: Option<char> = None;
    for c in text.chars() {
        if c.is_uppercase() && prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
            underscored.push('_');
        }
        underscored.push(c.to_ascii_lowercase());
        prev = Some(c);
    }
    let words = underscored.replace('_', " ");
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in words.chars() {
        let after_word_char = prev.is_some_and(|p| p.is_alphanumeric() || p == '_');
        let after_quote = prev.is_some_and(|p| matches!(p, '\'' | '’' | '`' | '(' | ')'));
        if !after_word_char && !after_quote && c.is_ascii_lowercase() {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
        prev = Some(c);
    }
    out
}

/// The data `confirm_dialog_controller.js` reads to replace the browser confirm. Every field is
/// shown as text, so record names go in unescaped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomConfirm {
    title: String,
    body: String,
    btn_text: String,
    btn_variant: &'static str,
}

impl CustomConfirm {
    /// The default confirmation, or a destructive one when `destructive` is set.
    pub fn new() -> Self {
        Self::build(
            t("shared.custom_confirm.default_title"),
            t("shared.custom_confirm.default_body"),
            t("shared.custom_confirm.default_btn_text"),
            false,
            false,
        )
    }

    pub fn destructive(mut self, high_severity: bool) -> Self {
        self.btn_variant = if high_severity {
            "destructive"
        } else {
            "outline-destructive"
        };
        self
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = title.into();
        self
    }

    pub fn body(mut self, body: &str) -> Self {
        self.body = body.into();
        self
    }

    pub fn btn_text(mut self, text: &str) -> Self {
        self.btn_text = text.into();
        self
    }

    fn build(title: String, body: String, btn_text: String, destructive: bool, high: bool) -> Self {
        let btn_variant = match (destructive, high) {
            (false, _) => "primary",
            (true, true) => "destructive",
            (true, false) => "outline-destructive",
        };
        CustomConfirm {
            title,
            body,
            btn_text,
            btn_variant,
        }
    }

    /// Titleized in the title and button, downcased in the body, as the English copy was.
    pub fn for_resource_deletion(resource_name: &str, high_severity: bool) -> Self {
        let title_name = titleize(resource_name);
        let lower = resource_name.to_lowercase();
        Self::build(
            crate::i18n::t_with(
                "shared.custom_confirm.resource_deletion_title",
                &[("resource", &title_name)],
            ),
            crate::i18n::t_with(
                "shared.custom_confirm.resource_deletion_body",
                &[("resource", &lower)],
            ),
            crate::i18n::t_with(
                "shared.custom_confirm.resource_deletion_btn_text",
                &[("resource", &title_name)],
            ),
            true,
            high_severity,
        )
    }

    /// The `data-turbo-confirm` JSON.
    pub fn to_data_attribute(&self) -> serde_json::Value {
        serde_json::json!({
            "title": self.title,
            "body": self.body,
            "confirmText": self.btn_text,
            "variant": self.btn_variant,
        })
    }
}

impl Default for CustomConfirm {
    fn default() -> Self {
        Self::new()
    }
}
