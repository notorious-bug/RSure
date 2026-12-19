//! `settings/_settings_nav`: the settings pages' side navigation, shared by every crate that
//! renders a settings page. `active` is the key of the current page.

use crate::html::{Html, escape};
use crate::i18n::t_or;

pub fn settings_nav(active: &str) -> Html {
    let links = [
        (
            "profile",
            "/settings/profile",
            "settings.settings_nav.profile_label",
            "Profile",
        ),
        (
            "providers",
            "/settings/providers",
            "settings.settings_nav.bank_sync_label",
            "Bank sync",
        ),
        (
            "preferences",
            "/settings/preferences",
            "settings.settings_nav.preferences_label",
            "Preferences",
        ),
        (
            "appearance",
            "/settings/appearance",
            "settings.settings_nav.appearance_label",
            "Appearance",
        ),
        (
            "categories",
            "/categories",
            "settings.settings_nav.categories_label",
            "Categories",
        ),
        ("tags", "/tags", "settings.settings_nav.tags_label", "Tags"),
        (
            "merchants",
            "/family_merchants",
            "settings.settings_nav.merchants_label",
            "Merchants",
        ),
        (
            "hosting",
            "/settings/hosting",
            "settings.settings_nav.self_hosting_label",
            "Self-Hosting",
        ),
    ];
    let pages: Vec<_> = links.iter().map(|(_, path, key, fallback)| serde_json::json!({"path": path, "label": t_or(key, fallback)})).collect();
    let pages = escape(&serde_json::to_string(&pages).unwrap_or_default());
    let items = links.iter().map(|(key, path, label_key, fallback)| {
        let current = if *key == active { " aria-current=\"page\"" } else { "" };
        let style = if *key == active { "bg-container text-primary" } else { "text-secondary hover:text-primary" };
        format!("<li data-settings-search-target=\"item\" data-page-path=\"{path}\" data-search-label=\"{label}\" data-search-text=\"{label}\"><a href=\"{path}\"{current} class=\"block rounded-lg px-3 py-2 text-sm {style}\">{label}</a></li>", label = escape(&t_or(label_key, fallback)))
    }).collect::<String>();
    Html::raw(format!(
        "<div class=\"space-y-4\" data-controller=\"settings-search\" data-settings-search-pages-value=\"{pages}\" data-settings-search-scope-value=\"settings\"><label class=\"block\"><span class=\"sr-only\">Search settings</span><input type=\"search\" placeholder=\"Search settings…\" class=\"w-full rounded-lg border border-primary bg-container px-3 py-2 text-sm\" data-settings-search-target=\"input\" data-action=\"input->settings-search#filter keydown->settings-search#keydown focus->settings-search#load\"></label><div data-settings-search-target=\"results\" class=\"hidden\"><ul id=\"settings-search-listbox\" role=\"listbox\"></ul><p data-settings-search-target=\"empty\" class=\"hidden px-3 py-2 text-sm text-secondary\" role=\"status\">No settings found.</p><template data-settings-search-target=\"template\"><li role=\"presentation\"><a href=\"#\" role=\"option\" class=\"flex items-center gap-2 rounded-lg px-3 py-2 text-sm text-primary\"><span data-slot=\"icon\"></span><span data-slot=\"title\"></span><span data-slot=\"subtitle\"></span></a></li></template></div><div data-settings-search-target=\"nav\"><nav aria-label=\"Settings\" class=\"flex flex-col gap-1\"><ul>{items}</ul></nav></div></div>"
    ))
}
