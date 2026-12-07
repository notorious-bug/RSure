//! `DS::Alert`, `DS::Button` and `DS::Link`. Sure has no tests for Alert and Button; they are
//! compared with the HTML Sure's components render. `link_test.rb` is ported as is.

mod common;

use common::*;
use ui::{
    ds::{alert::Alert, button::Button, link::Link},
    html::Html,
};

#[test]
fn alert_renders_like_sure() {
    assert_golden(
        "alert_info_message",
        &Alert::new().message("Hi").variant("info").render(),
    );
    assert_golden(
        "alert_success_title_message",
        &Alert::new()
            .title("Saved")
            .message("All good")
            .variant("success")
            .live("polite")
            .render(),
    );
    assert_golden(
        "alert_warning_content",
        &Alert::new()
            .variant("warning")
            .live("assertive")
            .content(Html::raw("<b>Heads up</b>"))
            .render(),
    );
    assert_golden(
        "alert_destructive_title_content",
        &Alert::new()
            .title("Failed")
            .variant("destructive")
            .content(Html::raw("Details"))
            .render(),
    );
}

#[test]
fn button_renders_like_sure() {
    assert_golden("button_primary_text", &Button::new().text("Save").render());
    assert_golden(
        "button_icon_only",
        &Button::new()
            .variant("icon")
            .icon("plus")
            .size("sm")
            .render(),
    );
    assert_golden(
        "button_with_icon_right_secondary",
        &Button::new()
            .text("Next")
            .variant("secondary")
            .icon("arrow-right")
            .icon_right()
            .data("action", "x#y")
            .render(),
    );
    assert_golden(
        "button_href_delete",
        &Button::new()
            .text("Delete")
            .href("/things/1")
            .method("delete")
            .variant("destructive")
            .confirm("Sure?")
            .frame("modal")
            .render(),
    );
    assert_golden(
        "button_full_width_hidden",
        &Button::new()
            .text("Go")
            .variant("outline")
            .full_width()
            .class("hidden md:flex")
            .flag("disabled")
            .aria("label", "Go now")
            .render(),
    );
}

#[test]
fn link_renders_like_sure() {
    assert_golden(
        "link_default_blank",
        &Link::new()
            .href("https://example.com")
            .text("Docs")
            .variant("default")
            .attr("target", "_blank")
            .render(),
    );
    assert_golden(
        "link_post_frame",
        &Link::new()
            .href("/x")
            .text("Go")
            .variant("primary")
            .method("post")
            .frame("drawer")
            .icon("check")
            .render(),
    );
}

// The dashboard's desktop Customize link is icon-only and marked `hidden lg:inline-flex`.
#[test]
fn an_icon_only_link_marked_hidden_stays_hidden_below_its_breakpoint() {
    let html = Link::new()
        .href("/")
        .icon("layout-grid")
        .variant("outline")
        .class("hidden lg:inline-flex")
        .render();
    let classes = classes(&html, "a");
    assert!(classes.contains(&"hidden".to_string()));
    assert!(classes.contains(&"lg:inline-flex".to_string()));
    assert!(!classes.contains(&"inline-flex".to_string()));
    assert_golden(
        "link_icon_only_hidden",
        &Link::new()
            .href("/")
            .icon("layout-grid")
            .variant("outline")
            .class("hidden lg:inline-flex")
            .render(),
    );
}

#[test]
fn a_text_link_marked_hidden_keeps_its_alignment_and_gap_for_when_it_shows() {
    let html = Link::new()
        .href("/")
        .icon("plus")
        .text("New")
        .class("hidden md:inline-flex")
        .render();
    let classes = classes(&html, "a");
    assert!(classes.contains(&"items-center".to_string()));
    assert!(classes.contains(&"gap-1".to_string()));
    assert!(!classes.contains(&"inline-flex".to_string()));
    assert_golden(
        "link_text_hidden",
        &Link::new()
            .href("/")
            .icon("plus")
            .text("New")
            .class("hidden md:inline-flex")
            .render(),
    );
}

#[test]
fn an_icon_only_link_without_a_display_override_is_a_centred_inline_flex_box() {
    let html = Link::new().href("/").icon("plus").variant("icon").render();
    let classes = classes(&html, "a");
    for expected in ["inline-flex", "items-center", "justify-center"] {
        assert!(classes.contains(&expected.to_string()), "{expected}");
    }
    assert_golden("link_icon_variant", &html);
}
