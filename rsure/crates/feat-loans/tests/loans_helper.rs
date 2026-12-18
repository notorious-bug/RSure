//! Sure: test/helpers/loans_helper_test.rb
//!
//! The day-count convention options, built from the engine's constant with a translated label each.

use std::path::Path;

use feat_loans::helpers::{
    loan_day_count_convention_options, loan_day_count_convention_options_for,
};
use feat_loans::loan::DAY_COUNT_CONVENTIONS;
use kernel::i18n;

/// The locales that ship loan labels, from the `rsure/locales/loans` file names (Sure's
/// `I18n.available_locales`).
fn loan_locales() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/loans");
    let mut locales = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("the loan locale files") {
        let path = entry.expect("a readable directory entry").path();
        if path.extension().is_some_and(|ext| ext == "yml") {
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            locales.push(stem.expect("a UTF-8 locale file name").to_string());
        }
    }
    locales.sort();
    locales
}

/// Sure: test/helpers/loans_helper_test.rb: "every day-count convention the engine offers has a label"
#[test]
fn every_day_count_convention_the_engine_offers_has_a_label() {
    i18n::ensure_loaded();

    let options = loan_day_count_convention_options();

    assert_eq!(DAY_COUNT_CONVENTIONS.len(), options.len());
    for (label, value) in &options {
        assert!(
            DAY_COUNT_CONVENTIONS.contains(&value.as_str()),
            "{value} is not an engine convention"
        );
        assert!(!label.trim().is_empty(), "{value} has no label");
        assert!(
            !label.to_lowercase().contains("translation missing"),
            "{value} has no label: {label}"
        );
    }
}

/// Sure: test/helpers/loans_helper_test.rb: "a convention with no label fails loudly rather than rendering a fallback"
#[test]
fn a_convention_with_no_label_fails_loudly_rather_than_rendering_a_fallback() {
    // `raise: true` is what makes a missing label a failure: a key missing in every locale must not
    // render the literal "translation missing" string in the form.
    i18n::ensure_loaded();
    let mut conventions = DAY_COUNT_CONVENTIONS.to_vec();
    conventions.push("convention_with_no_label");

    let result = std::panic::catch_unwind(|| loan_day_count_convention_options_for(&conventions));

    let payload = result.expect_err("a convention with no label must not render");
    let message = payload
        .downcast_ref::<String>()
        .expect("a formatted panic message");
    assert!(message.contains("convention_with_no_label"), "{message}");
}

/// Sure: test/helpers/loans_helper_test.rb: "a locale without its own labels falls back to English rather than failing"
#[tokio::test]
async fn a_locale_without_its_own_labels_falls_back_to_english_rather_than_failing() {
    // A user whose locale does not carry these labels must get the English ones through the
    // fallbacks, not an error. The raise is for a key missing in every locale, covered above.
    i18n::ensure_loaded();
    let key = "loans.form.day_count_convention_actual_365";
    let locale = loan_locales()
        .into_iter()
        .find(|candidate| !i18n::has_key(candidate, key));
    assert!(
        locale.is_some(),
        "the precondition is a locale that does not carry the label itself"
    );
    let locale = locale.expect("checked above");

    let english = i18n::scope("en", async { loan_day_count_convention_options() }).await;
    let untranslated = i18n::scope(&locale, async { loan_day_count_convention_options() }).await;

    assert_eq!(english, untranslated);
}
