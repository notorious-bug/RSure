//! The IBKR screens are translated into every language Sure ships: each locale has the same
//! `ibkr_items` and Providers panel keys as English, so a language never falls back mid-page.

use kernel::i18n::{ensure_loaded, has_key};

const LOCALES: [&str; 19] = [
    "en", "ca", "de", "es", "fr", "hu", "id", "it", "nb", "nl", "pl", "pt-BR", "pt-PT", "ru", "tr",
    "uk", "vi", "zh-CN", "zh-TW",
];

const PANEL_KEYS: [&str; 12] = [
    "settings.providers.not_authorized",
    "settings.providers.sync_provider_in_progress",
    "settings.providers.bank_sync.page_title",
    "settings.providers.bank_sync.lede",
    "settings.providers.encryption_error.title",
    "settings.providers.ibkr_panel.add_connection",
    "settings.providers.ibkr_panel.steps.step_1",
    "settings.providers.ibkr_panel.steps.step_5",
    "settings.providers.ibkr_panel.sections.trades_fields",
    "settings.providers.ibkr_panel.configuration.all_other_options",
    "settings.providers.ibkr_panel.report_window_note",
    "settings.providers.ibkr_panel.not_configured",
];

#[test]
fn every_language_has_the_providers_panel_keys() {
    ensure_loaded();
    for locale in LOCALES {
        for key in PANEL_KEYS {
            assert!(has_key(locale, key), "{locale} is missing {key}");
        }
    }
}

#[test]
fn every_language_has_the_ibkr_items_keys() {
    ensure_loaded();
    let keys = ["ibkr_items.create.success", "ibkr_items.update.success"];
    for locale in LOCALES {
        for key in keys {
            assert!(has_key(locale, key), "{locale} is missing {key}");
        }
    }
}
