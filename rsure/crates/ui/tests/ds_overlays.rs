//! Ports of Sure's component tests for MenuItem, Popover, Dialog and Select, plus Menu, with each
//! case also compared with the HTML Sure's Ruby component renders.

mod common;

use common::*;
use ui::{
    context::{RenderContext, sync_scope},
    ds::{
        button::Button,
        overlays::{Dialog, DialogHeader, Menu, MenuItem, Popover, Trigger},
        select::{Select, SelectItem, SelectObject},
    },
    html::Html,
};

// ---- menu_item_test.rb

#[test]
fn selectable_item_reserves_a_fixed_width_check_gutter_and_shows_the_check_when_selected() {
    let html = MenuItem::new("link")
        .text("30D")
        .href("/")
        .selected(true)
        .render();

    assert_eq!(count(&html, "span.shrink-0.w-5"), 1);
    assert_eq!(count(&html, "span.shrink-0.w-5 svg"), 1);
    // Selection is exposed to assistive tech, not only visually.
    assert_selector(&html, "a[role='menuitemradio'][aria-checked='true']");
    assert!(text(&html).contains("30D"));
    assert_golden("menu_item_selected", &html);
}

#[test]
fn selectable_item_keeps_the_reserved_gutter_no_glyph_when_not_selected() {
    let html = MenuItem::new("link")
        .text("90D")
        .href("/")
        .selected(false)
        .render();

    assert_eq!(count(&html, "span.shrink-0.w-5"), 1);
    assert_no_selector(&html, "span.shrink-0.w-5 svg");
    assert_selector(&html, "a[role='menuitemradio'][aria-checked='false']");
    assert_golden("menu_item_unselected", &html);
}

#[test]
fn plain_action_item_selected_nil_renders_no_check_gutter() {
    let html = MenuItem::new("link")
        .text("Edit")
        .href("/")
        .icon("pencil-line")
        .render();

    assert_no_selector(&html, "span.shrink-0.w-5");
    assert_selector(&html, "a[role='menuitem']");
    assert_no_selector(&html, "[aria-checked]");
    assert!(text(&html).contains("Edit"));
}

#[test]
fn menu_item_variants_render_like_sure() {
    let link = MenuItem::new("link")
        .text("Edit")
        .href("/")
        .icon("pencil-line")
        .frame("modal")
        .data("x", "y")
        .render();
    assert_golden("menu_item_action_icon", &link);

    let button = MenuItem::new("button")
        .text("Delete")
        .href("/things/1")
        .method("delete")
        .icon("trash-2")
        .confirm("Sure?")
        .render();
    assert_golden("menu_item_button_delete", &button);

    assert_golden("menu_item_divider", &MenuItem::new("divider").render());
}

// ---- menu (no Sure test)

#[test]
fn menu_renders_like_sure() {
    let icon = Menu::new()
        .testid("m")
        .max_height("10rem")
        .icon_vertical()
        .variant("icon_sm")
        .item(
            MenuItem::new("link")
                .text("Edit")
                .href("/e")
                .icon("pencil-line"),
        )
        .item(MenuItem::new("divider"))
        .item(
            MenuItem::new("button")
                .text("Delete")
                .href("/d")
                .method("delete")
                .icon("trash-2"),
        )
        .render();
    assert_golden("menu_icon", &icon);

    let button = Menu::new()
        .variant("button")
        .placement("bottom-start")
        .max_width("20rem")
        .no_padding()
        .button(Trigger::Button(
            Button::new().text("Open").variant("outline"),
        ))
        .item(MenuItem::new("link").text("Edit").href("/e"))
        .render();
    assert_golden("menu_button", &button);
}

// ---- popover_test.rb

#[test]
fn renders_the_custom_content_inside_the_panel() {
    let html = Popover::new()
        .variant("button")
        .testid("p")
        .button(Trigger::Button(Button::new().text("Open")))
        .custom_content(Html::text("Panel body"))
        .render();

    assert_selector(&html, "[data-controller='DS--popover']");
    assert_selector_text(&html, "[data-ds--popover-target='content']", "Panel body");
    assert_no_selector(&html, "[data-ds--popover-target='frame']");
    assert_no_selector(&html, "[data-ds--popover-frame-src-value]");
    assert_golden("popover_button", &html);
}

#[test]
fn a_lazy_frame_panel_ships_an_empty_slot_and_the_frame_details_for_the_controller() {
    let html = Popover::new()
        .variant("button")
        .lazy_frame("tag_dropdown", "/tag/dropdown?entry_id=1")
        .button(Trigger::Button(Button::new().text("Open")))
        .render();

    assert_selector(
        &html,
        "[data-controller='DS--popover'][data-ds--popover-frame-id-value='tag_dropdown'][data-ds--popover-frame-src-value='/tag/dropdown?entry_id=1']",
    );
    assert_selector(&html, "[data-ds--popover-target='frame']");
    assert_no_selector(&html, "turbo-frame");
}

