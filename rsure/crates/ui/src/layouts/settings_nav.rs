use crate::html::{Html, escape};
use crate::i18n::t;

fn translated(key: &str, fallback: &str) -> String {
    let label = t(key);
    if label == key { fallback.into() } else { label }
}

pub fn settings_nav(path: &str) -> Html {
    let links = [
        (
            "profile",
            "/settings/profile",
            "settings.settings_nav.profile_label",
            "Profile",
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
    ];
    let pages: Vec<_> = links.iter().map(|(_, path, key, fallback)| serde_json::json!({"path": path, "label": translated(key, fallback)})).collect();
    let pages = escape(&serde_json::to_string(&pages).unwrap_or_default());
    let items = links.iter().map(|(_, href, label_key, fallback)| {
        let active = path == *href || path.starts_with(&format!("{href}/"));
        let current = if active { " aria-current=\"page\"" } else { "" };
        let style = if active { "bg-container text-primary" } else { "text-secondary hover:text-primary" };
        format!("<li data-settings-search-target=\"item\" data-page-path=\"{href}\" data-search-label=\"{label}\" data-search-text=\"{label}\"><a href=\"{href}\"{current} class=\"block rounded-lg px-3 py-2 text-sm {style}\">{label}</a></li>", label = escape(&translated(label_key, fallback)))
    }).collect::<String>();
    Html::raw(format!(
        "<div class=\"space-y-4\" data-controller=\"settings-search\" data-settings-search-pages-value=\"{pages}\" data-settings-search-scope-value=\"settings\"><label class=\"block\"><span class=\"sr-only\">Search settings</span><input type=\"search\" placeholder=\"Search settings…\" class=\"w-full rounded-lg border border-primary bg-container px-3 py-2 text-sm\" data-settings-search-target=\"input\" data-action=\"input->settings-search#filter keydown->settings-search#keydown focus->settings-search#load\"></label><div data-settings-search-target=\"results\" class=\"hidden\"><ul id=\"settings-search-listbox\" role=\"listbox\"></ul><p data-settings-search-target=\"empty\" class=\"hidden px-3 py-2 text-sm text-secondary\" role=\"status\">No settings found.</p><template data-settings-search-target=\"template\"><li role=\"presentation\"><a href=\"#\" role=\"option\" class=\"flex items-center gap-2 rounded-lg px-3 py-2 text-sm text-primary\"><span data-slot=\"icon\"></span><span data-slot=\"title\"></span><span data-slot=\"subtitle\"></span></a></li></template></div><div data-settings-search-target=\"nav\"><nav aria-label=\"Settings\" class=\"flex flex-col gap-1\"><ul>{items}</ul></nav></div></div>"
    ))
}
