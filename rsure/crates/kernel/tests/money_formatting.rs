//! `Money#format`: the format tests of `test/lib/money_test.rb` and `test/lib/money/formatting_test.rb`.

use kernel::i18n;
use kernel::money::{FormatOptions, Money};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn money(amount: Decimal, currency: &str) -> Money {
    Money::new(amount, currency)
}

/// `money.format(locale: …)` while the current locale is English.
fn fmt(money: Money, locale: &str) -> String {
    i18n::ensure_loaded();
    money.format_in(
        "en",
        &FormatOptions {
            locale: Some(locale.into()),
            ..Default::default()
        },
    )
}

#[test]
fn can_format() {
    i18n::ensure_loaded();
    assert_eq!(money(dec!(1000.899), "usd").format(), "$1,000.90");
    assert_eq!(money(dec!(1000.12), "eur").format(), "€1,000.12");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "nl"), "€ 1.000,12");
}

#[test]
fn formats_correctly_for_french_locale() {
    // French uses non-breaking spaces between thousands and before the currency symbol.
    assert_eq!(
        fmt(money(dec!(1000.12), "eur"), "fr"),
        "1\u{A0}000,12\u{A0}€"
    );
    assert_eq!(
        fmt(money(dec!(1000.12), "usd"), "fr"),
        "1\u{A0}000,12\u{A0}$"
    );
}

#[test]
fn formats_correctly_for_german_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "de"), "1.000,12 €");
    assert_eq!(fmt(money(dec!(1000.12), "usd"), "de"), "1.000,12 $");
}

#[test]
fn formats_correctly_for_spanish_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "es"), "1.000,12 €");
    assert_eq!(fmt(money(dec!(100.12), "mxn"), "es"), "100.12 MX$");
}

#[test]
fn formats_correctly_for_italian_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "it"), "1.000,12 €");
}

#[test]
fn formats_correctly_for_portuguese_brazil_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "brl"), "pt-BR"), "R$ 1.000,12");
}

#[test]
fn formats_correctly_for_polish_locale() {
    // Space as thousands delimiter, comma as decimal separator, symbol after the number.
    assert_eq!(fmt(money(dec!(1000.12), "pln"), "pl"), "1 000,12 zł");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "pl"), "1 000,12 €");
}

#[test]
fn formats_correctly_for_turkish_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "try"), "tr"), "1.000,12 ₺");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "tr"), "1.000,12 €");
}

#[test]
fn formats_correctly_for_norwegian_bokmal_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "nok"), "nb"), "1 000,12 kr");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "nb"), "1 000,12 €");
}

#[test]
fn formats_correctly_for_catalan_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "ca"), "1.000,12 €");
}

#[test]
fn formats_correctly_for_romanian_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "ron"), "ro"), "1.000,12 Lei");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "ro"), "1.000,12 €");
}

#[test]
fn formats_correctly_for_dutch_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "nl"), "€ 1.000,12");
    assert_eq!(fmt(money(dec!(1000.12), "usd"), "nl"), "$ 1.000,12");
}

#[test]
fn formats_correctly_for_chinese_simplified_locale() {
    assert_eq!(fmt(money(dec!(1000.12), "cny"), "zh-CN"), "¥1,000.12");
}

#[test]
fn formats_correctly_for_chinese_traditional_locale() {
    // TWD's symbol is prefixed with "TW" to tell it from other dollar currencies.
    assert_eq!(fmt(money(dec!(1000.12), "twd"), "zh-TW"), "TW$1,000.12");
}

fn with(options: FormatOptions, money: Money) -> String {
    i18n::ensure_loaded();
    money.format_in("en", &options)
}

fn locale(locale: &str) -> FormatOptions {
    FormatOptions {
        locale: Some(locale.into()),
        ..Default::default()
    }
}

