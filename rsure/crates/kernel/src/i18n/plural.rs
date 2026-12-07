//! Plural categories per locale, as the rails-i18n gem defines them (`rails/pluralization/*.rb`).

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

#[derive(Clone, Copy)]
enum Rule {
    Other,
    OneOther,
    OneUptoTwoOther,
    OneWithZeroOther,
    OneFewOther,
    WestSlavic,
    EastSlavic,
    Romanian,
    Arabic,
    ScottishGaelic,
    UpperSorbian,
    Lithuanian,
    Latvian,
    Macedonian,
    Polish,
    Slovenian,
}

fn rule_for(tag: &str) -> Option<Rule> {
    use Rule::*;
    Some(match tag {
        "az" | "fa" | "id" | "ja" | "km" | "kn" | "ko" | "lo" | "ms" | "pap-AW" | "pap-CW"
        | "th" | "vi" | "wo" | "zh-CN" | "zh-HK" | "zh-TW" | "zh-YUE" => Other,
        "fr" | "fr-CA" | "fr-CH" | "fr-FR" => OneUptoTwoOther,
        "hi" | "hi-IN" | "mg" | "ml" | "mr-IN" | "or" | "pa" | "tl" => OneWithZeroOther,
        "bs" | "hr" | "sr" => OneFewOther,
        "cs" | "sk" => WestSlavic,
        "be" | "ru" | "uk" => EastSlavic,
        "ro" => Romanian,
        "ar" => Arabic,
        "gd" => ScottishGaelic,
        "hsb" => UpperSorbian,
        "lt" => Lithuanian,
        "lv" => Latvian,
        "mk" => Macedonian,
        "pl" => Polish,
        "sl" => Slovenian,
        "bg" | "bn" | "ca" | "da" | "de" | "de-AT" | "de-CH" | "de-DE" | "el" | "el-CY" | "en"
        | "en-AU" | "en-CA" | "en-CY" | "en-GB" | "en-IE" | "en-IN" | "en-NZ" | "en-TT"
        | "en-US" | "en-ZA" | "eo" | "es" | "es-419" | "es-AR" | "es-CL" | "es-CO" | "es-CR"
        | "es-EC" | "es-ES" | "es-MX" | "es-NI" | "es-PA" | "es-PE" | "es-US" | "es-VE" | "et"
        | "eu" | "fi" | "fy" | "gl" | "he" | "hu" | "is" | "it" | "it-CH" | "ka" | "kk" | "mn"
        | "nb" | "ne" | "nl" | "nn" | "oc" | "pt" | "pt-BR" | "sc" | "st" | "sv" | "sv-SE"
        | "sw" | "ta" | "tr" | "ur" => OneOther,
        _ => return None,
    })
}

/// The plural category of `count` in `locale`. Locales rails-i18n has no rule for use
/// their language's rule, and then `one` for exactly 1.
pub(super) fn category(locale: &str, count: Decimal) -> &'static str {
    let mut tag = locale;
    loop {
        if let Some(rule) = rule_for(tag) {
            return apply(rule, count);
        }
        match tag.rsplit_once('-') {
            Some((parent, _)) => tag = parent,
            None => return one_other(count),
        }
    }
}

fn one_other(n: Decimal) -> &'static str {
    if n == Decimal::ONE { "one" } else { "other" }
}

fn m(n: Decimal, by: i64) -> i64 {
    // Only whole remainders are compared against whole numbers, as in Ruby (1.5 % 10 is never 1).
    let r = n % Decimal::from(by);
    if r.fract().is_zero() {
        r.to_i64().unwrap_or(-1)
    } else {
        -1
    }
}

fn apply(rule: Rule, n: Decimal) -> &'static str {
    let (mod10, mod100) = (m(n, 10), m(n, 100));
    let whole = n.fract().is_zero();
    match rule {
        Rule::Other => "other",
        Rule::OneOther => one_other(n),
        Rule::OneUptoTwoOther => {
            if n >= Decimal::ZERO && n < Decimal::TWO {
                "one"
            } else {
                "other"
            }
        }
        Rule::OneWithZeroOther => {
            if n == Decimal::ZERO || n == Decimal::ONE {
                "one"
            } else {
                "other"
            }
        }
        Rule::OneFewOther => {
            // A fractional count is judged by its fractional digits.
            let (mod10, mod100) = if whole {
                (mod10, mod100)
            } else {
                let digits: i64 = n
                    .normalize()
                    .to_string()
                    .split('.')
                    .next_back()
                    .unwrap_or("0")
                    .parse()
                    .unwrap_or(0);
                (digits % 10, digits % 100)
            };
            if mod10 == 1 && mod100 != 11 {
                "one"
            } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                "few"
            } else {
                "other"
            }
        }
        Rule::WestSlavic => match n.to_i64().filter(|_| whole) {
            Some(1) => "one",
            Some(2..=4) => "few",
            _ => "other",
        },
        Rule::EastSlavic => {
            if mod10 == 1 && mod100 != 11 {
                "one"
            } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                "few"
            } else if mod10 == 0 || (5..=9).contains(&mod10) || (11..=14).contains(&mod100) {
                "many"
            } else {
                "other"
            }
        }
        Rule::Romanian => {
            if n == Decimal::ONE {
                "one"
            } else if n == Decimal::ZERO || (1..=19).contains(&mod100) {
                "few"
            } else {
                "other"
            }
        }
        Rule::Arabic => {
            if n == Decimal::ZERO {
                "zero"
            } else if n == Decimal::ONE {
                "one"
            } else if n == Decimal::TWO {
                "two"
            } else if (3..=10).contains(&mod100) {
                "few"
            } else if (11..=99).contains(&mod100) {
                "many"
            } else {
                "other"
            }
        }
        Rule::ScottishGaelic => match n.floor().to_i64() {
            Some(1 | 11) => "one",
            Some(2 | 12) => "two",
            Some(3..=19) => "few",
            _ => "other",
        },
        Rule::UpperSorbian | Rule::Slovenian => match mod100 {
            1 => "one",
            2 => "two",
            3 | 4 => "few",
            _ => "other",
        },
        Rule::Lithuanian => {
            if mod10 == 1 && !(11..=19).contains(&mod100) {
                "one"
            } else if (2..=9).contains(&mod10) && !(11..=19).contains(&mod100) {
                "few"
            } else {
                "other"
            }
        }
        Rule::Latvian => {
            if mod10 == 1 && mod100 != 11 {
                "one"
            } else {
                "other"
            }
        }
        Rule::Macedonian => {
            if mod10 == 1 && n != Decimal::from(11) {
                "one"
            } else {
                "other"
            }
        }
        Rule::Polish => {
            if n == Decimal::ONE {
                "one"
            } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                "few"
            } else if matches!(mod10, 0 | 1 | 5..=9) || (12..=14).contains(&mod100) {
                "many"
            } else {
                "other"
            }
        }
    }
}
