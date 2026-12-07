//! Ports of Sure's component tests for Section, SegmentedControl, Table, Tooltip and Disclosure,
//! plus Tabs and Toggle, with each case also compared with the HTML Sure's Ruby component renders.

mod common;

use common::*;
use ui::{
    ds::{
        controls::{Segment, SegmentedControl, Tabs, Toggle, Tooltip},
        disclosure::{Disclosure, Section},
        table::{Column, Table},
    },
    html::{Attrs, Html},
};

// ---- section_test.rb

fn rent() -> Html {
    Html::raw("<p>Rent</p>")
}

#[test]
fn heads_a_card_of_rows_with_the_title_and_count_in_an_inset_shell() {
    let html = Section::new("Needs review", 2)
        .content(Html::raw("<p>Netflix</p>"))
        .render();

    assert_selector(
        &html,
        "section.rounded-xl.bg-surface-inset.p-1 .uppercase.text-secondary",
    );
    assert_selector_text(&html, "h2", "Needs review");
    assert_selector_text(&html, ".uppercase.text-secondary", "Needs review·2");
    assert_selector_text(&html, "[aria-hidden='true']", "·");
    // Straight in the shell, with nothing padding it narrower than other cards.
    assert_selector_text(
        &html,
        "section.bg-surface-inset.p-1 > div.bg-container.rounded-lg.shadow-border-xs > p",
        "Netflix",
    );
    assert_no_selector(&html, "details");
    assert_no_selector(&html, "svg");
    assert_golden("section_default", &html);
}

#[test]
fn ends_the_heading_row_with_the_aside() {
    let html = Section::new("Later", 1)
        .inset(false)
        .divided(false)
        .aside(Html::raw("<p>$120 overdue</p>"))
        .content(rent())
        .render();

    // the aside follows the heading inside the same row
    let (h2, aside) = (
        html.as_str().find("</h2>"),
        html.as_str().find("$120 overdue"),
    );
    assert!(h2.is_some() && aside.is_some() && h2 < aside);
    assert_selector_text(&html, "section > div > p", "$120 overdue");
    assert_golden("section_aside_flat", &html);
}

#[test]
fn leaves_the_shell_to_a_parent_that_stacks_several_sections() {
    let html = Section::new("Later", 1)
        .inset(false)
        .content(rent())
        .render();

    assert_no_selector(&html, ".bg-surface-inset");
    assert_selector_text(&html, "section h2", "Later");
    assert_selector_text(&html, "div.bg-container.rounded-lg > p", "Rent");
}

#[test]
fn rules_the_rows_apart_unless_asked_not_to() {
    let html = Section::new("Rent", 1).content(rent()).render();
    assert_selector(&html, "div.divide-y.divide-subdued > p");

    let html = Section::new("Rent", 1)
        .divided(false)
        .content(rent())
        .render();
    assert_no_selector(&html, ".divide-y");
}

#[test]
fn makes_the_card_the_query_container_for_its_rows() {
    let html = Section::new("This month", 1).content(rent()).render();

    assert_selector_text(&html, "div.\\@container.bg-container > p", "Rent");
}

#[test]
fn a_collapsible_section_folds_its_card_under_the_heading_and_remembers_it() {
    let html = Section::new("Possible new bills", 4)
        .collapsible(true)
        .persist_key("bills-suggested")
        .aside(Html::raw("<p>Tap to review</p>"))
        .content(Html::raw("<p>Hulu</p>"))
        .render();

    assert_selector(
        &html,
        "section.bg-surface-inset.p-1 > details[open][data-controller='persisted-disclosure'][data-persisted-disclosure-key-value='bills-suggested']",
    );
    assert_selector(&html, "summary svg");
    assert_selector_text(&html, "summary h2", "Possible new bills");
    assert_selector_text(&html, "summary p", "Tap to review");
    assert_selector_text(&html, "details .bg-container p", "Hulu");
    assert_no_selector(&html, "summary .bg-container");
    assert_golden("section_collapsible", &html);
}