#[test]
fn icon_popover_with_a_lazy_frame_renders_like_sure() {
    let html = Popover::new()
        .aria_label("More")
        .lazy_frame("tag_dropdown", "/tag/dropdown?entry_id=1")
        .no_padding()
        .max_width("300px")
        .header(Html::text("Head"))
        .render();
    assert_golden("popover_icon_lazy", &html);
}

#[test]
#[should_panic(expected = "frame_id and frame_src")]
fn frame_id_without_src_is_refused() {
    let _ = Popover::new().frame_id("tag_dropdown").render();
}

#[test]
#[should_panic(expected = "frame_id and frame_src")]
fn frame_src_without_id_is_refused() {
    let _ = Popover::new().frame_src("/tag/dropdown").render();
}

// ---- dialog_test.rb

fn in_frame<R>(frame: &str, f: impl FnOnce() -> R) -> R {
    sync_scope(
        RenderContext {
            csrf_token: None,
            turbo_frame_request_id: Some(frame.into()),
        },
        f,
    )
}

#[test]
fn a_drawer_fetched_into_its_frame_is_left_out_of_turbos_page_cache() {
    let html = in_frame("drawer", || {
        Dialog::new().frame("drawer").responsive().render()
    });

    assert_selector(&html, "turbo-frame#drawer > dialog[data-turbo-temporary]");
}

#[test]
fn a_drawer_fetched_into_a_frame_of_its_own_is_left_out_of_turbos_page_cache() {
    let html = in_frame("bulk_transaction_edit_drawer", || {
        Dialog::new()
            .variant("drawer")
            .frame("bulk_transaction_edit_drawer")
            .render()
    });

    assert_selector(
        &html,
        "turbo-frame#bulk_transaction_edit_drawer > dialog[data-turbo-temporary]",
    );
}

#[test]
fn a_drawer_rendered_as_the_page_stays_in_the_cache() {
    let html = Dialog::new().frame("drawer").responsive().render();

    assert_selector(&html, "turbo-frame#drawer > dialog");
    assert_no_selector(&html, "dialog[data-turbo-temporary]");
}

#[test]
fn a_responsive_dialogs_close_button_shows_at_every_width() {
    let dialog = Dialog::new().frame("drawer").responsive();
    let html = Html(format!(
        "{}",
        dialog
            .clone()
            .header(
                DialogHeader::new()
                    .custom_header()
                    .content(dialog.close_button())
            )
            .render()
    ));

    let classes = classes(&html, "button[data-action='DS--dialog#close']");
    assert!(
        !classes.iter().any(|c| c == "hidden"),
        "classes: {classes:?}"
    );
}

#[test]
fn a_modal_fetched_into_the_modal_frame_is_left_out_of_turbos_page_cache() {
    let html = in_frame("modal", || Dialog::new().render());

    assert_selector(&html, "turbo-frame#modal > dialog[data-turbo-temporary]");
}

#[test]
fn a_modal_rendered_as_the_page_stays_in_the_cache() {
    assert_golden("dialog_turbo_temporary", &Dialog::new().render());
}

#[test]
fn dialogs_render_like_sure() {
    let modal = Dialog::new()
        .width("lg")
        .content_class("x")
        .header(DialogHeader::new().title("Edit").subtitle("Sub"))
        .body(Html::text("Body"))
        .action(Button::new().text("Save").variant("primary"), false)
        .action(Button::new().text("Cancel").variant("secondary"), true)
        .render();
    assert_golden("dialog_modal_full", &modal);

    let drawer = Dialog::new()
        .frame("drawer")
        .responsive()
        .variant("drawer")
        .scrollable(false)
        .disable_click_outside(true)
        .auto_open(false)
        .reload_on_close(true)
        .heading_level(3)
        .header(DialogHeader::new().title("Edit"))
        .body(Html::text("Body"))
        .render();
    assert_golden("dialog_drawer_responsive", &drawer);

    assert_golden(
        "dialog_disable_frame",
        &Dialog::new().disable_frame().render(),
    );
}

// ---- select_test.rb

fn category(parent_id: Option<&str>) -> SelectObject {
    SelectObject {
        parent_id: parent_id.map(str::to_string),
        ..Default::default()
    }
}

fn account_item() -> SelectItem {
    SelectItem::new("acct-1", "Checking")
}

#[test]
fn child_is_true_for_an_item_whose_object_has_a_present_parent_id() {
    let select = Select::new(
        None,
        "category_id",
        vec![SelectItem::new(1, "Subcategory").with_object(category(Some("p1")))],
    );

    assert!(select.is_child(&select.items()[0]));
}

