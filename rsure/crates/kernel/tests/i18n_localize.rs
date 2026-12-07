//! `l_date` and `l_time` (Rails' `I18n.l`) and the locale-file checks of `test/i18n_test.rb`.

use std::path::Path;

use chrono::{NaiveDate, NaiveDateTime};
use kernel::i18n;

fn locales_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales")
}

fn default_locales() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(locales_dir().join("defaults"))
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

#[test]
fn short_with_year_follows_the_locale() {
    i18n::ensure_loaded();
    assert_eq!(
        i18n::l_date_in("de", date(2027, 1, 5), "short_with_year"),
        "5. Jan 2027"
    );
    // The abbreviation takes no case suffix: "tammita" and "Urtk" aren't words.
    assert_eq!(
        i18n::l_date_in("fi", date(2027, 1, 5), "short_with_year"),
        "05. tammi 2027"
    );
    assert_eq!(
        i18n::l_date_in("eu", date(2027, 1, 5), "short_with_year"),
        "2027(e)ko Urt 5"
    );
}

#[test]
fn short_with_year_date_format_exists_for_each_locale() {
    i18n::ensure_loaded();
    let missing: Vec<String> = default_locales()
        .into_iter()
        .filter(|locale| !i18n::has_key(locale, "date.formats.short_with_year"))
        .collect();
    assert!(
        missing.is_empty(),
        "date.formats.short_with_year is missing for: {}",
        missing.join(", ")
    );
}

/// `%e` pads a single-digit day with a space: " 5. Jan 2027", "Jan  5, 2027".
#[test]
fn short_with_year_has_no_padding_space_on_a_single_digit_day() {
    i18n::ensure_loaded();
    let padded: Vec<String> = default_locales()
        .into_iter()
        .filter(|locale| {
            let text = i18n::l_date_in(locale, date(2027, 1, 5), "short_with_year");
            text.starts_with(char::is_whitespace) || text.contains("  ")
        })
        .collect();
    assert!(
        padded.is_empty(),
        "short_with_year pads the day for: {}",
        padded.join(", ")
    );
}

/// YAML silently resolves duplicate keys by letting the last occurrence win; the loader refuses them.
#[test]
fn no_duplicate_keys_within_locale_files() {
    i18n::init(&locales_dir()).expect("locale files load without duplicate keys");
    let duplicated = "en:\n  a:\n    b: 1\n    b: 2\n";
    assert!(i18n::store_translations(duplicated).is_err());
}

/// Expected strings come from Ruby's `I18n.l` over the same locale files (`data/localize_cases.txt`).
#[test]
fn localizes_dates_and_times_like_rails() {
    i18n::ensure_loaded();
    let cases = include_str!("../data/localize_cases.txt");
    let mut failures = Vec::new();
    for line in cases.lines() {
        let [kind, locale, format, stamp, expected] = line.split('|').collect::<Vec<_>>()[..]
        else {
            panic!("bad line: {line}");
        };
        let got = match kind {
            "date" => i18n::l_date_in(
                locale,
                NaiveDate::parse_from_str(stamp, "%Y-%m-%d").unwrap(),
                format,
            ),
            "time" => i18n::l_time_in(
                locale,
                NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%S").unwrap(),
                format,
            ),
            other => panic!("unknown kind {other}"),
        };
        if got != expected {
            failures.push(format!(
                "{kind} {locale} {format} {stamp}: expected {expected:?}, got {got:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// A bare `%b` is the locale's abbreviated month name (Ruby: `I18n.l(date, format: "%b", locale: ...)`).
#[test]
fn a_bare_percent_b_is_the_locales_abbreviated_month_name() {
    i18n::ensure_loaded();
    assert_eq!(i18n::l_date_in("de", date(2026, 12, 31), "%b"), "Dez");
    assert_eq!(i18n::l_date_in("fr", date(2026, 12, 31), "%b"), "déc.");
    assert_eq!(i18n::l_date_in("fr", date(2024, 2, 29), "%b"), "fév.");
    assert_eq!(i18n::l_date_in("en", date(2026, 12, 31), "%b"), "Dec");
}
