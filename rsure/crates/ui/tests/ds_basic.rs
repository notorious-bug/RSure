//! Ports of Sure's component tests for Card, DetailRow, ActionRow, EmptyState, ExpandToggle,
//! FilledIcon, Pill, ProgressRing, ReviewRow and SearchResult, with each case also compared with
//! the HTML Sure's Ruby component renders.

mod common;

use common::*;
use ui::{
    ds::{
        pill::Pill,
        progress_ring::ProgressRing,
        simple::{
            ActionRow, Card, DetailRow, EmptyState, ExpandToggle, FilledIcon, Note, ReviewRow,
            SearchInput, SearchResult,
        },
    },
    html::{Attrs, Html},
};

// ---- card_test.rb

#[test]
fn card_renders_the_shared_card_shell_around_yielded_content() {
    let html = Card::new().content(Html::raw("Panel body")).render();
    assert_selector_text(
        &html,
        "section.bg-container.rounded-xl.shadow-border-xs.p-5.flex.flex-col",
        "Panel body",
    );
    assert_golden("card_plain", &html);
}

#[test]
fn card_merges_an_extra_class_without_dropping_the_shell() {
    let html = Card::new()
        .class("items-center")
        .attr("id", "budget-card")
        .content(Html::raw("Panel body"))
        .render();
    assert_selector(&html, "section.bg-container.items-center");
    // forwards non-class options to the section tag
    assert_selector(&html, "section#budget-card");
    assert_golden("card_class_id", &html);
}

#[test]
fn note_renders_like_sure() {
    let html = Note::new()
        .title("Heads up")
        .class("mt-2")
        .attr("id", "n")
        .content(Html::raw("Body"))
        .render();
    assert_golden("note_title", &html);
}

// ---- detail_row_test.rb

#[test]
fn detail_row_renders_the_label_and_value_as_a_dt_dd_pair() {
    let html = DetailRow::new("Payee").value("Whole Foods").render();
    assert_selector(&html, "div.flex.justify-between.items-start");
    assert_selector_text(&html, "dt.text-secondary.text-sm", "Payee");
    assert_selector_text(
        &html,
        "dd.text-primary.text-right.break-words",
        "Whole Foods",
    );
    assert_golden("detail_row_plain", &html);
}

#[test]
fn detail_row_renders_a_value_slot_when_the_value_needs_its_own_markup() {
    let html = DetailRow::new("Account")
        .value_slot(Html::raw("<a href='/accounts/1'>Checking</a>"))
        .render();
    assert_selector_text(&html, "dd a[href='/accounts/1']", "Checking");
}

#[test]
fn detail_row_wraps_by_default_and_truncates_on_request_and_can_shrink_either_way() {
    let html = DetailRow::new("Raw")
        .value("a very long provider value")
        .render();
    assert_selector(&html, "dd.min-w-0.break-words");
    assert_no_selector(&html, "dd.truncate");
    let html = DetailRow::new("Raw")
        .value("a very long provider value")
        .truncate()
        .render();
    assert_selector(&html, "dd.min-w-0.truncate");
    assert_no_selector(&html, "dd.break-words");
}

#[test]
fn detail_row_accepts_an_alignment_and_falls_back_to_start_for_an_unknown_one() {
    assert_selector(
        &DetailRow::new("Memo").value("x").align("center").render(),
        "div.items-center",
    );
    assert_selector(
        &DetailRow::new("Memo").value("x").align("nonsense").render(),
        "div.items-start",
    );
}

#[test]
fn detail_row_merges_an_extra_class_without_dropping_the_base_classes() {
    assert_selector(
        &DetailRow::new("Memo").value("x").class("pt-2").render(),
        "div.flex.justify-between.pt-2",
    );
}

#[test]
fn detail_row_adds_value_classes_and_forwards_non_class_options_to_the_row() {
    let html = DetailRow::new("Amount")
        .value("$10")
        .value_class("privacy-sensitive")
        .attr("id", "amount-row")
        .render();
    assert_selector(&html, "div#amount-row");
    assert_selector_text(&html, "dd.privacy-sensitive", "$10");
    let slot = DetailRow::new("Account")
        .value_slot(Html::raw("<a href='/accounts/1'>Checking</a>"))
        .align("center")
        .truncate()
        .value_class("privacy-sensitive")
        .class("pt-2")
        .attr("id", "r")
        .render();
    assert_golden("detail_row_slot", &slot);
}

// ---- action_row_test.rb

