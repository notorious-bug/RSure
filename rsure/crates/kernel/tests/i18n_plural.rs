//! Plural forms per language (`test/lib/catalan_pluralization_test.rb`, `test/lib/polish_pluralization_test.rb`).

use kernel::i18n;

fn store(locale: &str, key: &str, forms: &[(&str, &str)]) {
    let body: String = forms
        .iter()
        .map(|(form, text)| format!("      {form}: {text}\n"))
        .collect();
    i18n::store_translations(&format!("{locale}:\n  {key}:\n    sample:\n{body}")).unwrap();
}

#[test]
fn uses_rails_i18n_plural_rules_for_catalan() {
    store(
        "ca",
        "test_pluralization_catalan",
        &[("one", "one"), ("other", "other")],
    );
    let t = |count: i32| {
        i18n::t_in_with(
            "ca",
            "test_pluralization_catalan.sample",
            &[("count", &count)],
        )
    };

    assert_eq!(t(0), "other");
    assert_eq!(t(1), "one");
    assert_eq!(t(2), "other");
    assert_eq!(t(5), "other");
    assert_eq!(t(100), "other");
}

#[test]
fn uses_rails_i18n_plural_rules_for_polish() {
    store(
        "pl",
        "test_pluralization_polish",
        &[
            ("one", "one"),
            ("few", "few"),
            ("many", "many"),
            ("other", "other"),
        ],
    );
    let t = |count: i32| {
        i18n::t_in_with(
            "pl",
            "test_pluralization_polish.sample",
            &[("count", &count)],
        )
    };

    assert_eq!(t(0), "many");
    assert_eq!(t(1), "one");
    assert_eq!(t(2), "few");
    assert_eq!(t(5), "many");
    assert_eq!(t(12), "many");
    assert_eq!(t(22), "few");
    assert_eq!(t(25), "many");
}

/// `data/plural_cases.txt` holds what the rails-i18n gem's rules answer for each locale
/// and count, generated with Ruby.
#[test]
fn plural_categories_match_rails_i18n_for_every_locale() {
    let cases = include_str!("../data/plural_cases.txt");
    let all = ["zero", "one", "two", "few", "many", "other"];
    for (n, line) in cases.lines().enumerate() {
        let [locale, count, expected] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("bad line {n}: {line}");
        };
        let key = format!("test_pluralization_table_{}", locale.replace('-', "_"));
        // Every form maps to its own name, except `zero`: a `zero` form would answer count 0
        // before the rule runs, which rails-i18n only does when the entry has it.
        let forms: Vec<(&str, &str)> = all
            .iter()
            .filter(|f| **f != "zero")
            .map(|f| (*f, *f))
            .collect();
        store(locale, &key, &forms);
        let count: i32 = count.parse().unwrap();
        let got = i18n::t_in_with(locale, &format!("{key}.sample"), &[("count", &count)]);
        // Arabic's `zero` falls through to `other` when the entry has no `zero` form.
        let expected = if expected == "zero" {
            "other"
        } else {
            expected
        };
        assert_eq!(got, expected, "{locale} count {count}");
    }
}
