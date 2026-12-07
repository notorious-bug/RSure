//! `t` and `t_with` against the copied locale files.

use kernel::i18n;

#[test]
fn translates_in_the_default_locale() {
    i18n::ensure_loaded();
    assert_eq!(i18n::t("defaults.common.close"), "Close");
}

#[test]
fn translates_in_another_locale() {
    i18n::ensure_loaded();
    assert_eq!(i18n::t_in("de", "defaults.common.close"), "Schließen");
}

#[test]
fn a_regional_locale_falls_back_to_its_language() {
    i18n::ensure_loaded();
    // fr-CA.yml has no `defaults` section; fr.yml does.
    assert_eq!(i18n::t_in("fr-CA", "defaults.common.close"), "Fermer");
}

#[test]
fn a_missing_key_falls_back_to_english() {
    i18n::ensure_loaded();
    // Only English and 14 other locales carry mcp.errors; it.yml does not.
    assert_eq!(
        i18n::t_in("it", "mcp.errors.invalid_session_id"),
        "Invalid MCP session id"
    );
}

#[test]
fn an_unknown_key_reports_the_missing_translation() {
    i18n::ensure_loaded();
    assert_eq!(
        i18n::t_in("de", "no.such.key"),
        "Translation missing: de.no.such.key"
    );
}

#[test]
fn interpolates_named_values() {
    i18n::ensure_loaded();
    assert_eq!(
        i18n::t_with(
            "activerecord.errors.messages.record_invalid",
            &[("errors", &"Name can't be blank")]
        ),
        "Validation failed: Name can't be blank"
    );
}

#[test]
fn count_selects_the_plural_form_and_fills_in_count() {
    i18n::ensure_loaded();
    assert_eq!(
        i18n::t_with("datetime.distance_in_words.x_days", &[("count", &1)]),
        "1 day"
    );
    assert_eq!(
        i18n::t_with("datetime.distance_in_words.x_days", &[("count", &3)]),
        "3 days"
    );
}