#[test]
fn action_row_renders_a_full_width_row_button_with_an_icon_gutter_and_label() {
    let html = ActionRow::new()
        .text("Create category")
        .icon("plus")
        .render();
    assert_selector_text(&html, "button[type=button].flex.w-full", "Create category");
    assert_selector(&html, "button > span:first-child svg");
    assert_golden("action_row_text_icon", &html);
}

#[test]
fn action_row_keeps_the_gutter_without_an_icon_so_labels_align() {
    let html = ActionRow::new().text("Back").render();
    assert_selector(&html, "button > span:first-child.w-5");
    assert_no_selector(&html, "button svg");
}

#[test]
fn action_row_hidden_renders_hidden_instead_of_flex_for_stimulus_to_reveal() {
    let html = ActionRow::new().text("Create").hidden().render();
    assert_selector(&html, "button.hidden");
    assert_no_selector(&html, "button.flex");
}

#[test]
fn action_row_tone_sets_emphasis_and_unknown_tones_fall_back_to_primary() {
    assert_selector(
        &ActionRow::new()
            .text("Supporting")
            .tone("secondary")
            .render(),
        "button.text-secondary",
    );
    assert_selector(
        &ActionRow::new().text("Main").tone("bogus").render(),
        "button.font-medium.text-primary",
    );
    assert_golden(
        "action_row_hidden_secondary",
        &ActionRow::new()
            .text("Back")
            .hidden()
            .tone("secondary")
            .render(),
    );
}

#[test]
fn action_row_block_content_replaces_the_text_label_and_extra_options_reach_the_button() {
    let html = ActionRow::new()
        .data("action", "picker#choose")
        .data("parent_id", "42")
        .aria("label", "Choose parent")
        .content(Html::raw("<span class='badge'>Shopping</span>"))
        .render();
    assert_selector_text(
        &html,
        "button[data-action='picker#choose'][data-parent-id='42'][aria-label='Choose parent'] span.badge",
        "Shopping",
    );
    assert_golden("action_row_block", &html);
}

// ---- empty_state_test.rb

#[test]
fn empty_state_renders_a_centered_wrapper_with_title_and_description() {
    let html = EmptyState::new("repeat", "No data yet")
        .description("Add something.")
        .render();
    assert_selector(&html, "div.text-center.items-center");
    assert_selector_text(&html, "p.text-primary", "No data yet");
    assert_selector_text(&html, "p.text-secondary", "Add something.");
    assert_golden("empty_state_full", &html);
}

#[test]
fn empty_state_description_is_optional() {
    let html = EmptyState::new("repeat", "Empty").render();
    assert_selector_text(&html, "p.text-primary", "Empty");
    assert_no_selector(&html, "p.text-secondary");
}

#[test]
fn empty_state_renders_the_action_slot() {
    let html = EmptyState::new("repeat", "Empty")
        .action(Html::raw("<a href='/go'>Go</a>"))
        .render();
    assert_selector_text(&html, "a[href='/go']", "Go");
}

#[test]
fn empty_state_passthrough_class_merges_onto_the_wrapper() {
    let html = EmptyState::new("repeat", "Empty")
        .class("custom-x")
        .attr("id", "es")
        .action(Html::raw("<a href='/go'>Go</a>"))
        .render();
    assert_selector(&html, "div.custom-x.text-center");
    assert_golden("empty_state_action", &html);
}

// ---- expand_toggle_test.rb

fn sidebar_toggle() -> ExpandToggle {
    ExpandToggle::new(
        "Expand all",
        "Collapse all",
        Attrs::new().data("account_sidebar_expand_all", "true"),
    )
    .class_name("shrink-0")
}

#[test]
fn expand_toggle_renders_the_presence_marker_attribute_and_icon_only_shell_the_sidebar_js_keys_off()
{
    let html = sidebar_toggle().render();
    assert_selector(&html, "button[data-account-sidebar-expand-all]");
    assert_selector(
        &html,
        "button[data-account-sidebar-expand-all][type='button']",
    );
    assert_selector(&html, "button[data-expand-label='Expand all']");
    assert_selector(&html, "button[data-collapse-label='Collapse all']");
    assert_selector(&html, "button[aria-expanded='false']");
    assert_selector(&html, "button[aria-label='Expand all']");
    assert_selector(&html, "button [data-icon='expand']");
    assert_selector(&html, "button [data-icon='collapse']");
    assert_golden("expand_toggle", &html);
}

#[test]
fn expand_toggle_renders_the_balance_sheet_marker_without_a_shrink_class() {
    let html = ExpandToggle::new(
        "Expand all",
        "Collapse all",
        Attrs::new().data("balance_sheet_expand_all", "true"),
    )
    .render();
    assert_selector(&html, "button[data-balance-sheet-expand-all]");
    assert_selector(
        &html,
        "button[data-balance-sheet-expand-all][aria-expanded='false']",
    );
    assert_selector(&html, "button[aria-label='Expand all']");
}

