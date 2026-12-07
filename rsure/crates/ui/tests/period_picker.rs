//! Port of Sure's `UI::PeriodPicker` component test.

mod common;

use chrono::{Days, NaiveDate};
use common::*;
use kernel::period::Period;
use scraper::Selector;
use ui::{html::Html, period_picker::PeriodPicker};

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, 6, 15).unwrap()
}

fn picker(selected: &str) -> PeriodPicker {
    PeriodPicker::new(selected, "/", today())
}

fn custom() -> Period {
    Period::custom(today() - Days::new(15), today()).unwrap()
}

struct Link {
    href: String,
    text: String,
    checked: String,
    action: String,
    frame: Option<String>,
}

fn links(html: &Html) -> Vec<Link> {
    let dom = dom(html);
    let sel = Selector::parse("a[role='menuitemradio']").unwrap();
    dom.select(&sel)
        .map(|a| Link {
            href: a.value().attr("href").unwrap_or("").into(),
            text: a.text().collect::<String>().trim().into(),
            checked: a.value().attr("aria-checked").unwrap_or("").into(),
            action: a.value().attr("data-turbo-action").unwrap_or("").into(),
            frame: a.value().attr("data-turbo-frame").map(str::to_string),
        })
        .collect()
}

fn preset_count() -> usize {
    Period::PRESET_KEYS.len()
}

#[test]
fn renders_one_menuitemradio_link_per_period_all_carrying_the_period_param_and_target_frame() {
    let html = picker("last_30_days").frame("dashboard_sections").render();

    let links = links(&html);
    assert_eq!(links.len(), preset_count());
    for link in links {
        assert!(link.href.contains("period="));
        assert_eq!(link.frame.as_deref(), Some("dashboard_sections"));
    }
}

#[test]
fn marks_the_selected_period_with_aria_checked_and_a_check_glyph() {
    let html = picker("last_90_days").frame("dashboard_sections").render();

    let checked: Vec<_> = links(&html)
        .into_iter()
        .filter(|l| l.checked == "true")
        .collect();
    assert_eq!(checked.len(), 1);
    assert!(checked[0].href.contains("period=last_90_days"));
    assert_selector(&html, "a[aria-checked='true'] svg");
}

#[test]
fn trigger_button_shows_the_selected_periods_short_label() {
    let html = picker("last_30_days").render();

    let label = Period::from_key("last_30_days", today())
        .unwrap()
        .label_short();
    assert!(text(&html).contains(&label));
}

#[test]
fn trigger_accessible_name_announces_the_selected_period() {
    let html = picker("last_90_days").render();

    let label = Period::from_key("last_90_days", today())
        .unwrap()
        .label_short();
    assert_selector(&html, &format!("button[aria-label='Time period: {label}']"));
}

#[test]
fn trigger_accessible_name_follows_the_locale() {
    let (html, label) = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            kernel::i18n::ensure_loaded();
            kernel::i18n::scope("de", async {
                let label = Period::from_key("last_90_days", today())
                    .unwrap()
                    .label_short();
                (picker("last_90_days").render(), label)
            })
            .await
        });

    assert_selector(&html, &format!("button[aria-label='Zeitraum: {label}']"));
}

#[test]
fn extra_params_are_merged_into_every_option_href() {
    let html = PeriodPicker::new("last_30_days", "/accounts/abc", today())
        .extra_param("chart_view", "balance")
        .render();

    let href = &links(&html)[0].href;
    assert!(href.starts_with("/accounts/abc?"));
    assert!(href.contains("chart_view=balance"));
    assert!(href.contains("period="));
}

#[test]
fn accepts_a_period_object_as_selected() {
    let period = Period::from_key("last_7_days", today()).unwrap();
    let html = PeriodPicker::new(period.clone(), "/", today()).render();

    assert!(text(&html).contains(&period.label_short()));
    assert_eq!(count(&html, "a[aria-checked='true']"), 1);
}

#[test]
fn trigger_shows_a_custom_ranges_dates_rather_than_falling_back_to_a_preset_label() {
    let range = custom();
    let html = PeriodPicker::new(range.clone(), "/", today()).render();

    let label = range.label_range(today());
    assert_selector(&html, &format!("button[aria-label='Time period: {label}']"));
}

