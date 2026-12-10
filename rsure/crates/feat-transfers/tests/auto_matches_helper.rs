//! Port of Sure's `test/helpers/auto_matches_helper_test.rb`. `today` stands in for `travel_to`.

use chrono::NaiveDate;
use feat_transfers::helpers::{auto_match_date, auto_match_days_apart};

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

#[test]
fn a_match_date_gains_the_year_only_when_it_falls_in_another_one() {
    kernel::i18n::ensure_loaded();

    let today = date(2026, 11, 24);
    assert_eq!(
        auto_match_date(date(2026, 10, 30), today),
        kernel::i18n::l_date(date(2026, 10, 30), "short")
    );
    assert_eq!(
        auto_match_date(date(2020, 10, 30), today),
        kernel::i18n::l_date(date(2020, 10, 30), "short_with_year")
    );

    let today = date(2027, 1, 2);
    assert_eq!(
        auto_match_date(date(2026, 12, 31), today),
        kernel::i18n::l_date(date(2026, 12, 31), "short_with_year")
    );
    assert_eq!(
        auto_match_date(date(2027, 1, 1), today),
        kernel::i18n::l_date(date(2027, 1, 1), "short")
    );
}

#[test]
fn days_apart_counts_the_gap_between_the_legs_either_way_and_is_none_on_the_same_day() {
    assert_eq!(
        auto_match_days_apart(Some(date(2020, 10, 27)), Some(date(2020, 10, 30))),
        Some(3)
    );
    assert_eq!(
        auto_match_days_apart(Some(date(2020, 10, 30)), Some(date(2020, 10, 27))),
        Some(3)
    );
    assert_eq!(
        auto_match_days_apart(Some(date(2020, 10, 30)), Some(date(2020, 10, 30))),
        None
    );
    assert_eq!(auto_match_days_apart(None, None), None);
}