#[test]
#[should_panic(expected = "persist_key")]
fn refuses_a_persist_key_on_a_section_that_cant_collapse() {
    let _ = Section::new("Needs review", 1)
        .persist_key("bills-review")
        .render();
}

// ---- segmented_control_test.rb

#[test]
fn renders_segments_as_buttons_by_default_with_the_base_and_active_classes() {
    let html = SegmentedControl::new()
        .segment(Segment::new("All").active())
        .segment(Segment::new("Over Budget"))
        .render();

    assert_selector(&html, "div.segmented-control[role=group]");
    assert_eq!(count(&html, "button.segmented-control__segment"), 2);
    assert_eq!(count(&html, "button.segmented-control__segment--active"), 1);
    assert_selector_text(&html, "button.segmented-control__segment--active", "All");
}

#[test]
fn href_renders_a_segment_as_a_link() {
    let html = SegmentedControl::new()
        .full_width()
        .segment(Segment::new("Sign in").href("/login").active())
        .segment(Segment::new("Sign up").href("/join"))
        .render();

    assert_selector_text(
        &html,
        "a.segmented-control__segment--active[href='/login']",
        "Sign in",
    );
    assert_selector_text(
        &html,
        "a.segmented-control__segment[href='/join']",
        "Sign up",
    );
    assert_golden("segmented_control_links_full", &html);
}

#[test]
fn full_width_stretches_the_track_and_each_segment() {
    let html = SegmentedControl::new()
        .full_width()
        .segment(Segment::new("One").active())
        .segment(Segment::new("Two"))
        .render();

    assert_selector(&html, "div.segmented-control.w-full");
    assert_eq!(count(&html, "button.segmented-control__segment.flex-1"), 2);
}

#[test]
fn aria_label_and_passthrough_attrs_land_on_the_wrapper() {
    let html = SegmentedControl::new()
        .aria_label("Filter")
        .data("controller", "x")
        .segment(Segment::new("A").active())
        .render();

    assert_selector(
        &html,
        "div.segmented-control[aria-label='Filter'][data-controller='x']",
    );
}

#[test]
fn per_segment_passthrough_class_and_data_merge_onto_the_segment() {
    let html = SegmentedControl::new()
        .aria_label("Filter")
        .data("controller", "x")
        .segment(
            Segment::new("All")
                .active()
                .class("custom-x")
                .data("id", "a"),
        )
        .segment(Segment::new("Over Budget"))
        .render();

    assert_selector(
        &html,
        "button.segmented-control__segment--active.custom-x[data-id='a']",
    );
    assert_golden("segmented_control_buttons", &html);
}

// ---- table_test.rb

struct Row {
    name: &'static str,
    amount: &'static str,
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            name: "Rent",
            amount: "$1,500.00",
        },
        Row {
            name: "Internet",
            amount: "$60.00",
        },
    ]
}

fn name_column() -> Column<Row> {
    Column::new("Name", |row: &Row, _| Html::text(row.name))
}

fn amount_column() -> Column<Row> {
    Column::new("Amount", |row: &Row, _| Html::text(row.amount))
}

fn basic_table() -> Table<Row> {
    Table::new(rows())
        .column(name_column())
        .column(amount_column().numeric())
}

#[test]
fn renders_a_header_cell_per_column_and_a_cell_per_row_and_column() {
    let html = basic_table().render();

    assert_eq!(
        count(
            &html,
            "thead th[scope='col'].uppercase.text-secondary.border-b.border-divider"
        ),
        2
    );
    assert_selector_text(&html, "thead th:first-child", "Name");
    assert_eq!(count(&html, "tbody tr"), 2);
    assert_selector_text(&html, "tbody tr:first-child td:first-child", "Rent");
    assert_selector_text(&html, "tbody tr:last-child td:last-child", "$60.00");
    assert_eq!(count(&html, "tbody td.px-4.py-3"), 4);
    assert_golden("table_basic", &html);
}