#[test]
fn a_custom_range_adds_a_trailing_checked_row_so_the_list_still_has_one_selection() {
    let range = custom();
    let html = PeriodPicker::new(range.clone(), "/", today()).render();

    let links = links(&html);
    assert_eq!(links.len(), preset_count() + 1);
    assert_eq!(links.last().unwrap().text, range.label_short());

    let checked: Vec<_> = links.iter().filter(|l| l.checked == "true").collect();
    assert_eq!(checked.len(), 1);
    // Round-trips the active range, so selecting it re-applies rather than clears.
    assert!(
        checked[0]
            .href
            .contains(&format!("start_date={}", range.start_date()))
    );
    assert!(
        checked[0]
            .href
            .contains(&format!("end_date={}", range.end_date()))
    );
}

#[test]
fn custom_extra_params_replace_extra_params_on_the_custom_row_only() {
    let html = PeriodPicker::new(custom(), "/accounts/abc", today())
        .extra_param("chart_view", "balance")
        .custom_extra_params(&[("chart_view", "gains")])
        .render();

    let links = links(&html);
    let (last, rest) = links.split_last().unwrap();
    assert!(rest.iter().all(|l| l.href.contains("chart_view=balance")));
    assert!(last.href.contains("chart_view=gains"));
}

#[test]
fn the_custom_row_takes_extra_params_without_custom_extra_params() {
    let html = PeriodPicker::new(custom(), "/", today())
        .extra_param("chart_view", "balance")
        .render();

    assert!(
        links(&html)
            .last()
            .unwrap()
            .href
            .contains("chart_view=balance")
    );
}

#[test]
fn a_preset_selection_renders_no_custom_row() {
    let html = picker("last_30_days").render();

    assert_eq!(links(&html).len(), preset_count());
}

#[test]
fn framed_options_advance_the_url_so_a_preset_pick_clears_a_stale_custom_range() {
    let html = picker("last_30_days").frame("dashboard_sections").render();

    let unchecked: Vec<_> = links(&html)
        .into_iter()
        .filter(|l| l.checked == "false")
        .collect();
    assert!(!unchecked.is_empty());
    assert!(unchecked.iter().all(|l| l.action == "advance"));
}

#[test]
fn options_advance_the_url_without_an_explicit_frame_too() {
    let html = picker("last_30_days").render();

    let unchecked: Vec<_> = links(&html)
        .into_iter()
        .filter(|l| l.checked == "false")
        .collect();
    assert!(!unchecked.is_empty());
    assert!(unchecked.iter().all(|l| l.action == "advance"));
}

#[test]
fn re_picking_the_checked_preset_replaces_instead_of_stacking_a_history_entry() {
    let html = picker("last_30_days").frame("dashboard_sections").render();

    let checked: Vec<_> = links(&html)
        .into_iter()
        .filter(|l| l.checked == "true")
        .collect();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].action, "replace");
}

#[test]
fn the_custom_row_replaces_so_re_selecting_the_active_range_costs_no_history() {
    let html = PeriodPicker::new(custom(), "/", today()).render();

    let links = links(&html);
    assert_eq!(links.last().unwrap().action, "replace");
    assert_eq!(links.first().unwrap().action, "advance");
}

const LOAN_OPTIONS: [(&str, &str); 3] = [
    ("current_month", "M"),
    ("last_5_years", "5Y"),
    ("all_time", "All"),
];

#[test]
fn options_narrow_the_menu_to_their_pairs_labelled_from_the_options() {
    let html = PeriodPicker::new("last_5_years", "/accounts/abc", today())
        .options(&LOAN_OPTIONS)
        .render();

    let links = links(&html);
    assert_eq!(links.len(), LOAN_OPTIONS.len());
    for ((key, label), link) in LOAN_OPTIONS.iter().zip(&links) {
        assert!(link.href.contains(&format!("period={key}")));
        assert_eq!(&link.text, label);
    }
    assert_no_selector(&html, "a[href*='period=last_30_days']");

    let checked: Vec<_> = links.iter().filter(|l| l.checked == "true").collect();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].action, "replace");
    assert_eq!(
        count(
            &html,
            "a[role='menuitemradio'][aria-checked='false'][data-turbo-action='advance']"
        ),
        LOAN_OPTIONS.len() - 1
    );
}

#[test]
fn with_options_the_trigger_shows_the_options_label_for_the_selected_key() {
    // A label no Period uses, so the assertion cannot pass on Period's own label.
    let html = picker("last_5_years")
        .options(&[("last_5_years", "Five years"), ("all_time", "Whole life")])
        .render();

    assert_selector(&html, "button[aria-label='Time period: Five years']");
}

#[test]
fn options_leave_out_the_custom_range_row() {
    let html = PeriodPicker::new(custom(), "/", today())
        .options(&LOAN_OPTIONS)
        .render();

    assert_eq!(links(&html).len(), LOAN_OPTIONS.len());
    assert_no_selector(&html, "a[href*='start_date=']");
}
