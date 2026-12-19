//! Translations from Sure's YAML locale files: `t` with interpolation and plurals, `l` for dates and numbers.

mod plural;
mod strftime;

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

use anyhow::Context;
use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde_json::Value;

pub const DEFAULT_LOCALE: &str = "en";

#[derive(Default)]
struct Store {
    /// Locale name to its merged translation tree.
    locales: BTreeMap<String, Value>,
}

static STORE: LazyLock<RwLock<Store>> = LazyLock::new(|| RwLock::new(Store::default()));

/// Loads every `*.yml` under `dir`, replacing what was loaded before.
/// Later files (in path order) win over earlier ones, as in Rails.
pub fn init(dir: &Path) -> anyhow::Result<()> {
    let mut files = Vec::new();
    collect_yml(dir, &mut files)
        .with_context(|| format!("reading locales in {}", dir.display()))?;
    files.sort();

    let mut store = Store::default();
    for file in files {
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("reading {}", file.display()))?;
        merge_document(&mut store, &text).with_context(|| format!("parsing {}", file.display()))?;
    }
    *STORE.write().expect("locale store poisoned") = store;
    Ok(())
}

/// Loads the workspace's `rsure/locales` unless something is loaded already.
pub fn ensure_loaded() {
    if STORE
        .read()
        .expect("locale store poisoned")
        .locales
        .is_empty()
    {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales");
        init(&dir).expect("loading rsure/locales");
    }
}

/// Merges one locale YAML document (`en: { … }`) into the loaded translations.
pub fn store_translations(yaml: &str) -> anyhow::Result<()> {
    let mut store = STORE.write().expect("locale store poisoned");
    merge_document(&mut store, yaml)
}

fn collect_yml(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_yml(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "yml") {
            out.push(path);
        }
    }
    Ok(())
}

fn merge_document(store: &mut Store, yaml: &str) -> anyhow::Result<()> {
    let doc: Value = serde_saphyr::from_str(yaml)?;
    let Value::Object(roots) = doc else {
        return Ok(()); // an empty file
    };
    for (locale, tree) in roots {
        let slot = store.locales.entry(locale).or_insert(Value::Null);
        deep_merge(slot, tree);
    }
    Ok(())
}

fn deep_merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                deep_merge(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (slot, value) => *slot = value,
    }
}

fn lookup<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(tree, |node, part| node.get(part))
}

/// Translates `key` in the current locale.
pub fn t(key: &str) -> String {
    t_in(&current_locale(), key)
}

/// Translates `key` in the current locale, filling `%{name}` placeholders from `args`.
/// A `count` argument also selects the plural form.
pub fn t_with(key: &str, args: &[(&str, &dyn Display)]) -> String {
    t_in_with(&current_locale(), key, args)
}

/// Translates `key` in `locale`, falling back to the parent locale and then English.
pub fn t_in(locale: &str, key: &str) -> String {
    t_in_with(locale, key, &[])
}

/// `t_with` for an explicit locale.
pub fn t_in_with(locale: &str, key: &str, args: &[(&str, &dyn Display)]) -> String {
    let count = args
        .iter()
        .find(|(name, _)| *name == "count")
        .and_then(|(_, value)| value.to_string().parse::<Decimal>().ok());
    let store = STORE.read().expect("locale store poisoned");
    for candidate in fallback_chain(locale) {
        let Some(entry) = store
            .locales
            .get(&candidate)
            .and_then(|tree| lookup(tree, key))
        else {
            continue;
        };
        let text = match (entry, count) {
            (Value::String(text), _) => text,
            (Value::Object(forms), Some(count)) => {
                let form = if count.is_zero() && forms.contains_key("zero") {
                    "zero"
                } else {
                    plural::category(&candidate, count)
                };
                match forms.get(form).or_else(|| forms.get("other")) {
                    Some(Value::String(text)) => text,
                    _ => continue,
                }
            }
            _ => continue,
        };
        return interpolate(text, args);
    }
    format!("Translation missing: {locale}.{key}")
}

