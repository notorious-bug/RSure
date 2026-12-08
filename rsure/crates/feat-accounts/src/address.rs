//! A property's address on one line, as Sure's `Address#to_s` prints it.

/// The parts of an address. A blank part is left out of the line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AddressParts<'a> {
    pub line1: &'a str,
    pub line2: &'a str,
    pub locality: &'a str,
    pub region: &'a str,
    pub country: &'a str,
    pub postal_code: &'a str,
}

/// The address on one line. Sure's English address format puts the commas between the locality,
/// the region with the postal code, and the country; the parts are then trimmed and blank ones
/// dropped, so a missing part leaves no stray comma.
pub fn format_address(parts: &AddressParts<'_>) -> String {
    let line = format!(
        "{} {}, {}, {} {} {}",
        parts.line1, parts.line2, parts.locality, parts.region, parts.postal_code, parts.country
    );
    line.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}
