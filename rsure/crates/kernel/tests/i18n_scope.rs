//! The request-scoped locale.

use kernel::i18n;

#[test]
fn the_locale_defaults_to_english() {
    assert_eq!(i18n::current_locale(), "en");
}

#[tokio::test]
async fn scope_sets_the_locale_for_t() {
    i18n::ensure_loaded();
    let (locale, text) = i18n::scope("de", async {
        (i18n::current_locale(), i18n::t("defaults.common.close"))
    })
    .await;
    assert_eq!(locale, "de");
    assert_eq!(text, "Schließen");
    assert_eq!(i18n::current_locale(), "en");
}