#[test]
fn formats_inr_amounts_with_the_indian_numbering_system() {
    i18n::ensure_loaded();
    let inr = |amount| money(amount, "inr");
    assert_eq!(inr(dec!(0)).format(), "₹0.00");
    assert_eq!(inr(dec!(50)).format(), "₹50.00");
    assert_eq!(inr(dec!(999)).format(), "₹999.00");
    assert_eq!(inr(dec!(1000)).format(), "₹1,000.00");
    assert_eq!(inr(dec!(10000)).format(), "₹10,000.00");
    assert_eq!(inr(dec!(100000)).format(), "₹1,00,000.00");
    let no_decimals = FormatOptions {
        precision: Some(0),
        ..Default::default()
    };
    assert_eq!(with(no_decimals, inr(dec!(100000))), "₹1,00,000");
    assert_eq!(inr(dec!(1234567.89)).format(), "₹12,34,567.89");
    assert_eq!(inr(dec!(-1234567.89)).format(), "-₹12,34,567.89");
    assert_eq!(inr(dec!(10000000)).format(), "₹1,00,00,000.00");
    assert_eq!(inr(dec!(123456789.5)).format(), "₹12,34,56,789.50");
}

#[test]
fn formats_with_indian_grouping_for_indian_locales() {
    assert_eq!(
        fmt(money(dec!(1234567.89), "inr"), "en-IN"),
        "₹12,34,567.89"
    );
    assert_eq!(fmt(money(dec!(1234567.89), "inr"), "hi"), "₹12,34,567.89");
    assert_eq!(fmt(money(dec!(100000), "usd"), "en-IN"), "$1,00,000.00");
    assert_eq!(fmt(money(dec!(100000), "usd"), "hi"), "$1,00,000.00");
}

#[test]
fn uses_indian_separators_for_non_inr_currencies_in_indian_locales() {
    assert_eq!(
        fmt(money(dec!(1234567.89), "eur"), "en-IN"),
        "€12,34,567.89"
    );
    assert_eq!(fmt(money(dec!(1234567.89), "eur"), "hi"), "€12,34,567.89");
}

#[test]
fn indian_grouping_always_uses_indian_punctuation() {
    let indian = |loc: &str| FormatOptions {
        indian_grouping: Some(true),
        ..locale(loc)
    };
    let eur = money(dec!(1234567.89), "eur");
    assert_eq!(fmt(money(dec!(1234567.89), "inr"), "de"), "12,34,567.89 ₹");
    assert_eq!(fmt(money(dec!(1234567.89), "inr"), "pl"), "12,34,567.89 ₹");
    assert_eq!(with(indian("de"), eur), "12,34,567.89 €");
    assert_eq!(with(indian("fr"), eur), "12,34,567.89\u{A0}€");
    assert_eq!(with(indian("ja"), eur), "€12,34,567.89");
}

#[test]
fn explicit_locale_applies_that_locales_zero_stripping() {
    assert_eq!(fmt(money(dec!(1000.50), "usd"), "pl"), "1 000,5 $");
    assert_eq!(fmt(money(dec!(1000.00), "usd"), "hu"), "1 000 $");
}

#[test]
fn explicit_locale_keeps_decimal_precision_for_money() {
    assert_eq!(fmt(money(dec!(1000.12), "usd"), "hu"), "1 000,12 $");
}

#[test]
fn explicit_locale_keeps_the_callers_significant_digit_option() {
    let options = FormatOptions {
        precision: Some(2),
        significant: Some(true),
        ..locale("de")
    };
    assert_eq!(with(options, money(dec!(1234.56), "usd")), "1.200 $");
}

#[test]
fn allows_opting_out_of_indian_grouping() {
    let off = |loc: Option<&str>| FormatOptions {
        indian_grouping: Some(false),
        locale: loc.map(String::from),
        ..Default::default()
    };
    assert_eq!(with(off(None), money(dec!(100000), "inr")), "₹100,000.00");
    assert_eq!(
        with(off(None), money(dec!(1234567.89), "inr")),
        "₹1,234,567.89"
    );
    assert_eq!(
        with(off(Some("en-IN")), money(dec!(100000), "usd")),
        "$100,000.00"
    );
}

#[test]
fn indian_locale_separators_survive_the_grouping_opt_out() {
    let off = |loc: &str| FormatOptions {
        indian_grouping: Some(false),
        ..locale(loc)
    };
    let eur = money(dec!(1234567.89), "eur");
    assert_eq!(with(off("en-IN"), eur), "€1,234,567.89");
    assert_eq!(with(off("hi"), eur), "€1,234,567.89");
}

