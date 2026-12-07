//! Translation lookups for components. `kernel::i18n` is not on main yet, so `t` answers the English
//! strings the design-system components need from a fixed table; switch the body to
//! `kernel::i18n::t` when it lands.

use std::fmt::Display;

pub fn t(key: &str) -> String {
    match key {
        "ds.alert.variants.info" => "Info",
        "ds.alert.variants.success" => "Success",
        "ds.alert.variants.warning" => "Warning",
        "ds.alert.variants.error" | "ds.alert.variants.destructive" => "Error",
        "ds.pill.aria_label" => "%{label}",
        "ds.pill.default_label" => "Preview",
        "ds.dialog.close" => "Close",
        "ds.popover.avatar_default_label" => "Open menu",
        "ds.tooltip.trigger_label" => "More info",
        "ds.link.opens_in_new_tab" => "(opens in new tab)",
        "helpers.select.default_label" => "Select...",
        "helpers.select.search_placeholder" => "Search",
        "UI.period_picker.aria_label" => "Time period: %{period}",
        other => other,
    }
    .to_string()
}

pub fn t_with(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut text = t(key);
    for (name, value) in args {
        text = text.replace(&format!("%{{{name}}}"), &value.to_string());
    }
    text
}