#[test]
fn draws_the_subdued_rule_above_every_row_but_the_first() {
    let html = basic_table().render();

    assert_selector(&html, "table.border-separate");
    assert_no_selector(&html, "tbody tr:first-child td.border-t");
    assert_eq!(
        count(&html, "tbody tr:last-child td.border-t.border-subdued"),
        2
    );
}

#[test]
fn right_aligns_a_numeric_columns_header_and_cells_with_tabular_digits() {
    let html = basic_table().render();

    assert_selector(
        &html,
        "thead th:last-child.text-right.tabular-nums.whitespace-nowrap",
    );
    assert_eq!(
        count(
            &html,
            "tbody td:last-child.text-right.tabular-nums.whitespace-nowrap"
        ),
        2
    );
    assert_eq!(count(&html, "tbody td:first-child.text-left"), 2);
    assert_no_selector(&html, "tbody td:first-child.tabular-nums");
}

#[test]
fn right_aligns_without_the_numeric_treatment_and_falls_back_to_left_for_an_unknown_alignment() {
    let html = Table::new(rows())
        .column(Column::new("Actions", |_: &Row, _| Html::text("…")).align("right"))
        .column(Column::new("Name", |row: &Row, _| Html::text(row.name)).align("nonsense"))
        .render();

    assert_selector(&html, "thead th:first-child.text-right");
    assert_no_selector(&html, "thead th:first-child.tabular-nums");
    assert_selector(&html, "thead th:last-child.text-left");
}

#[test]
fn passes_each_row_and_its_index_to_the_cell_block_and_applies_column_classes_to_body_cells_only() {
    let html = Table::new(rows())
        .column(
            Column::new("Device", |_: &Row, i| {
                Html::text(format!("Device {}", i + 1))
            })
            .row_header(),
        )
        .column(amount_column().class("privacy-sensitive"))
        .render();

    assert_selector_text(&html, "tbody th[scope='row'].font-medium", "Device 1");
    assert_selector_text(&html, "tbody tr:last-child th[scope='row']", "Device 2");
    assert_eq!(count(&html, "tbody td.privacy-sensitive"), 2);
    assert_no_selector(&html, "thead .privacy-sensitive");
}

#[test]
fn hides_a_columns_header_and_cells_below_a_container_size_and_leaves_other_columns_alone() {
    let html = Table::new(rows())
        .class("@container")
        .column(name_column())
        .column(amount_column().numeric().hide_below("md"))
        .render();

    assert_selector(&html, "div.\\@container");
    assert_selector(&html, "thead th:last-child.hidden.\\@md\\:table-cell");
    assert_eq!(
        count(&html, "tbody td:last-child.hidden.\\@md\\:table-cell"),
        2
    );
    assert_no_selector(&html, "thead th:first-child.hidden");
    assert_no_selector(&html, "tbody td:first-child.hidden");
}

#[test]
fn keeps_every_column_visible_without_hide_below() {
    let html = basic_table().render();

    assert_no_selector(&html, "th.hidden, td.hidden");
}

#[test]
#[should_panic(expected = "hide_below")]
fn refuses_an_unknown_hide_below_size() {
    let _ = Table::new(rows())
        .column(amount_column().hide_below("xl"))
        .render();
}

#[test]
fn adds_row_classes_from_the_row_class_function() {
    let html = Table::new(rows())
        .row_class(|row: &Row| (row.name == "Rent").then(|| "bg-container-inset".to_string()))
        .column(name_column())
        .render();

    assert_eq!(count(&html, "tbody tr.bg-container-inset"), 1);
    assert_selector_text(&html, "tbody tr.bg-container-inset", "Rent");
}

#[test]
fn adds_row_attributes_from_the_row_opts_function() {
    let html = Table::new(rows())
        .row_opts(|row: &Row| {
            Attrs::new()
                .data("controller", "clickable-row")
                .data("name", row.name)
        })
        .column(name_column())
        .render();

    assert_selector(
        &html,
        "tbody tr[data-controller='clickable-row'][data-name='Rent']",
    );
    assert_selector(
        &html,
        "tbody tr[data-controller='clickable-row'][data-name='Internet']",
    );
}

