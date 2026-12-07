//! The `app/views/shared/` partials, each compared with the HTML Sure renders for the same locals.

mod common;

use common::*;
use kernel::{money::Money, period::Trend};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use ui::{
    html::{Attrs, Html},
    partials::*,
    shared::ruler,
};

fn usd(amount: Decimal) -> Money {
    Money::new(amount, "USD")
}

#[test]
fn badge_maps_the_string_colour_to_a_tone() {
    assert_golden(
        "partial_badge_plain",
        &badge(Some("success"), false, "Active"),
    );
    assert_golden("partial_badge_pulse", &badge(Some("error"), true, "Failed"));
    assert_golden("partial_badge_none", &badge(None, false, "Meh"));
    assert_selector(
        &badge(Some("warning"), true, "x"),
        "span.animate-pulse.inline-flex",
    );
}

#[test]
fn color_avatar_and_badge_default_to_black_and_a_question_mark() {
    assert_golden(
        "partial_color_avatar",
        &color_avatar(Some("grocery"), "#ff0000"),
    );
    assert_golden("partial_color_avatar_default", &color_avatar(None, "#000"));
    assert_golden("partial_color_badge", &color_badge(Some("Food"), "#22c55e"));
    assert_golden("partial_color_badge_default", &color_badge(None, "#000"));
}

#[test]
fn progress_circle_draws_the_arc_for_the_clamped_progress() {
    assert_golden(
        "partial_progress_circle",
        &progress_circle(40.0, 7, 2, None),
    );
    assert_golden(
        "partial_progress_circle_opts",
        &progress_circle(140.0, 10, 3, Some("#f00")),
    );
}

#[test]
fn text_tooltip_escapes_its_text() {
    assert_golden("partial_text_tooltip", &text_tooltip("Hello <b>"));
}

#[test]
fn ruler_takes_optional_classes() {
    let both = Html(format!("{}{}", ruler(None), ruler(Some("mx-1"))));
    assert_golden("partial_ruler", &both);
}

#[test]
fn sparkline_hosts_the_time_series_chart() {
    assert_golden(
        "partial_sparkline",
        &sparkline("{\"values\":[1,2]}", "spark", 1),
    );
    assert_golden("partial_sparkline_stroke", &sparkline("[1,2]", "spark", 2));
}

#[test]
fn transaction_type_tabs_link_to_the_new_forms_for_the_account() {
    assert_golden(
        "partial_transaction_tabs",
        &transaction_type_tabs("income", None),
    );
    assert_golden(
        "partial_transaction_tabs_account",
        &transaction_type_tabs("transfer", Some("abc-1")),
    );
}

#[test]
fn exchange_rate_tabs_wrap_the_convert_and_calculate_panels() {
    let html = ExchangeRateTabs {
        controller_id: "transaction-form".into(),
        controller_key: "model".into(),
        help_text: "Help".into(),
        convert_tab_label: "Convert".into(),
        calculate_rate_tab_label: "Calc".into(),
        destination_amount_label: "Dest".into(),
        exchange_rate_label: "Rate".into(),
        convert_input: Html::raw("<input id='a'>"),
        destination_input: Html::raw("<input id='b'>"),
    }
    .render();
    assert_golden("partial_exchange_rate_tabs", &html);
}

#[test]
fn trends_render_change_and_figure() {
    let up = Trend::new(usd(dec!(120)), Some(usd(dec!(100))), None);
    let both = Html(format!(
        "{}{}",
        trend_change_money(&up, Some("vs last month")),
        trend_figure(&up, None, &Attrs::new())
    ));
    assert_golden("partial_trend_up", &both);

    let down = Trend::new(usd(dec!(80)), Some(usd(dec!(100))), None);
    let both = Html(format!(
        "{}{}",
        trend_change_money(&down, None),
        trend_figure(&down, Some("Excludes x"), &Attrs::new().data("a", "b"))
    ));
    assert_golden("partial_trend_down_note", &both);

    let flat = Trend::new(usd(dec!(100)), Some(usd(dec!(100))), None);
    let both = Html(format!(
        "{}{}",
        trend_change_money(&flat, Some("vs last month")),
        trend_figure(&flat, None, &Attrs::new())
    ));
    assert_golden("partial_trend_flat", &both);

    let number = Trend::new(dec!(5.5), Some(dec!(4)), None);
    assert_golden(
        "partial_trend_number",
        &trend_change_number(&number, Some("x")),
    );

    let infinite = Trend::new(usd(dec!(5)), Some(usd(dec!(0))), None);
    let both = Html(format!(
        "{}{}",
        trend_change_money(&infinite, None),
        trend_figure(&infinite, None, &Attrs::new())
    ));
    assert_golden("partial_trend_infinite", &both);
}

#[test]
fn form_errors_join_the_messages_into_a_sentence() {
    let html = form_errors(&["Name can't be blank".into(), "Amount is invalid".into()]);

    assert_selector_text(
        &html,
        "p.text-destructive",
        "Name can't be blank and Amount is invalid",
    );
    assert_selector(&html, "svg");
    assert_eq!(
        to_sentence(&["a".into(), "b".into(), "c".into()]),
        "a, b, and c"
    );
}
