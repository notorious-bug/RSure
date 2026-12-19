//! `NameSortKey` (Sure's app/models/name_sort_key.rb): the key a name sorts by wherever names are
//! listed side by side. Case and the accent marks on Latin letters are set aside, so "écu" sits
//! with "e" rather than after "z". Letters that decomposition leaves whole are spelled out as the
//! letters they are written as (Æ as "ae", ß as "ss", Ø as "o"). Marks in other scripts are kept,
//! since there they can make a different letter (が is not か).

use unicode_normalization::UnicodeNormalization;

/// The letters decomposition leaves whole, and what they are written as.
fn spelled_out(c: char) -> Option<&'static str> {
    Some(match c {
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'ß' => "ss",
        'ł' => "l",
        'đ' => "d",
        'ð' => "d",
        'þ' => "th",
        'ı' => "i",
        'ħ' => "h",
        'ŧ' => "t",
        'ŋ' => "n",
        'ĸ' => "k",
        _ => return None,
    })
}

/// Whether `c` is a letter of the Latin script (the blocks that carry the Latin alphabet and its
/// extensions; the marks that decomposition splits off them are then dropped).
fn is_latin_letter(c: char) -> bool {
    c.is_alphabetic()
        && matches!(c,
            'A'..='Z' | 'a'..='z'
            | '\u{00AA}' | '\u{00BA}'
            | '\u{00C0}'..='\u{024F}'
            | '\u{1E00}'..='\u{1EFF}'
            | '\u{2C60}'..='\u{2C7F}'
            | '\u{A720}'..='\u{A7FF}'
            | '\u{AB30}'..='\u{AB6F}')
}

/// A combining mark (general category Mn) in the blocks decomposition draws accents from.
fn is_combining_mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

/// `Accountable::TYPES`: the sidebar's order of account groups.
pub const ACCOUNTABLE_TYPES: [&str; 9] = [
    "Depository",
    "Investment",
    "Crypto",
    "Property",
    "Vehicle",
    "OtherAsset",
    "CreditCard",
    "Loan",
    "OtherLiability",
];

/// The place of an account group in the sidebar; an unknown type sorts after every known one.
pub fn accountable_group(accountable_type: &str) -> usize {
    ACCOUNTABLE_TYPES
        .iter()
        .position(|candidate| *candidate == accountable_type)
        .unwrap_or(ACCOUNTABLE_TYPES.len())
}

/// `NameSortKey.for(name)`; a missing name reads as empty.
pub fn name_sort_key(name: Option<&str>) -> String {
    let mut stripped = String::new();
    let mut after_latin = false;
    for c in name.unwrap_or_default().nfkd() {
        if after_latin && is_combining_mark(c) {
            continue;
        }
        after_latin = is_latin_letter(c);
        stripped.push(c);
    }

    let mut key = String::with_capacity(stripped.len());
    for c in stripped.to_lowercase().chars() {
        match spelled_out(c) {
            Some(spelling) => key.push_str(spelling),
            None => key.push(c),
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::name_sort_key as key;

    #[test]
    fn sets_case_and_accent_marks_aside() {
        assert_eq!(key(Some("Épargne")), "epargne");
        assert_eq!(key(Some("ACME")), "acme");
        assert_eq!(key(Some("Việt")), "viet");
    }

    #[test]
    fn spells_out_the_letters_decomposition_leaves_whole() {
        for (name, expected) in [
            ("Æble", "aeble"),
            ("Œuvre", "oeuvre"),
            ("Øre", "ore"),
            ("Straße", "strasse"),
            ("Łódź", "lodz"),
            ("Đakovo", "dakovo"),
            ("Þór", "thor"),
            ("Iğdır", "igdir"),
            ("Ħamrun", "hamrun"),
            ("Ŧ", "t"),
            ("Ŋ", "n"),
            ("ĸ", "k"),
        ] {
            assert_eq!(key(Some(name)), expected, "{name}");
        }
    }

    #[test]
    fn keeps_a_name_with_no_latin_form() {
        assert_eq!(key(Some("甲乙")), "甲乙");
    }

    #[test]
    fn keeps_marks_that_are_not_on_a_latin_letter() {
        assert_ne!(key(Some("か")), key(Some("が")));
        assert!(key(Some("か")) < key(Some("が")));
        assert!(key(Some("が")) < key(Some("き")));
    }

    #[test]
    fn reads_a_missing_name_as_empty() {
        assert_eq!(key(None), "");
    }
}