#[test]
fn stands_alone_as_a_card_by_default_and_sits_in_an_inset_frame_on_request() {
    let html = basic_table().render();
    assert_selector(&html, "div.table-scroll.rounded-xl.shadow-border-xs");
    assert_no_selector(&html, ".bg-container-inset");

    let html = basic_table().inset().render();
    assert_selector(
        &html,
        "div.rounded-xl.bg-container-inset.p-1 > div.table-scroll.rounded-lg",
    );
}

#[test]
fn gives_an_inset_tables_header_the_frames_background_sticky_or_not() {
    let html = basic_table().render();
    assert_no_selector(&html, "thead th.bg-container-inset");

    let html = basic_table().inset().render();
    assert_eq!(count(&html, "thead th.bg-container-inset"), 2);

    let html = basic_table().inset().sticky_header().render();
    assert_eq!(count(&html, "thead th.sticky.bg-container-inset"), 2);
    assert_no_selector(&html, "thead th.bg-container");
}

#[test]
fn caps_the_height_and_makes_the_header_cells_sticky() {
    let html = basic_table().sticky_header().render();

    assert_selector(&html, "div.table-scroll.max-h-128.overflow-y-auto");
    assert_eq!(count(&html, "thead th.sticky.top-0.z-10.bg-container"), 2);
}

#[test]
fn makes_the_scroll_area_a_named_focusable_region_only_when_given_a_label() {
    let html = basic_table().render();
    assert_no_selector(&html, "[role='region']");

    let html = basic_table().label("Payment schedule").render();
    assert_selector(
        &html,
        "div.table-scroll.focus-ring[role='region'][tabindex='0'][aria-label='Payment schedule']",
    );
}

#[test]
fn merges_an_extra_class_and_forwards_other_options_to_the_outer_element() {
    let html = basic_table()
        .class("hidden @3xl:block")
        .attr("id", "bills-table")
        .render();

    assert_selector(&html, "div#bills-table.hidden > div.table-scroll");
}

#[test]
fn marks_the_sorted_columns_header_with_aria_sort_and_leaves_the_rest_without_it() {
    let html = Table::new(rows())
        .column(name_column().aria_sort("ascending"))
        .column(amount_column().numeric())
        .render();

    assert_selector(&html, "thead th:first-child[aria-sort='ascending']");
    assert_eq!(count(&html, "thead th[aria-sort]"), 1);
}

#[test]
fn table_renders_like_sure_with_every_option() {
    let html = Table::new(rows())
        .inset()
        .sticky_header()
        .label("Payment schedule")
        .class("hidden @3xl:block")
        .attr("id", "bills-table")
        .column(name_column().row_header().aria_sort("ascending"))
        .column(
            Column::new("Amount", |row: &Row, _| Html::text(row.amount))
                .numeric()
                .hide_below("md")
                .class("privacy-sensitive"),
        )
        .column(Column::new("Actions", |_: &Row, _| Html::text("x")).align("right"))
        .render();
    assert_golden("table_inset_sticky_label", &html);
}

#[test]
fn renders_a_hidden_detail_row_after_each_row_the_row_detail_function_answers_for() {
    let table = Table::new(rows())
        .attr("id", "bills")
        .row_detail(|row: &Row| (row.name == "Rent").then(|| Html::text("Paid monthly")))
        .column(Column::new("Name", |row: &Row, index| {
            Html::raw(format!(
                "<button aria-controls=\"bills-detail-{index}\">{}</button>",
                row.name
            ))
        }))
        .column(amount_column().numeric());
    let html = table.render();

    assert_eq!(count(&html, "tbody tr"), 3);
    assert_selector_text(
        &html,
        "tbody tr:nth-child(2)#bills-detail-0[hidden] td[colspan='2']",
        "Paid monthly",
    );
    assert_selector(
        &html,
        "tbody tr:nth-child(1) button[aria-controls='bills-detail-0']",
    );
    assert_selector_text(&html, "tbody tr:nth-child(3) td:first-child", "Internet");
    assert_eq!(table.row_detail_id(0), "bills-detail-0");
}

