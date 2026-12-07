//! `DS::Sparkline` has no Sure test of its own; the expected geometry below is worked out by hand
//! from the component's constants (left pad 10, span 316, baseline 62, value height 48).

mod common;

use chrono::NaiveDate;
use common::*;
use ui::ds::sparkline::Sparkline;

fn date(m: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, m, 1).unwrap()
}

fn three_points() -> Sparkline {
    Sparkline::new(
        vec![(date(1), 0.0), (date(2), 5.0), (date(3), 10.0)],
        "Payment history",
    )
}

#[test]
fn draws_one_polyline_through_evenly_spaced_points_scaled_to_the_peak() {
    let html = three_points().render();

    assert_selector(
        &html,
        "svg[viewBox='0 0 336 84'][role='img'][aria-label='Payment history']",
    );
    // x = 10, 168, 326; y = 62 - value / 10 * 48
    assert_eq!(
        attr(&html, "polyline", "points").as_deref(),
        Some("10.0,62.0 168.0,38.0 326.0,14.0")
    );
}

#[test]
fn a_dot_per_point_hollow_when_the_value_is_zero() {
    let html = three_points().render();

    assert_eq!(count(&html, "circle"), 3);
    assert_eq!(count(&html, "circle[fill='none']"), 1);
    assert_eq!(count(&html, "circle[fill='currentColor']"), 2);
    assert_selector(&html, "circle[cx='168.0'][cy='38.0'][r='3']");
}

#[test]
fn labels_every_other_point_with_the_formatted_date() {
    let html = three_points().render();

    assert_eq!(count(&html, "text"), 2);
    assert_selector_text(&html, "text[x='10.0']", "Jan");
    assert_selector_text(&html, "text[x='326.0']", "Mar");
}

#[test]
fn takes_its_color_from_the_css_class_and_a_label_format() {
    let html = three_points()
        .css("w-24 text-destructive")
        .label_format("%Y")
        .render();

    assert_selector(&html, "svg.w-24.text-destructive");
    assert_selector_text(&html, "text[x='10.0']", "2025");
}

#[test]
fn defaults_to_a_full_width_success_colored_chart() {
    assert_selector(&three_points().render(), "svg.w-full.text-success");
}

#[test]
fn an_all_zero_series_sits_on_the_baseline() {
    let html = Sparkline::new(vec![(date(1), 0.0), (date(2), 0.0)], "Flat").render();

    assert_eq!(
        attr(&html, "polyline", "points").as_deref(),
        Some("10.0,62.0 326.0,62.0")
    );
}
