//! Sure's `AutoMatchesHelper`: the date and day-gap labels of an auto-matched row.

use chrono::{Datelike, NaiveDate};

/// `auto_match_date`: the date in the short format, with the year when it falls in another year
/// than `today` (the family's current date, passed in rather than read from the clock).
pub fn auto_match_date(date: NaiveDate, today: NaiveDate) -> String {
    let format = if date.year() == today.year() {
        "short"
    } else {
        "short_with_year"
    };
    kernel::i18n::l_date(date, format)
}

/// `auto_match_days_apart`: how many days the two legs are apart, either way. `None` when they fall
/// on the same day or a leg has no date.
pub fn auto_match_days_apart(
    outflow_date: Option<NaiveDate>,
    inflow_date: Option<NaiveDate>,
) -> Option<i64> {
    let days = (inflow_date? - outflow_date?).num_days().abs();
    (days != 0).then_some(days)
}