#[test]
fn table_with_row_opts_and_detail_renders_like_sure() {
    let html = Table::new(rows())
        .attr("id", "bills")
        .row_class(|row: &Row| (row.name == "Rent").then(|| "bg-container-inset".to_string()))
        .row_opts(|row: &Row| {
            Attrs::new()
                .data("controller", "clickable-row")
                .data("name", row.name)
        })
        .row_detail(|row: &Row| (row.name == "Rent").then(|| Html::text("Paid monthly")))
        .column(name_column())
        .render();
    assert_golden("table_row_opts_detail", &html);
}

#[test]
fn renders_no_detail_rows_without_a_row_detail_function() {
    let html = basic_table().attr("id", "bills").render();

    assert_eq!(count(&html, "tbody tr"), 2);
    assert_no_selector(&html, "tbody tr[hidden]");
}

#[test]
#[should_panic(expected = "id")]
fn requires_an_id_when_given_a_row_detail_function() {
    let _ = Table::new(rows())
        .row_detail(|_: &Row| Some(Html::text("x")))
        .column(name_column())
        .render();
}

#[test]
#[should_panic(expected = "whitespace")]
fn a_table_with_detail_rows_refuses_an_id_with_whitespace() {
    let _ = Table::new(rows())
        .attr("id", "payment schedule")
        .row_detail(|_: &Row| Some(Html::text("x")))
        .column(name_column())
        .render();
}

#[test]
fn a_table_without_detail_rows_accepts_an_id_with_whitespace() {
    let _ = Table::new(rows())
        .attr("id", "payment schedule")
        .column(name_column())
        .render();
}

// ---- tooltip_test.rb

#[test]
fn uses_custom_trigger_content_when_provided() {
    let html = Tooltip::new()
        .text("Matched")
        .as_element("span")
        .trigger_content(Html::raw(
            "<span class=\"reconciliation-indicator\"></span>",
        ))
        .render();

    assert_selector(&html, "span.reconciliation-indicator");
    assert_no_selector(&html, "svg");
    assert_selector(&html, "[aria-describedby^='tooltip-']");
    assert_selector_text(&html, "[role='tooltip']", "Matched");
}

#[test]
fn tooltip_with_surface_variant_and_options_renders_like_sure() {
    let html = Tooltip::new()
        .text("Matched")
        .as_element("span")
        .variant("surface")
        .placement("right")
        .trigger_content(Html::raw(
            "<span class=\"reconciliation-indicator\"></span>",
        ))
        .html_class("size-full")
        .render();
    assert_golden("tooltip_surface_span_trigger_content", &html);
}

#[test]
fn defaults_to_the_inverse_surface_with_an_icon_trigger() {
    let html = Tooltip::new().text("Helpful hint").render();

    assert_selector(&html, "button[aria-describedby]");
    assert_selector_text(&html, "[role=tooltip].bg-inverse", "Helpful hint");
    assert_selector(&html, "[role=tooltip] .text-inverse");
    assert_golden("tooltip_default", &html);
}

#[test]
fn surface_variant_uses_the_themed_card() {
    let html = Tooltip::new()
        .text("Card content")
        .variant("surface")
        .render();

    assert_selector_text(&html, "[role=tooltip].chart-tooltip", "Card content");
    assert_selector(&html, "[role=tooltip] .text-primary");
    assert_no_selector(&html, "[role=tooltip].bg-inverse");
}

#[test]
fn custom_trigger_replaces_the_icon() {
    let html = Tooltip::new()
        .text("Full name")
        .trigger(Html::text("Trigger pill"))
        .render();

    assert_selector_text(&html, "span[aria-describedby]", "Trigger pill");
    assert_no_selector(&html, "button");
    assert_selector_text(&html, "[role=tooltip]", "Full name");
    assert_golden("tooltip_trigger_slot", &html);
}