fn interpolate(text: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("%{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        match args.iter().find(|(arg, _)| *arg == &after[..end]) {
            Some((_, value)) => out.push_str(&value.to_string()),
            None => out.push_str(&rest[start..start + 3 + end]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `t`, or `default` when no locale in the fallback chain has the key.
pub fn t_or(key: &str, default: &str) -> String {
    t_or_with(key, default, &[])
}

/// `t_with`, with `default` (interpolated too) when no locale in the fallback chain has the key.
pub fn t_or_with(key: &str, default: &str, args: &[(&str, &dyn Display)]) -> String {
    let locale = current_locale();
    if find(&locale, key).is_some() {
        t_in_with(&locale, key, args)
    } else {
        interpolate(default, args)
    }
}

/// Rails' `number_to_percentage(value, precision:, strip_insignificant_zeros:)` in the current
/// locale: halves round away from zero, the separator, thousands delimiter and `%n%` format come
/// from `number.format` and `number.percentage.format`.
pub fn number_to_percentage(
    value: Decimal,
    precision: u32,
    strip_insignificant_zeros: bool,
) -> String {
    let rounded = value.round_dp_with_strategy(
        precision,
        rust_decimal::RoundingStrategy::MidpointAwayFromZero,
    );
    let digits = format!("{:.*}", precision as usize, rounded.abs());
    let (integer, fraction) = digits
        .split_once('.')
        .map_or((digits.as_str(), ""), |(integer, fraction)| {
            (integer, fraction)
        });
    let fraction = if strip_insignificant_zeros {
        fraction.trim_end_matches('0')
    } else {
        fraction
    };
    let delimiter = t_or("number.percentage.format.delimiter", "");
    let separator = t_or("number.format.separator", ".");
    let mut grouped = String::new();
    for (index, digit) in integer.chars().enumerate() {
        if index > 0 && (integer.len() - index) % 3 == 0 {
            grouped.push_str(&delimiter);
        }
        grouped.push(digit);
    }
    let mut number = grouped;
    if !fraction.is_empty() {
        number.push_str(&separator);
        number.push_str(fraction);
    }
    if rounded.is_sign_negative() && !rounded.is_zero() {
        number.insert(0, '-');
    }
    t_or("number.percentage.format.format", "%n%").replace("%n", &number)
}

/// Whether `locale` itself (no fallbacks) defines `key`.
pub fn has_key(locale: &str, key: &str) -> bool {
    let store = STORE.read().expect("locale store poisoned");
    store
        .locales
        .get(locale)
        .and_then(|tree| lookup(tree, key))
        .is_some()
}

/// The value at `key` for the first locale of the fallback chain that defines it.
pub(crate) fn find(locale: &str, key: &str) -> Option<Value> {
    let store = STORE.read().expect("locale store poisoned");
    fallback_chain(locale)
        .iter()
        .find_map(|candidate| {
            store
                .locales
                .get(candidate)
                .and_then(|tree| lookup(tree, key))
        })
        .cloned()
}

fn names(locale: &str) -> strftime::Names {
    let list = |key: &str| -> Vec<String> {
        match find(locale, key) {
            Some(Value::Array(items)) => items
                .into_iter()
                .map(|item| item.as_str().unwrap_or_default().to_string())
                .collect(),
            _ => Vec::new(),
        }
    };
    let text = |key: &str| {
        find(locale, key)
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    };
    strftime::Names {
        day_names: list("date.day_names"),
        abbr_day_names: list("date.abbr_day_names"),
        month_names: list("date.month_names"),
        abbr_month_names: list("date.abbr_month_names"),
        am: text("time.am"),
        pm: text("time.pm"),
    }
}

/// A named format (`date.formats.<format>`), or else `format` itself as a strftime pattern.
fn pattern(locale: &str, scope: &str, format: &str) -> String {
    match find(locale, &format!("{scope}.formats.{format}")) {
        Some(Value::String(pattern)) => pattern,
        _ => format.to_string(),
    }
}

/// Rails' `I18n.l(date, format: …)` in the current locale.
pub fn l_date(date: NaiveDate, format: &str) -> String {
    l_date_in(&current_locale(), date, format)
}

pub fn l_date_in(locale: &str, date: NaiveDate, format: &str) -> String {
    strftime::format_date(&pattern(locale, "date", format), date, &names(locale))
}

/// Rails' `I18n.l(time, format: …)` in the current locale. The time is shown as given, in UTC.
pub fn l_time(time: NaiveDateTime, format: &str) -> String {
    l_time_in(&current_locale(), time, format)
}

pub fn l_time_in(locale: &str, time: NaiveDateTime, format: &str) -> String {
    strftime::format(&pattern(locale, "time", format), time, &names(locale))
}

/// `pt-BR` falls back to `pt`, then to the default locale.
fn fallback_chain(locale: &str) -> Vec<String> {
    let mut chain = vec![locale.to_string()];
    let mut tag = locale;
    while let Some((parent, _)) = tag.rsplit_once('-') {
        chain.push(parent.to_string());
        tag = parent;
    }
    if !chain.iter().any(|l| l == DEFAULT_LOCALE) {
        chain.push(DEFAULT_LOCALE.to_string());
    }
    chain
}

tokio::task_local! {
    static LOCALE: String;
}

/// Runs `fut` with `locale` as the current locale (one request, in Sure's `I18n.with_locale`).
pub async fn scope<F: Future>(locale: &str, fut: F) -> F::Output {
    LOCALE.scope(locale.to_string(), fut).await
}

pub fn current_locale() -> String {
    LOCALE
        .try_with(Clone::clone)
        .unwrap_or_else(|_| DEFAULT_LOCALE.to_string())
}
