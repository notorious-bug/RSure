//! `RecurringTransactionsHelper`: the labels, tones and option lists the recurring-transactions
//! views share.

use kernel::models::RecurringStatus;
use kernel::money::Money;
use ui::helpers::format_money;
use ui::i18n::t;

use crate::engine::frequency_preset::{PRESETS, PresetKey};

/// `format_money(money)`, the amount every list shows.
pub fn money_text(money: &Money) -> String {
    format_money(Some(money)).unwrap_or_default()
}

/// Sure's `recurring_status_pill_tone`: the tone a status badges with.
pub fn status_pill_tone(status: RecurringStatus) -> &'static str {
    match status {
        RecurringStatus::Active => "success",
        RecurringStatus::Suggested => "warning",
        _ => "neutral",
    }
}

/// `frequency_preset_options`: the named presets, then the custom options the picker needs.
pub fn frequency_preset_options(detected: PresetKey) -> Vec<(String, &'static str)> {
    let mut options: Vec<(String, &'static str)> = PRESETS
        .iter()
        .map(|preset| {
            (
                t(&format!("recurring_transactions.frequency_presets.{}", preset.as_str())),
                preset.as_str(),
            )
        })
        .collect();
    if detected == PresetKey::Custom {
        options.push((
            t("recurring_transactions.frequency_presets.custom"),
            PresetKey::Custom.as_str(),
        ));
    }
    options.push((
        t("recurring_transactions.frequency_presets.interval"),
        PresetKey::Interval.as_str(),
    ));
    options
}