#[test]
fn expand_toggle_keeps_the_shared_icon_only_outline_style_and_the_callers_extra_class() {
    assert_selector(
        &sidebar_toggle().render(),
        "button.shrink-0.border.border-primary.bg-container.text-primary",
    );
}

// ---- filled_icon_test.rb

#[test]
fn filled_icon_text_fallback_renders_one_letter_by_default() {
    let html = FilledIcon::new().text("Example").render();
    assert_eq!(text(&html), "E");
    assert_golden("filled_icon_text", &html);
}

#[test]
fn filled_icon_text_fallback_can_render_multiple_initials_when_requested() {
    assert_eq!(
        text(&FilledIcon::new().text("EX").text_length(2).render()),
        "EX"
    );
}

#[test]
fn filled_icon_accepts_extra_container_classes() {
    let html = FilledIcon::new()
        .text("EX")
        .text_length(2)
        .class_name("w-full h-full")
        .render();
    assert_selector_text(&html, ".w-full.h-full", "EX");
    let full = FilledIcon::new()
        .text("EX")
        .text_length(2)
        .class_name("w-full h-full")
        .variant("surface")
        .size("lg")
        .rounded()
        .render();
    assert_golden("filled_icon_text_two", &full);
    let icon = FilledIcon::new()
        .icon("wallet")
        .hex_color("#ff0000")
        .description("Wallet")
        .size("sm")
        .render();
    assert_golden("filled_icon_icon_described", &icon);
}

// ---- pill_test.rb

#[test]
fn pill_marker_mode_renders_uppercase_sub_12px_chrome_with_rounded_md() {
    let html = Pill::new().label("Beta").tone("violet").render();
    let c = classes(&html, "span");
    assert!(c.contains(&"uppercase".to_string()));
    assert!(c.iter().any(|c| c == "text-[10px]" || c == "text-[11px]"));
    assert!(c.contains(&"rounded-md".to_string()));
    assert!(!c.contains(&"rounded-full".to_string()));
    assert_golden("pill_marker", &html);
}

#[test]
fn pill_marker_false_renders_normal_case_ds_scale_chrome_with_rounded_full() {
    let html = Pill::new()
        .label("Active")
        .tone("success")
        .marker(false)
        .render();
    let c = classes(&html, "span");
    assert!(!c.contains(&"uppercase".to_string()));
    assert!(c.iter().any(|c| c == "text-xs" || c == "text-sm"));
    assert!(!c.iter().any(|c| c == "text-[10px]" || c == "text-[11px]"));
    assert!(c.contains(&"rounded-full".to_string()));
    assert!(!c.contains(&"rounded-md".to_string()));
    assert_golden("pill_badge_success", &html);
}

#[test]
fn pill_semantic_tone_aliases_resolve_to_visual_palette_tones() {
    for (alias, expected) in [
        ("success", "green"),
        ("warning", "amber"),
        ("error", "red"),
        ("destructive", "red"),
        ("info", "indigo"),
        ("neutral", "gray"),
    ] {
        assert_eq!(
            Pill::new().label("x").tone(alias).tone_name(),
            expected,
            "{alias}"
        );
    }
}

#[test]
fn pill_unknown_tone_falls_back_to_violet() {
    assert_eq!(
        Pill::new().label("x").tone("nonexistent").tone_name(),
        "violet"
    );
}

#[test]
fn pill_red_tone_palette_resolves_to_red_tokens() {
    let palette = Pill::new().label("Failed").tone("error").palette();
    assert!(palette.dot.contains("color-red-500"));
    assert!(palette.bg.contains("color-red-50"));
}

#[test]
fn pill_marker_mode_shows_the_dot_by_default() {
    assert_selector(
        &Pill::new().label("Beta").tone("violet").render(),
        "span.inline-block.rounded-full",
    );
}

#[test]
fn pill_badge_mode_is_dot_less_by_default() {
    assert_no_selector(
        &Pill::new()
            .label("Member")
            .tone("neutral")
            .marker(false)
            .render(),
        "span.inline-block.rounded-full",
    );
}

#[test]
fn pill_badge_mode_opts_back_into_the_dot_with_show_dot_true() {
    let html = Pill::new()
        .label("Active")
        .tone("success")
        .marker(false)
        .show_dot(true)
        .render();
    assert_selector(&html, "span.inline-block.rounded-full");
    let outline = Pill::new()
        .label("Active")
        .tone("success")
        .marker(false)
        .show_dot(true)
        .style("outline")
        .size("md")
        .render();
    assert_golden("pill_badge_dot", &outline);
}

