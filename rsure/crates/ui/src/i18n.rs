//! Translation lookups for components, over `kernel::i18n`. Values come back as plain strings;
//! the component escapes them where it writes them into markup.

use std::fmt::Display;

use crate::html::{Html, escape};

pub fn t(key: &str) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t(key)
}

pub fn t_with(key: &str, args: &[(&str, &dyn Display)]) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t_with(key, args)
}

/// Rails' `t` for a key ending in `_html`: interpolated values are escaped and the result is
/// markup. Any other key is escaped as a whole.
pub fn t_html(key: &str, args: &[(&str, &dyn Display)]) -> Html {
    if !key.ends_with("_html") {
        return Html::text(t_with(key, args));
    }
    let escaped: Vec<(&str, String)> = args
        .iter()
        .map(|(n, v)| (*n, escape(&v.to_string())))
        .collect();
    let args: Vec<(&str, &dyn Display)> = escaped
        .iter()
        .map(|(n, v)| (*n, v as &dyn Display))
        .collect();
    Html::raw(t_with(key, &args))
}

/// `t(key, default:)`: the translation, or `default` when the key is missing.
pub fn t_or(key: &str, default: &str) -> String {
    kernel::i18n::ensure_loaded();
    if kernel::i18n::has_key(&kernel::i18n::current_locale(), key) {
        kernel::i18n::t(key)
    } else {
        default.to_string()
    }
}
