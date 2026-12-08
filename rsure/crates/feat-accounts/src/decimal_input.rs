//! Form numbers read the way Sure reads them: `String#to_d`, which takes the number at the start of
//! the text and reads anything else as zero. `"12abc"` is 12, `"abc"` and `""` are 0.
//! Sure's presence checks run before the conversion, so a blank field is still "missing" where
//! Sure validates it.

use rust_decimal::Decimal;
use std::str::FromStr;

/// Ruby's `String#to_d`: the number at the start of `text` after any leading whitespace, with
/// single underscores between digits and an optional exponent. Anything else reads as zero.
pub fn to_d(text: &str) -> Decimal {
    let mut chars = text.trim_start().chars().peekable();
    let mut number = String::new();
    if let Some(&sign @ ('+' | '-')) = chars.peek() {
        number.push(sign);
        chars.next();
    }
    let int_digits = digits(&mut chars, &mut number);
    let mut frac_digits = 0;
    if chars.peek() == Some(&'.') {
        let mut lookahead = chars.clone();
        lookahead.next();
        if lookahead.peek().is_some_and(char::is_ascii_digit) {
            chars.next();
            number.push('.');
            frac_digits = digits(&mut chars, &mut number);
        }
    }
    if int_digits + frac_digits == 0 {
        return Decimal::ZERO;
    }
    if matches!(chars.peek(), Some('e' | 'E')) {
        let mut lookahead = chars.clone();
        lookahead.next();
        let mut exponent = String::from("e");
        if let Some(&sign @ ('+' | '-')) = lookahead.peek() {
            exponent.push(sign);
            lookahead.next();
        }
        let mut exp_digits = String::new();
        digits(&mut lookahead, &mut exp_digits);
        if !exp_digits.is_empty() {
            number.push_str(&exponent);
            number.push_str(&exp_digits);
        }
    }
    Decimal::from_str(&number)
        .or_else(|_| Decimal::from_scientific(&number))
        .unwrap_or(Decimal::ZERO)
}

/// Appends the digits at the front of `chars` to `out`, skipping single underscores between them.
/// Returns how many digits were read.
fn digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut String) -> usize {
    let mut count = 0;
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            out.push(c);
            count += 1;
            chars.next();
        } else if c == '_' && count > 0 {
            let mut lookahead = chars.clone();
            lookahead.next();
            if lookahead.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            } else {
                break;
            }
        } else {
            break;
        }
    }
    count
}

/// Whether a form field has a value, as Rails' `presence` sees it: whitespace alone is blank.
pub fn is_present(text: &str) -> bool {
    !text.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        to_d(text)
    }

    #[test]
    fn reads_plain_numbers() {
        assert_eq!(d("250000.00"), Decimal::new(25_000_000, 2));
        assert_eq!(d("-12.5"), Decimal::new(-125, 1));
        assert_eq!(d("+7"), Decimal::from(7));
        assert_eq!(d("  42 "), Decimal::from(42));
        assert_eq!(d(".5"), Decimal::new(5, 1));
    }

    #[test]
    fn reads_the_number_before_trailing_text() {
        assert_eq!(d("12abc"), Decimal::from(12));
        assert_eq!(d("3.5 USD"), Decimal::new(35, 1));
        assert_eq!(d("1_000"), Decimal::from(1000));
        assert_eq!(d("1__000"), Decimal::from(1));
        assert_eq!(d("1e3"), Decimal::from(1000));
        assert_eq!(d("1e"), Decimal::from(1));
    }

    #[test]
    fn reads_blank_and_non_numeric_text_as_zero() {
        assert_eq!(d(""), Decimal::ZERO);
        assert_eq!(d("   "), Decimal::ZERO);
        assert_eq!(d("abc"), Decimal::ZERO);
        assert_eq!(d("-"), Decimal::ZERO);
        assert_eq!(d("."), Decimal::ZERO);
    }

    #[test]
    fn presence_ignores_whitespace() {
        assert!(!is_present(""));
        assert!(!is_present(" \t"));
        assert!(is_present("0"));
    }
}