#[test]
fn pill_marker_mode_can_drop_the_dot_with_show_dot_false() {
    assert_no_selector(
        &Pill::new()
            .label("Beta")
            .tone("violet")
            .show_dot(false)
            .render(),
        "span.inline-block.rounded-full",
    );
}

#[test]
fn pill_custom_color_renders_dynamic_badge_styles() {
    let html = Pill::new()
        .label("Groceries")
        .marker(false)
        .custom_color("#f97316")
        .render();
    let style = attr(&html, "span", "style").unwrap();
    assert!(style.contains("color-mix(in oklab, #f97316 10%, transparent)"));
    assert!(style.contains("color: #f97316"));
    let filled = Pill::new()
        .label("Groceries")
        .marker(false)
        .custom_color("#f97316")
        .style("filled")
        .label_testid("category-name")
        .render();
    assert_golden("pill_custom_color", &filled);
}

#[test]
fn pill_icon_option_renders_glyph_in_place_of_dot() {
    let html = Pill::new()
        .label("Syncing")
        .tone("info")
        .marker(false)
        .icon("loader")
        .render();
    assert_selector(&html, "svg");
    assert_no_selector(&html, "span.inline-block.rounded-full");
}

#[test]
fn pill_truncate_true_lets_the_pill_shrink_and_ellipsizes_the_label() {
    let html = Pill::new()
        .label("A very long category name")
        .marker(false)
        .truncate()
        .render();
    let c = classes(&html, "span[title='A very long category name']");
    assert!(c.contains(&"max-w-full".to_string()));
    assert!(c.contains(&"min-w-0".to_string()));
    assert!(!c.contains(&"shrink-0".to_string()));
    assert!(!c.contains(&"whitespace-nowrap".to_string()));
    assert_selector_text(&html, "span.min-w-0.truncate", "A very long category name");
    let everything = Pill::new()
        .label("A very long category name")
        .marker(false)
        .truncate()
        .icon("utensils")
        .icon_size("sm")
        .mono()
        .tone("error")
        .title("T")
        .render();
    assert_golden("pill_icon_truncate_mono", &everything);
}

#[test]
fn pill_default_pills_keep_intrinsic_width() {
    let html = Pill::new().label("Active").marker(false).render();
    let c = classes(&html, "span");
    assert!(c.contains(&"shrink-0".to_string()));
    assert!(c.contains(&"whitespace-nowrap".to_string()));
    assert_no_selector(&html, "span.truncate");
}

#[test]
fn pill_label_testid_stamps_data_testid_on_the_label_span() {
    let html = Pill::new()
        .label("Groceries")
        .marker(false)
        .label_testid("category-name")
        .render();
    assert_selector_text(&html, "span[data-testid='category-name']", "Groceries");
}

#[test]
fn pill_icon_size_passes_through_to_the_icon_helper() {
    assert_selector(
        &Pill::new()
            .label("Food")
            .marker(false)
            .icon("utensils")
            .icon_size("sm")
            .render(),
        "svg.w-4.h-4",
    );
}

#[test]
fn pill_mono_true_applies_font_mono_for_technical_labels() {
    let html = Pill::new()
        .label("default: 3 · 0.1s latency")
        .tone("neutral")
        .marker(false)
        .mono()
        .render();
    assert!(classes(&html, "span").contains(&"font-mono".to_string()));
}

#[test]
fn pill_dot_only_renders_like_sure() {
    assert_golden(
        "pill_dot_only",
        &Pill::new().label("Beta").dot_only().tone("info").render(),
    );
}

// ---- progress_ring_test.rb

#[test]
fn progress_ring_renders_a_track_circle_and_a_progress_arc() {
    let html = ProgressRing::new(50).tone("success").render();
    assert_eq!(count(&html, "svg circle"), 2);
}

#[test]
fn progress_ring_renders_the_center_percent_by_default_and_clamps_it() {
    assert!(text(&ProgressRing::new(140).render()).contains("100%"));
    assert!(text(&ProgressRing::new(-10).render()).contains("0%"));
    assert_golden("progress_ring_clamped", &ProgressRing::new(140).render());
}

#[test]
fn progress_ring_show_percent_false_omits_the_center_label() {
    assert!(!text(&ProgressRing::new(40).show_percent(false).render()).contains("40%"));
}

