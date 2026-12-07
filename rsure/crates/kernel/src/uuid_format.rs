//! `UuidFormat.valid?`: the canonical 8-4-4-4-12 hexadecimal form, in either case.

/// Whether `value` is a UUID in canonical text form. Anything else, including a trailing newline
/// or the braced and unhyphenated forms `Uuid::parse_str` also takes, is not.
pub fn valid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
