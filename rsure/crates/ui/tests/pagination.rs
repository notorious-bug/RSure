//! `PaginationHelper` and the `shared/_pagination` bar, checked against Pagy's real output.

mod common;

use common::*;
use serde_json::Value;
use ui::{
    html::{Html, escape},
    pagination::{MobileState, Pagination, Pagy, Slot, pagination_mobile_plan},
};

use Slot::{Current, Gap, Page};

/// What a phone would show: kept slots, plus an ellipsis wherever a run of pages is collapsed.
fn mobile_render(series: &[Slot]) -> String {
    let plan = pagination_mobile_plan(series);
    series
        .iter()
        .zip(plan)
        .filter_map(|(slot, state)| match state {
            MobileState::Visible => Some(match slot {
                Gap => "…".to_string(),
                Page(n) | Current(n) => n.to_string(),
            }),
            MobileState::Collapsed => Some("…".to_string()),
            MobileState::DesktopOnly => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ruby's `Array#inspect` of a Pagy series.
fn inspect(series: &[Slot]) -> String {
    let items: Vec<String> = series
        .iter()
        .map(|slot| match slot {
            Page(n) => n.to_string(),
            Current(n) => format!("\"{n}\""),
            Gap => ":gap".into(),
        })
        .collect();
    format!("[{}]", items.join(", "))
}

#[test]
fn collapses_the_middle_of_a_long_series_behind_an_ellipsis() {
    let series = [
        Page(1),
        Gap,
        Page(3),
        Page(4),
        Current(5),
        Page(6),
        Page(7),
        Gap,
        Page(760),
    ];
    assert_eq!("1 … 5 … 760", mobile_render(&series));
}

#[test]
fn keeps_the_first_and_last_page_of_a_long_series() {
    let plan = pagination_mobile_plan(&[
        Current(1),
        Page(2),
        Page(3),
        Page(4),
        Page(5),
        Gap,
        Page(760),
    ]);

    assert_eq!(MobileState::Visible, plan[0], "first page must stay");
    assert_eq!(
        MobileState::Visible,
        *plan.last().unwrap(),
        "last page must stay"
    );
}

#[test]
fn leaves_a_short_series_untouched() {
    assert_eq!("1 2 3", mobile_render(&[Current(1), Page(2), Page(3)]));
}

#[test]
fn a_collapsed_run_away_from_any_gap_gets_its_own_ellipsis() {
    let series = [
        Page(1),
        Page(2),
        Current(3),
        Page(4),
        Page(5),
        Gap,
        Page(760),
    ];
    assert_eq!("1 … 3 … 760", mobile_render(&series));
}

#[test]
fn a_gapless_series_still_marks_the_pages_it_drops() {
    let series = [Current(1), Page(2), Page(3), Page(4), Page(5), Page(6)];
    assert_eq!("1 … 6", mobile_render(&series));
}

#[test]
fn does_not_double_up_on_an_ellipsis_pagy_already_emitted() {
    let series = [
        Current(1),
        Page(2),
        Page(3),
        Page(4),
        Page(5),
        Gap,
        Page(760),
    ];
    assert_eq!("1 … 760", mobile_render(&series));
}

#[test]
fn never_hides_a_gap_or_the_current_page() {
    let plan = pagination_mobile_plan(&[
        Page(1),
        Gap,
        Page(3),
        Page(4),
        Current(5),
        Page(6),
        Page(7),
        Gap,
        Page(760),
    ]);

    assert_eq!(MobileState::Visible, plan[1], ":gap must stay");
    assert_eq!(MobileState::Visible, plan[4], "current page must stay");
    assert_eq!(MobileState::Visible, plan[7], ":gap must stay");
}

#[test]
fn no_surviving_pair_of_pages_reads_as_adjacent_unless_it_is() {
    let all: Vec<Vec<Slot>> = vec![
        vec![
            Page(1),
            Page(2),
            Current(3),
            Page(4),
            Page(5),
            Gap,
            Page(760),
        ],
        vec![Current(1), Page(2), Page(3), Page(4), Page(5), Page(6)],
        vec![
            Page(1),
            Gap,
            Page(3),
            Page(4),
            Current(5),
            Page(6),
            Page(7),
            Gap,
            Page(760),
        ],
        vec![
            Page(1),
            Page(2),
            Page(3),
            Page(4),
            Current(5),
            Page(6),
            Page(7),
        ],
        vec![
            Page(1),
            Gap,
            Page(756),
            Page(757),
            Page(758),
            Page(759),
            Current(760),
        ],
        vec![Page(1), Current(2), Page(3), Page(4), Page(5), Page(6)],
    ];
    let mut checked = 0;

    for series in &all {
        let rendered = mobile_render(series);
        let tokens: Vec<&str> = rendered.split(' ').collect();
        for pair in tokens.windows(2) {
            if pair[0] == "…" || pair[1] == "…" {
                continue;
            }
            checked += 1;
            let (a, b): (u32, u32) = (pair[0].parse().unwrap(), pair[1].parse().unwrap());
            assert_eq!(
                a + 1,
                b,
                "{series:?} rendered {rendered}: {a} and {b} are not consecutive"
            );
        }
    }

    assert!(
        checked > 0,
        "every pair was separated by an ellipsis, so this asserted nothing"
    );
}

#[test]
fn the_series_matches_what_pagy_builds() {
    let real: Value = serde_json::from_str(include_str!("golden/pagy_series.json")).unwrap();
    let real = real.as_object().unwrap();
    assert!(real.len() > 50);

    for (key, expected) in real {
        let (last, page) = key.split_once('/').unwrap();
        let (last, page): (u32, u32) = (last.parse().unwrap(), page.parse().unwrap());
        let series = Pagy::new(last as u64, page, 1).series();
        let actual: Vec<Value> = series
            .iter()
            .map(|slot| match slot {
                Page(n) => Value::from(*n),
                Current(n) => Value::from(n.to_string()),
                Gap => Value::from("gap"),
            })
            .collect();
        assert_eq!(
            expected.as_array().unwrap(),
            &actual,
            "series for page {page} of {last}"
        );
    }
}

#[test]
fn the_bar_matches_what_sure_renders() {
    for (name, count, page, limit) in [
        ("p1", 1000, 1, 20),
        ("p5", 1000, 5, 20),
        ("p50", 1000, 50, 20),
        ("p3of3", 55, 3, 20),
        ("p1of1", 5, 1, 20),
        ("p2of6", 100, 2, 20),
        ("p4of9", 180, 4, 20),
        ("p25of50", 1000, 25, 20),
    ] {
        let pagy = Pagy::new(count, page, limit);
        let bar = Pagination::new(pagy).render();
        let html = Html(format!(
            "{bar}<pre id=\"series\">{}</pre>",
            escape(&inspect(&pagy.series()))
        ));
        assert_golden(&format!("pagination_{name}"), &html);
    }
}