#[test]
fn progress_ring_exposes_a_progressbar_role_and_value_only_when_labelled() {
    let html = ProgressRing::new(30).label("Goal progress").render();
    assert_selector(
        &html,
        "[role='progressbar'][aria-valuenow='30'][aria-label='Goal progress']",
    );
    assert_no_selector(&ProgressRing::new(30).render(), "[role='progressbar']");
    let labelled = ProgressRing::new(30)
        .label("Goal progress")
        .tone("success")
        .size(48)
        .stroke_width(4)
        .show_percent(false)
        .render();
    assert_golden("progress_ring_labelled", &labelled);
}

#[test]
fn progress_ring_tone_selects_the_arc_stroke_color_token() {
    assert_eq!(
        ProgressRing::new(1).tone("success").stroke_color(),
        "var(--color-success)"
    );
    assert_eq!(
        ProgressRing::new(1).tone("warning").stroke_color(),
        "var(--color-warning)"
    );
    assert_eq!(
        ProgressRing::new(1).tone("destructive").stroke_color(),
        "var(--color-destructive)"
    );
    assert_eq!(
        ProgressRing::new(1).tone("bogus").stroke_color(),
        "var(--color-gray-400)"
    );
}

#[test]
fn progress_ring_dash_offset_runs_from_full_circumference_at_0_to_zero_at_100() {
    let ring = ProgressRing::new(0);
    assert!((ring.circumference_f() - ring.dash_offset_f()).abs() < 0.001);
    assert!(ProgressRing::new(100).dash_offset_f().abs() < 0.001);
}

// ---- review_row_test.rb

#[test]
fn review_row_renders_the_text_and_the_actions_in_a_row_that_queries_its_own_width() {
    let html = ReviewRow::new()
        .content(Html::raw("<p>Netflix</p>"))
        .actions(Html::raw("<a href='/confirm'>Confirm</a>"))
        .render();
    assert_selector(&html, "div.\\@container > div.flex-col.\\@md\\:flex-row");
    assert_selector_text(&html, "div.min-w-0 p", "Netflix");
    assert_selector_text(&html, "div.shrink-0 a[href='/confirm']", "Confirm");
    assert_golden("review_row_actions", &html);
}

#[test]
fn review_row_lets_an_unspaced_descriptor_break() {
    let html = ReviewRow::new()
        .content(Html::raw("VERIZONWIRELESSPAYMENTREF1234567890"))
        .render();
    assert_selector(&html, "div.min-w-0.wrap-anywhere");
}

#[test]
fn review_row_omits_the_actions_wrapper_without_actions() {
    let html = ReviewRow::new().content(Html::raw("Netflix")).render();
    assert_no_selector(&html, "div.shrink-0");
    assert_golden("review_row_plain", &html);
}

// ---- search_result_test.rb

#[test]
fn search_result_renders_the_title_and_subtitle_in_a_link() {
    let html = SearchResult::new("/settings/security")
        .title("Security")
        .subtitle("Account")
        .icon("shield")
        .render();
    assert_selector(&html, "a[href='/settings/security']");
    assert_selector_text(&html, "a [data-slot=title].text-primary", "Security");
    assert_selector_text(&html, "a [data-slot=subtitle].text-secondary", "Account");
    assert_golden("search_result_full", &html);
}

#[test]
fn search_result_renders_the_icon_when_given_one() {
    assert_selector(
        &SearchResult::new("/")
            .title("Security")
            .icon("shield")
            .render(),
        "[data-slot=icon] svg",
    );
}

#[test]
fn search_result_renders_an_empty_row_for_a_script_to_fill_in() {
    let html = SearchResult::new("#").render();
    assert_selector(&html, "[data-slot=icon]:empty");
    assert_selector(&html, "[data-slot=title]:empty");
    assert_selector(&html, "[data-slot=subtitle]:empty");
    assert_golden("search_result_empty", &html);
}

#[test]
fn search_result_merges_caller_classes_and_forwards_other_attributes() {
    let html = SearchResult::new("/")
        .title("A")
        .class("extra")
        .attr("role", "option")
        .aria("selected", "false")
        .data("turbo", false)
        .render();
    assert_selector(
        &html,
        "a.extra.rounded-lg[role=option][aria-selected=false][data-turbo=false]",
    );
    assert_golden("search_result_opts", &html);
}

// ---- search input (no Sure test; compared with Sure's rendering)

#[test]
fn search_input_renders_like_sure() {
    let standalone = SearchInput::new()
        .name("q")
        .placeholder("Search")
        .value("abc")
        .class("w-full")
        .data("action", "input->x#y")
        .render();
    assert_golden("search_input_standalone", &standalone);
    assert_golden(
        "search_input_embedded",
        &SearchInput::new()
            .variant("embedded")
            .placeholder("Find")
            .render(),
    );
}