#[test]
fn child_is_false_for_an_item_whose_object_has_no_parent_id() {
    let select = Select::new(
        None,
        "category_id",
        vec![SelectItem::new(1, "Food").with_object(category(None))],
    );

    assert!(!select.is_child(&select.items()[0]));
}

#[test]
fn child_is_false_for_objects_that_dont_respond_to_parent_id() {
    let select = Select::new(None, "merchant_id", vec![SelectItem::new(1, "Netflix")]);

    assert!(!select.is_child(&select.items()[0]));
}

#[test]
fn child_is_false_for_the_include_blank_placeholder_item() {
    let select = Select::new(
        None,
        "category_id",
        vec![SelectItem::new(1, "Subcategory").with_object(category(Some("p1")))],
    )
    .include_blank("Uncategorized");

    let blank = &select.items()[0];
    assert!(blank.object.is_none());
    assert!(!select.is_child(blank));
}

fn logo_object(url: Option<&str>) -> SelectObject {
    SelectObject {
        logo_url: url.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn the_logo_variant_shows_the_selected_items_logo_on_the_closed_trigger() {
    let item = account_item().with_object(logo_object(Some(
        "https://cdn.brandfetch.io/example-bank.com/icon/fallback/lettermark/theme/dark/h/40/w/40?c=test-client",
    )));
    let html = Select::new(Some("transfer_match"), "account_id", vec![item])
        .variant("logo")
        .selected("acct-1")
        .render();

    assert_selector(
        &html,
        "button[data-select-target=button] [data-select-logo] img[src*='example-bank.com']",
    );
    assert_selector_text(&html, "button[data-select-target=button]", "Checking");
}

#[test]
fn the_logo_variant_falls_back_to_a_lettermark_on_the_closed_trigger() {
    let html = Select::new(Some("transfer_match"), "account_id", vec![account_item()])
        .variant("logo")
        .selected("acct-1")
        .render();

    assert_selector(
        &html,
        "button[data-select-target=button] [data-select-logo]",
    );
    assert_no_selector(&html, "button[data-select-target=button] img");
}

#[test]
fn the_simple_variant_keeps_a_plain_text_trigger() {
    let html = Select::new(Some("transfer_match"), "account_id", vec![account_item()])
        .variant("simple")
        .selected("acct-1")
        .render();

    assert_no_selector(
        &html,
        "button[data-select-target=button] [data-select-logo]",
    );
    assert_selector_text(&html, "button[data-select-target=button]", "Checking");
}

#[test]
fn a_disabled_select_shows_its_value_without_a_submitted_field() {
    let html = Select::new(Some("transfer_match"), "account_id", vec![account_item()])
        .variant("logo")
        .selected("acct-1")
        .disabled()
        .render();

    assert_selector(
        &html,
        "button[data-select-target=button][disabled] [data-select-logo]",
    );
    assert_no_selector(
        &html,
        "input[type=hidden][name='transfer_match[account_id]']",
    );
}

#[test]
fn falls_back_to_the_placeholder_not_the_include_blank_items_own_label_when_nothing_is_selected() {
    let html = Select::new(
        Some("category"),
        "parent_id",
        vec![SelectItem::new(1, "Groceries")],
    )
    .placeholder("Select a Category")
    .include_blank("(none)")
    .render();

    assert_selector_text(&html, "button#parent_id_trigger", "Select a Category");
    assert!(!text_of(&html, "button#parent_id_trigger").contains("(none)"));
    assert_golden("select_placeholder_blank", &html);
}

fn text_of(html: &Html, selector: &str) -> String {
    let dom = dom(html);
    let sel = scraper::Selector::parse(selector).unwrap();
    dom.select(&sel)
        .map(|e| e.text().collect::<String>())
        .collect()
}

#[test]
fn shows_the_selected_items_label_when_a_real_item_is_selected() {
    let html = Select::new(
        Some("category"),
        "parent_id",
        vec![SelectItem::new(1, "Groceries")],
    )
    .selected(1)
    .placeholder("Select a Category")
    .include_blank("(none)")
    .render();

    assert_selector_text(&html, "button#parent_id_trigger", "Groceries");
}

#[test]
fn selects_render_like_sure() {
    let searchable = Select::new(
        Some("category"),
        "parent_id",
        vec![SelectItem::new(1, "Groceries"), SelectItem::new(2, "Rent")],
    )
    .selected(1)
    .searchable()
    .label("Parent")
    .container_class("w-full")
    .menu_placement("up")
    .render();
    assert_golden("select_selected_searchable", &searchable);

    let disabled = Select::new(
        Some("category"),
        "account_id",
        vec![SelectItem::new(1, "Checking")],
    )
    .variant("logo")
    .selected(1)
    .disabled()
    .render();
    assert_golden("select_disabled_logo", &disabled);
}