#[test]
fn tooltip_content_block_renders_like_sure() {
    let html = Tooltip::new()
        .icon("help-circle")
        .size("md")
        .color("info")
        .content(Html::raw("Rich <b>content</b>"))
        .render();
    assert_golden("tooltip_content_block", &html);
}

#[test]
#[should_panic(expected = "variant")]
fn rejects_unknown_variants() {
    let _ = Tooltip::new().variant("neon");
}

// ---- disclosure_test.rb

#[test]
fn bare_variant_yields_panel_content_without_an_mt_2_wrapper() {
    let html = Disclosure::new()
        .variant("bare")
        .summary_class("cursor-pointer")
        .summary_content(Html::text("Toggle"))
        .content(Html::text("Panel"))
        .render();

    assert_selector(&html, "details.group");
    assert!(text(&html).contains("Panel"));
    assert!(!html.as_str().contains("<div class=\"mt-2\">"));
    assert_golden("disclosure_bare_summary", &html);
}

#[test]
fn body_wrapper_defaults_to_an_mt_2_margin() {
    let html = Disclosure::new()
        .title("More")
        .open(true)
        .content(Html::text("body text"))
        .render();

    assert_selector_text(&html, "details > div.mt-2", "body text");
    assert_golden("disclosure_default", &html);
}

#[test]
fn body_class_none_drops_the_body_margin_wrapper() {
    let html = Disclosure::new()
        .title("More")
        .open(true)
        .body_class(None)
        .content(Html::text("body text"))
        .render();

    assert_no_selector(&html, "details > div.mt-2");
    assert_selector_text(&html, "details > div", "body text");
}

#[test]
fn summary_data_puts_data_attributes_on_the_summary_not_the_details() {
    let html = Disclosure::new()
        .title("More")
        .align("left")
        .variant("card")
        .class("x")
        .summary_aria_label("toggle")
        .summary_data(
            Attrs::new()
                .data("controller", "probe")
                .data("action", "pointerup->probe#tap"),
        )
        .body_class(None)
        .content(Html::text("body text"))
        .render();

    assert_selector(
        &html,
        "details > summary[data-controller='probe'][data-action='pointerup->probe#tap']",
    );
    assert_no_selector(&html, "details[data-controller]");
    assert_golden("disclosure_left_card", &html);
}

#[test]
fn forwards_data_attributes_and_a_summary_class_override() {
    let html = Disclosure::new()
        .variant("inline")
        .data("controller", "color-icon-picker")
        .data("action", "mousedown->color-icon-picker#handleOutsideClick")
        .summary_class("custom-summary")
        .summary_content(Html::text("trigger"))
        .content(Html::text("Panel"))
        .render();

    assert_selector(&html, "details[data-controller='color-icon-picker']");
    assert_selector_text(&html, "summary.custom-summary", "trigger");
}

#[test]
fn disclosure_with_inline_summary_renders_like_sure() {
    let html = Disclosure::new()
        .variant("inline")
        .data("controller", "color-icon-picker")
        .summary_content(Html::text("trigger"))
        .content(Html::text("Panel"))
        .render();
    assert_golden("disclosure_inline_summary", &html);
}

// ---- Tabs and Toggle (no Sure test; compared with Sure's output)

#[test]
fn tabs_render_like_sure() {
    let html = Tabs::new("tab1")
        .session_key("k")
        .url_param_key("tab")
        .testid("tt")
        .button("tab1", "Tab 1")
        .button("tab2", "Tab 2")
        .panel("tab1", Html::raw("<p>Content for tab 1</p>"))
        .panel("tab2", Html::raw("<p>Content for tab 2</p>"))
        .render();
    assert_golden("tabs_default", &html);
}

#[test]
fn toggle_renders_like_sure_on_and_disabled() {
    let on = Toggle::new("t1")
        .name("setting[enabled]")
        .checked(true)
        .data("action", "x#y")
        .render();
    assert_golden("toggle_on", &on);

    let disabled = Toggle::new("t2")
        .name("setting[x]")
        .disabled(true)
        .checked_value("yes")
        .unchecked_value("no")
        .render();
    assert_golden("toggle_disabled", &disabled);
}
