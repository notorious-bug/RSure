//! Sure: app/helpers/loans_helper.rb
//!
//! Option lists and CSS classes for the loan forms. Labels come from `kernel::i18n`, in the current
//! locale.

use kernel::i18n;

use crate::loan::{DAY_COUNT_CONVENTIONS, FIXED_RATE_TYPE, LeverageBand, Loan};

/// The two policies the insurance form offers, as `(label, value)` pairs.
pub fn loan_insurance_rate_type_options() -> Vec<(String, String)> {
    vec![
        (
            translate("loans.form.insurance_rate_type_level_term"),
            crate::engine::insurance::LEVEL_TERM.to_string(),
        ),
        (
            translate("loans.form.insurance_rate_type_decreasing_life"),
            crate::engine::insurance::DECREASING_LIFE.to_string(),
        ),
    ]
}

/// The text class for a leverage band. `None` (no deposit recorded) gets the neutral colour.
pub fn loan_leverage_band_class(band: Option<LeverageBand>) -> &'static str {
    match band {
        Some(LeverageBand::Conservative) => "text-success",
        Some(LeverageBand::Moderate) => "text-warning",
        Some(LeverageBand::High) => "text-destructive",
        None => "text-secondary",
    }
}

/// The rate types the form offers, plus the loan's own when a provider wrote one the form does not
/// know. Without it the select has no matching option and saving another field would silently turn
/// the loan fixed.
pub fn loan_rate_type_options(loan: &Loan) -> Vec<(String, String)> {
    let mut options = vec![
        (
            translate("loans.form.rate_type_fixed"),
            FIXED_RATE_TYPE.to_string(),
        ),
        (
            translate("loans.form.rate_type_variable"),
            "variable".to_string(),
        ),
        (
            translate("loans.form.rate_type_adjustable"),
            "adjustable".to_string(),
        ),
    ];
    let Some(rate_type) = loan
        .rate_type
        .as_deref()
        .filter(|rate_type| !rate_type.is_empty())
    else {
        return options;
    };
    if options.iter().any(|(_, value)| value == rate_type) {
        return options;
    }
    options.push((titleize(rate_type), rate_type.to_string()));
    options
}

/// The day-count conventions the engine offers, as `(label, value)` pairs.
pub fn loan_day_count_convention_options() -> Vec<(String, String)> {
    loan_day_count_convention_options_for(&DAY_COUNT_CONVENTIONS)
}

/// [`loan_day_count_convention_options`] over an explicit list of conventions. A convention with no
/// label panics rather than rendering a fallback: a missing key in every locale of the chain is a
/// bug in the locale files, not a value to show a borrower.
pub fn loan_day_count_convention_options_for(conventions: &[&str]) -> Vec<(String, String)> {
    conventions
        .iter()
        .map(|convention| {
            let key = format!("loans.form.day_count_convention_{convention}");
            (translate_strict(&key), convention.to_string())
        })
        .collect()
}

fn translate(key: &str) -> String {
    i18n::ensure_loaded();
    i18n::t(key)
}

/// Rails' `t(key, raise: true)`: panics when no locale of the fallback chain has the key. A key the
/// current locale lacks still falls back to English.
fn translate_strict(key: &str) -> String {
    let text = translate(key);
    assert!(
        !text.starts_with("Translation missing"),
        "missing translation: {key}"
    );
    text
}

/// Rails' `String#titleize` for a provider's rate type: underscores become spaces and each word is
/// capitalised, so `arm` reads `Arm`.
pub fn titleize(word: &str) -> String {
    word.replace('_', " ")
        .split(' ')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
