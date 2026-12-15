//! Port of the ordering rules in Sure's test/models/portfolio/section_registry_test.rb.
//!
//! The built-in holdings and accounts sections are built from an `InvestmentStatement`, which this
//! crate does not port yet, so these tests stand the two built-in keys in with plain sections. The
//! tests that read a statement's rows or preloads are not ported here (see the worker report).

use feat_investments::investment::portfolio_sections::{Section, SectionRegistry};

fn section(key: &str) -> Section<()> {
    Section {
        key: key.to_string(),
        title: format!("portfolios.sections.{key}"),
        partial: format!("portfolios/{key}"),
        locals: (),
        visible: true,
        collapsible: true,
    }
}

fn built_in() -> Vec<Section<()>> {
    vec![section("holdings"), section("accounts")]
}

fn keys(registry: &SectionRegistry<()>) -> Vec<String> {
    registry.sections().into_iter().map(|s| s.key).collect()
}

fn saved(order: &[&str]) -> Vec<String> {
    order.iter().map(|k| k.to_string()).collect()
}

/// Sure: test/models/portfolio/section_registry_test.rb: "orders sections by the user's saved order, appending anything it omits"
#[test]
fn orders_sections_by_the_user_s_saved_order_appending_anything_it_omits() {
    let registry = SectionRegistry::new(built_in(), &saved(&["stub"]), vec![section("stub")]);

    assert_eq!(keys(&registry), vec!["stub", "holdings", "accounts"]);
}

/// Sure: test/models/portfolio/section_registry_test.rb: "a saved order that repeats a key renders that section once"
#[test]
fn a_saved_order_that_repeats_a_key_renders_that_section_once() {
    let registry = SectionRegistry::new(
        built_in(),
        &saved(&["stub", "accounts", "stub"]),
        vec![section("stub")],
    );

    assert_eq!(keys(&registry), vec!["stub", "accounts", "holdings"]);
}

/// Sure: test/models/portfolio/section_registry_test.rb: "ignores keys in the saved order that no longer exist"
#[test]
fn ignores_keys_in_the_saved_order_that_no_longer_exist() {
    let registry = SectionRegistry::new(built_in(), &saved(&["gone", "accounts"]), vec![]);

    assert_eq!(keys(&registry), vec!["accounts", "holdings"]);
}

/// Sure: test/models/portfolio/section_registry_test.rb: "appends extra sections after the built-ins"
#[test]
fn appends_extra_sections_after_the_built_ins() {
    let registry = SectionRegistry::new(built_in(), &[], vec![section("stub")]);

    assert_eq!(keys(&registry), vec!["holdings", "accounts", "stub"]);
}