#[test]
fn allows_opting_into_indian_grouping_for_other_currencies() {
    let on = FormatOptions {
        indian_grouping: Some(true),
        ..Default::default()
    };
    assert_eq!(with(on, money(dec!(100000), "usd")), "$1,00,000.00");
}

#[test]
fn explicit_unit_overrides_keep_indian_grouping() {
    let unit = FormatOptions {
        unit: Some("&#x20b9;".into()),
        ..Default::default()
    };
    assert_eq!(
        with(unit, money(dec!(100000), "inr")),
        "&#x20b9;1,00,000.00"
    );
}

#[test]
fn formats_correctly_for_hungarian_locale() {
    // HUF has no minor unit (no fillér); other currencies keep their own precision.
    assert_eq!(fmt(money(dec!(1000), "huf"), "hu"), "1 000 Ft");
    assert_eq!(fmt(money(dec!(1000.12), "usd"), "hu"), "1 000,12 $");
    assert_eq!(fmt(money(dec!(1000.12), "eur"), "hu"), "1 000,12 €");
}

#[test]
fn all_supported_locales_can_format_money_without_errors() {
    i18n::ensure_loaded();
    let defaults = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/defaults");
    for entry in std::fs::read_dir(defaults).unwrap() {
        let locale = entry
            .unwrap()
            .path()
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            !fmt(money(dec!(1000.12), "usd"), &locale).is_empty(),
            "{locale} USD"
        );
        assert!(
            !fmt(money(dec!(1000.12), "eur"), &locale).is_empty(),
            "{locale} EUR"
        );
    }
}

#[test]
fn eur_in_en_ie_uses_english_grouping_not_the_currencys_european_punctuation() {
    i18n::ensure_loaded();
    let eur = money(dec!(1234.5), "eur");
    let settings = eur.format_options("en-IE", None);
    assert_eq!(settings.delimiter, ",");
    assert_eq!(settings.separator, ".");
    assert_eq!(
        eur.format_in("en-IE", &FormatOptions::default()),
        "€1,234.50"
    );
}

#[test]
fn pyg_groups_thousands_with_dots_as_written_in_paraguay() {
    i18n::ensure_loaded();
    let currency = kernel::money::Currency::find("PYG").unwrap();
    assert_eq!(currency.separator, ",");
    assert_eq!(currency.delimiter, ".");
    assert_eq!(
        money(dec!(150000000), "PYG").format_in("en", &FormatOptions::default()),
        "₲150.000.000"
    );
}

/// Expected strings come from Sure's own `Money#format` run in Ruby with Rails' number helpers
/// (`data/money_format_cases.txt`): `ambient` sets the current locale, `explicit` passes `locale:` while English is current.
/// This is the data-driven form of "formats exactly like number_to_currency in every locale".
#[test]
fn formats_exactly_like_number_to_currency_in_every_locale() {
    i18n::ensure_loaded();
    let cases = include_str!("../data/money_format_cases.txt");
    let mut failures = Vec::new();
    for line in cases.lines() {
        let [mode, locale, currency, amount, options, expected] =
            line.split('|').collect::<Vec<_>>()[..]
        else {
            panic!("bad line: {line}");
        };
        let mut opts = FormatOptions::default();
        for pair in options.split(';').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap();
            match key {
                "precision" => opts.precision = Some(value.parse().unwrap()),
                "unit" => opts.unit = Some(value.into()),
                "format" => opts.format = Some(value.into()),
                "significant" => opts.significant = Some(value == "true"),
                "indian_grouping" => opts.indian_grouping = Some(value == "true"),
                other => panic!("unknown option {other}"),
            }
        }
        let money = Money::new(amount.parse().unwrap(), currency);
        let got = match mode {
            "ambient" => money.format_in(locale, &opts),
            "explicit" => {
                opts.locale = Some(locale.into());
                money.format_in("en", &opts)
            }
            other => panic!("unknown mode {other}"),
        };
        if got != expected {
            failures.push(format!("{mode} {locale} {currency} {amount} [{options}]: expected {expected:?}, got {got:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches, first 20:\n{}",
        failures.len(),
        failures
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
