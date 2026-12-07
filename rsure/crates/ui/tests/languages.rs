//! `LanguagesHelper#timezone_options`, ported from Sure's `languages_helper_test`.

use serde_json::Value;
use ui::languages::{RENAMED_TIMEZONES, timezone_options};

fn values(options: &[(String, String)]) -> Vec<&str> {
    options.iter().map(|(_, v)| v.as_str()).collect()
}

fn pair(label: &str, value: &str) -> (String, String) {
    (label.into(), value.into())
}

#[test]
fn timezone_options_have_unique_values_so_the_saved_zone_stays_selected() {
    let options = timezone_options(None);
    let mut values = values(&options);
    let total = values.len();
    values.sort();
    values.dedup();

    assert_eq!(total, values.len());
}

#[test]
fn timezone_options_list_renamed_zones_only_under_their_current_name() {
    let options = timezone_options(None);
    let values = values(&options);

    for (old, new) in RENAMED_TIMEZONES {
        assert!(values.contains(new), "{new} missing");
        assert!(!values.contains(old), "{old} listed");
    }
}

#[test]
fn timezone_options_list_each_iana_zone_with_its_identifier() {
    let options = timezone_options(None);
    let moscow: Vec<_> = options
        .iter()
        .filter(|(_, v)| v == "Europe/Moscow")
        .collect();

    assert_eq!(
        vec![&pair("(+03:00) Europe/Moscow", "Europe/Moscow")],
        moscow
    );
    assert!(values(&options).contains(&"America/Argentina/Cordoba"));
}

#[test]
fn timezone_options_are_sorted_by_offset_and_use_readable_labels() {
    let options = timezone_options(None);
    let offsets: Vec<String> = options
        .iter()
        .map(|(label, _)| label[1..7].to_string())
        .collect();
    let numeric = |s: &String| {
        let sign = if s.starts_with('-') { -1 } else { 1 };
        sign * (s[1..3].parse::<i32>().unwrap() * 60 + s[4..6].parse::<i32>().unwrap())
    };
    let sorted = offsets.windows(2).all(|w| numeric(&w[0]) <= numeric(&w[1]));

    assert!(sorted);
    assert!(options.contains(&pair("(-05:00) America/New York", "America/New_York")));
}

#[test]
fn timezone_labels_show_the_standard_offset_during_daylight_saving_time_too() {
    // The offsets are the standard ones whatever the date, so Berlin never reads +02:00.
    let options = timezone_options(None);

    assert!(options.contains(&pair("(+01:00) Europe/Berlin", "Europe/Berlin")));
    assert!(options.contains(&pair("(-05:00) America/New York", "America/New_York")));
}

#[test]
fn timezone_options_show_a_saved_old_spelling_in_place_of_its_renamed_zone() {
    let base = timezone_options(None);
    let options = timezone_options(Some("Europe/Kiev"));

    assert!(options.contains(&pair("(+02:00) Europe/Kiev", "Europe/Kiev")));
    assert!(!values(&options).contains(&"Europe/Kyiv"));
    assert_eq!(base.len(), options.len());
}

#[test]
fn timezone_options_add_any_other_saved_zone_outside_the_list() {
    let base = timezone_options(None);
    let options = timezone_options(Some("US/Eastern"));

    assert!(options.contains(&pair("(-05:00) US/Eastern", "US/Eastern")));
    assert_eq!(base.len() + 1, options.len());
}

#[test]
fn timezone_options_ignore_an_unknown_saved_zone() {
    assert_eq!(timezone_options(None), timezone_options(Some("Not/AZone")));
}

#[test]
fn timezone_options_match_what_sure_builds() {
    let real: Value = serde_json::from_str(include_str!("golden/timezone_options.json")).unwrap();
    let as_pairs = |v: &Value| -> Vec<(String, String)> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into()))
            .collect()
    };

    let (expected, actual) = (as_pairs(&real["base"]), timezone_options(None));
    let missing: Vec<_> = expected.iter().filter(|p| !actual.contains(p)).collect();
    let extra: Vec<_> = actual.iter().filter(|p| !expected.contains(p)).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing {missing:?}, extra {extra:?}"
    );
    assert_eq!(expected, actual);
    assert_eq!(
        as_pairs(&real["bogus"]),
        timezone_options(Some("Not/AZone"))
    );
}
