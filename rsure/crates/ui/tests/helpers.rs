//! `ApplicationHelper` and `CustomConfirm`, ported from Sure's helper tests and compared with
//! what Sure's Ruby returns for the same arguments.

mod common;

use chrono::NaiveDate;
use common::*;
use kernel::{i18n, money::Money};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;
use ui::{
    helpers::*,
    html::Html,
    icons::{Icon, icon},
};

fn usd(amount: Decimal) -> Money {
    Money::new(amount, "USD")
}

fn eur(amount: Decimal) -> Money {
    Money::new(amount, "EUR")
}

#[test]
fn icon_normalizes_icon_names_to_lowercase() {
    assert_eq!(icon("Key"), icon("key"));
}

#[test]
fn icon_falls_back_when_lucide_icon_is_unknown() {
    assert_eq!(icon("not-a-real-icon"), icon("key"));
}

#[test]
fn icon_renders_like_sure() {
    let html = Html(format!(
        "{}{}{}",
        icon("plus"),
        Icon::new("Plus")
            .size("lg")
            .color("success")
            .class("x")
            .attrs(ui::html::Attrs::new().data("y", "z"))
            .render(),
        icon("nope-nope"),
    ));
    assert_golden("helper_icon_default", &html);
    assert_golden(
        "helper_icon_button",
        &Icon::new("plus")
            .as_button(true)
            .size("sm")
            .class("x")
            .render(),
    );
}

#[test]
fn disclosure_chevron_follows_its_own_details_element() {
    let chevron = ui::ds::disclosure::disclosure_chevron();
    let classes = classes(&chevron, "svg");

    assert!(classes.contains(&"[details[open]>summary_&]:rotate-90".to_string()));
    assert!(!classes.iter().any(|c| c.starts_with("group-open:")));
    assert_golden("helper_disclosure_chevron", &chevron);
}

#[test]
fn mask_last4_masks_all_but_the_last_4_characters() {
    assert_eq!(
        Some("•••7890".into()),
        mask_last4("account-number-1234567890")
    );
    assert_eq!(Some("•••2345".into()), mask_last4("12345"));
}

#[test]
fn mask_last4_returns_nil_for_blank_input() {
    assert_eq!(None, mask_last4(""));
    assert_eq!(None, mask_last4("  "));
}

#[test]
fn mask_last4_handles_values_shorter_than_4_characters() {
    assert_eq!(Some("•••12".into()), mask_last4("12"));
}

#[test]
fn totals_by_currency_formats_each_currency_on_its_own() {
    let a1 = usd(dec!(1));
    let a2 = usd(dec!(2));
    let a3 = eur(dec!(-7));

    assert_eq!("$3.00", totals_by_currency(&[a1, a2], " | ", false));
    assert_eq!(
        "$3.00 | -€7.00",
        totals_by_currency(&[a1, a2, a3], " | ", false)
    );
    assert_eq!("", totals_by_currency(&[], " | ", false));
    assert_eq!("$0.00", totals_by_currency(&[usd(dec!(0))], " | ", false));
    assert_eq!(
        "-$3.00 | €7.00",
        totals_by_currency(&[a1, a2, a3], " | ", true)
    );
}

#[test]
fn currency_picker_options_for_family_returns_enabled_family_currencies() {
    let enabled = ["USD".to_string()];
    assert_eq!(
        vec!["SGD", "USD"],
        currency_picker_options(Some("SGD"), Some(&enabled), &[])
    );
}

#[test]
fn currency_picker_options_for_family_keeps_selected_legacy_currency_visible() {
    let enabled = ["USD".to_string()];
    assert_eq!(
        vec!["SGD", "USD", "EUR"],
        currency_picker_options(Some("SGD"), Some(&enabled), &["EUR"])
    );
}

#[test]
fn currency_picker_options_without_a_family_offers_every_currency() {
    assert!(currency_picker_options(None, None, &[]).len() > 100);
}

#[test]
fn misc_helpers_match_sure() {
    i18n::ensure_loaded();
    let date = NaiveDate::from_ymd_opt(2025, 3, 7).unwrap();
    let parts = [
        mask_last4("account-number-1234567890").unwrap(),
        mask_last4("12").unwrap(),
        hex_with_alpha("#ff0000", 0.5),
        localized_ordinal(1),
        localized_ordinal(22),
        format_quantity(dec!(0.52), false),
        format_quantity(dec!(10.45), false),
        format_quantity(dec!(0.00000052), false),
        format_quantity(dec!(0.0005), false),
        format_quantity(Decimal::ZERO, false),
        format_quantity(dec!(12.5), true),
        format_date(date, "default", None),
        format_date(date, "long", None),
        format_date(date, "short", None),
        format_date(date, "default", Some("%d/%m/%Y")),
        format_money(Some(&usd(dec!(1234.5)))).unwrap(),
        format_money(None).unwrap_or_else(|| "nil".into()),
        currency_label("EUR"),
    ];
    assert_eq!(golden_text("helper_misc"), parts.join("|"));
}

fn confirm_json(case: &str) -> Vec<Value> {
    golden_text(case)
        .split('|')
        .map(|part| serde_json::from_str(part).unwrap())
        .collect()
}

#[test]
fn confirm_data_matches_sure() {
    i18n::ensure_loaded();
    let actual = [
        CustomConfirm::for_resource_deletion("rule", false),
        CustomConfirm::for_resource_deletion("Rock & Roll", true),
        CustomConfirm::new(),
        CustomConfirm::new().destructive(false),
    ]
    .map(|c| c.to_data_attribute());

    assert_eq!(confirm_json("helper_confirm"), actual.to_vec());
}

#[test]
fn passes_the_resource_name_through_as_text() {
    i18n::ensure_loaded();
    let body = |name: &str| {
        CustomConfirm::for_resource_deletion(name, false).to_data_attribute()["body"]
            .as_str()
            .unwrap()
            .to_string()
    };

    assert!(body("<img src=x onerror=alert(1)>").contains("<img src=x onerror=alert(1)>"));
    assert!(body("Rock & Roll").contains("rock & roll"));
}

#[test]
fn keeps_the_english_copy_the_hardcoded_strings_produced() {
    i18n::ensure_loaded();
    let data = CustomConfirm::for_resource_deletion("rule", false).to_data_attribute();

    assert_eq!("Delete Rule?", data["title"]);
    assert_eq!(
        "Are you sure you want to delete rule? This is not reversible.",
        data["body"]
    );
    assert_eq!("Delete Rule", data["confirmText"]);
}

#[test]
fn resource_deletion_copy_resolves_wherever_the_sibling_default_copy_lives() {
    i18n::ensure_loaded();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/shared/shared");
    let localized: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let locale = path.file_stem()?.to_str()?.to_string();
            i18n::has_key(&locale, "shared.custom_confirm.default_title").then_some(locale)
        })
        .collect();

    assert!(
        localized.len() > 1,
        "expected more than just English to define this block"
    );
    for locale in localized {
        let body = i18n::t_in_with(
            &locale,
            "shared.custom_confirm.resource_deletion_body",
            &[("resource", &"Wedding")],
        );
        assert!(
            body.contains("Wedding"),
            "{locale} dropped the %{{resource}} interpolation"
        );
        for key in ["resource_deletion_title", "resource_deletion_btn_text"] {
            let text = i18n::t_in_with(
                &locale,
                &format!("shared.custom_confirm.{key}"),
                &[("resource", &"x")],
            );
            assert!(!text.trim().is_empty());
        }
    }
}

#[test]
fn high_severity_picks_the_destructive_button_variant() {
    i18n::ensure_loaded();
    let variant = |high| {
        CustomConfirm::for_resource_deletion("rule", high).to_data_attribute()["variant"]
            .as_str()
            .unwrap()
            .to_string()
    };

    assert_eq!("destructive", variant(true));
    assert_eq!("outline-destructive", variant(false));
}
