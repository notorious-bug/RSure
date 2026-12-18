//! Port of the loan cases of `test/components/UI/account/chart_test.rb`: the loan balance chart card.
//! Each test names the Sure test it follows. Not ported here:
//!
//! Not a loan case: "a non-loan account mounts the time-series chart and no loan chart".
//! Skipped (a Mocha expectation on `Account#balance_series`, with no seam in the Rust card): "the
//! card builds its balance series once per render".

mod common;
mod web_support;

use common::*;
use feat_loans::engine::payoff_chart::{PayoffChart, PayoffChartPayload};
use feat_loans::web::chart::body as card_body;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;
use web_support::*;

/// `Loan::PayoffChart.new(loan_account.loan, as_of: Date.current).payload` for the account.
async fn loan_payload(db: &Db, account: Uuid) -> PayoffChartPayload {
    let loan = load_loan(db, dylan_family(), account).await;
    PayoffChart::new(&loan, today(), "en")
        .payload(db)
        .await
        .expect("the payload builds")
        .expect("the loan fixture must have a schedule, or this test asserts nothing")
}

/// The stripped text of every element matching `selector`.
fn texts_of(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_fragment(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .map(|element| element.text().collect::<String>().trim().to_string())
        .collect()
}

/// `I18n.t(key, **args)`.
fn i18n(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t_with(key, args)
}

/// `"ul[aria-label='#{I18n.t("UI.account.chart.loan.legend")}'] li"`.
fn legend_selector() -> String {
    format!(
        "ul[aria-label='{}'] li",
        i18n("UI.account.chart.loan.legend", &[])
    )
}

/// The legend's entries.
fn legend_entries(html: &str) -> Vec<String> {
    texts_of(html, &legend_selector())
}

/// The `style` of the swatch in the legend entry whose text contains `label` (`find("span")[:style]`).
fn legend_swatch_style(html: &str, label: &str) -> String {
    let document = scraper::Html::parse_fragment(html);
    let items = scraper::Selector::parse(&legend_selector()).expect("valid selector");
    let spans = scraper::Selector::parse("span").expect("valid selector");
    document
        .select(&items)
        .find(|item| item.text().collect::<String>().contains(label))
        .and_then(|item| item.select(&spans).next())
        .and_then(|span| span.value().attr("style"))
        .unwrap_or_default()
        .to_string()
}

/// The loan's card on the account page, with its turbo frame.
async fn account_page_html(app: &SignedIn, account: Uuid, query: &str) -> String {
    let response = app.get(&format!("/accounts/{account}{query}")).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    body(response).await
}

/// Sure: test/components/UI/account/chart_test.rb: "a loan account with a chart payload mounts the loan balance chart and nothing else"
#[tokio::test]
async fn a_loan_account_with_a_chart_payload_mounts_the_loan_balance_chart_and_nothing_else() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let payload = loan_payload(&app.db, account).await;

    // The chart card alone: the Schedule tab on the same page has its own table.
    let page = account_page_html(&app, account, "").await;
    let html = chart_card_html(&page, account);

    assert_eq!(count(&html, "[data-controller='loan-payoff-chart']"), 1);
    assert_eq!(count(&html, "[data-controller='time-series-chart']"), 0);
    assert_eq!(count(&html, "table"), 0, "no table in the chart card");
    assert!(
        texts_of(&html, "p.sr-only").contains(&payload.aria_description),
        "the accessible description is the payload's"
    );
}

/// The account's chart card (`dom_id(account, :chart)`) as its own markup.
fn chart_card_html(page: &str, account: Uuid) -> String {
    let document = scraper::Html::parse_document(page);
    let selector =
        scraper::Selector::parse(&format!("#chart_account_{account}")).expect("valid selector");
    document
        .select(&selector)
        .next()
        .map(|card| card.html())
        .expect("the account page has its chart card")
}

/// Sure: test/components/UI/account/chart_test.rb: "a loan account's chart is titled remaining balance only when it has the loan chart"
#[tokio::test]
async fn a_loan_account_s_chart_is_titled_remaining_balance_only_when_it_has_the_loan_chart() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let page = account_page_html(&app, account, "").await;
    let html = chart_card_html(&page, account);
    assert!(
        texts_of(&html, "p")
            .iter()
            .any(|text| text == "Remaining balance"),
        "the card with a loan chart is titled Remaining balance"
    );

    edit_loan_rate_type(&app.db, account, "").await;
    let page = account_page_html(&app, account, "").await;
    let html = chart_card_html(&page, account);
    assert!(
        texts_of(&html, "p")
            .iter()
            .any(|text| text == "Remaining principal balance"),
        "a loan without a chart keeps the title every loan had"
    );
}

/// Sure: test/components/UI/account/chart_test.rb: "a loan without a chart payload falls back to the chart every account has"
#[tokio::test]
async fn a_loan_without_a_chart_payload_falls_back_to_the_chart_every_account_has() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan_rate_type(&app.db, account, "").await;

    let html = account_page_html(&app, account, "").await;

    assert_eq!(count(&html, "[data-controller='loan-payoff-chart']"), 0);
    assert_eq!(count(&html, "[data-controller='time-series-chart']"), 1);
}

/// Sure: test/components/UI/account/chart_test.rb: "the legend lists only the series the payload marks visible"
#[tokio::test]
async fn the_legend_lists_only_the_series_the_payload_marks_visible() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let mut payload = loan_payload(&app.db, account).await;
    payload.visible = vec!["actual", "scheduled"];

    let html = card_body(account, &payload).expect("the card body renders");

    // The two lines, and the two shares shaded under the scheduled one.
    assert_eq!(legend_entries(&html).len(), 4);
    assert!(
        legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.actual))
    );
    assert!(
        legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.scheduled))
    );
    assert!(
        !legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.projected)),
        "the projected line is not drawn, so it is not listed"
    );
    assert!(
        legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.interest_share))
    );
    assert!(
        legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.principal_share))
    );

    // Interest is told apart by its hatching as well as its colour.
    let interest = legend_swatch_style(&html, &payload.labels.interest_share);
    let principal = legend_swatch_style(&html, &payload.labels.principal_share);
    assert!(interest.contains("repeating-linear-gradient"));
    assert!(interest.contains("var(--color-warning)"));
    assert!(!principal.contains("repeating-linear-gradient"));
    assert!(principal.contains("var(--color-info)"));
}

/// Sure: test/components/UI/account/chart_test.rb: "the legend names the interest and principal shares only with the scheduled line"
#[tokio::test]
async fn the_legend_names_the_interest_and_principal_shares_only_with_the_scheduled_line() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let mut payload = loan_payload(&app.db, account).await;
    payload.visible = vec!["actual", "projected"];

    let html = card_body(account, &payload).expect("the card body renders");

    assert_eq!(legend_entries(&html).len(), 2);
    assert!(
        !legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.interest_share))
    );
    assert!(
        !legend_entries(&html)
            .iter()
            .any(|item| item.contains(&payload.labels.principal_share))
    );
}

/// Sure: test/components/UI/account/chart_test.rb: "a projection with no payoff date shows the not-converged notice in place of the cards"
#[tokio::test]
async fn a_projection_with_no_payoff_date_shows_the_not_converged_notice_in_place_of_the_cards() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let mut payload = loan_payload(&app.db, account).await;
    assert!(
        !payload.projected.is_empty(),
        "the fixture loan must project, or this asserts nothing"
    );
    payload.projected_payoff_date = None;
    payload.months_saved = None;
    payload.interest_saved = None;
    payload.balloon = Some(12_345.67);

    let html = card_body(account, &payload).expect("the card body renders");

    // The notice quotes the balloon, so the page says how far behind rather
    // than only that it is.
    let balloon = kernel::money::Money::new(Decimal::new(1_234_567, 2), "USD").format();
    assert!(
        texts_of(&html, "p")
            .iter()
            .any(|text| text.contains(&i18n(
                "UI.account.chart.loan.not_converged",
                &[("balloon", &balloon as &dyn std::fmt::Display)]
            ))),
        "the notice quotes the balloon"
    );
    // The card title; the accessible description also says "projected payoff",
    // and must, so the text alone would not tell the two apart.
    assert_eq!(count(&html, "h4"), 0, "no projected payoff card");
    assert_eq!(count(&html, "[data-controller='loan-payoff-chart']"), 1);
}

/// Sure: test/components/UI/account/chart_test.rb: "the projection cards state the basis of their comparison"
#[tokio::test]
async fn the_projection_cards_state_the_basis_of_their_comparison() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let payload = loan_payload(&app.db, account).await;
    assert!(
        payload.projected_payoff_date.is_some(),
        "the fixture loan must project a payoff, or this asserts nothing"
    );

    let html = card_body(account, &payload).expect("the card body renders");

    assert!(
        texts_of(&html, "p")
            .iter()
            .any(|text| text.contains(&i18n("UI.account.chart.loan.projection_basis", &[]))),
        "the basis is stated beside the figures it governs"
    );
}

/// Sure: test/components/UI/account/chart_test.rb: "a loan's period picker offers a subset of the shared periods"
#[tokio::test]
async fn a_loan_s_period_picker_offers_a_subset_of_the_shared_periods() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    // The fixture must have a schedule, or this test asserts nothing.
    loan_payload(&app.db, account).await;

    let html = account_page_html(&app, account, "?period=last_5_years").await;
    let card = chart_card_html(&html, account);
    for key in [
        "current_month",
        "last_90_days",
        "current_year",
        "last_365_days",
        "last_5_years",
        "last_10_years",
        "all_time",
    ] {
        // The label's own span: the link also holds the menu's check-mark slot.
        let label = kernel::period::Period::from_key(key, today())
            .expect("a shared period")
            .label_short();
        assert!(
            texts_of(&card, &format!("a[href*='period={key}'] span")).contains(&label),
            "the picker offers {key} as {label}"
        );
    }
    assert_eq!(count(&card, "a[href*='period=last_30_days']"), 0);
    assert!(
        texts_of(&card, "button")
            .iter()
            .any(|text| text.contains("5Y")),
        "the picker reads 5Y for the chosen period"
    );

    let html = account_page_html(&app, account, "?period=last_30_days").await;
    let card = chart_card_html(&html, account);
    assert!(
        texts_of(&card, "button")
            .iter()
            .any(|text| text.contains("All")),
        "a period the loan chart does not offer reads All"
    );
}

/// Sure: test/components/UI/account/chart_test.rb: "a loan's change line compares with the original loan amount"
#[tokio::test]
async fn a_loan_s_change_line_compares_with_the_original_loan_amount() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    // The fixture must have a schedule, or this test asserts nothing.
    loan_payload(&app.db, account).await;

    let html = account_page_html(&app, account, "?period=last_5_years").await;
    let card = chart_card_html(&html, account);

    kernel::i18n::ensure_loaded();
    let since_start = kernel::i18n::t("UI.account.chart.loan.since_start");
    assert!(
        text_of(&card).contains(&since_start),
        "the change line says since the start"
    );
    let period =
        kernel::period::Period::from_key("last_5_years", today()).expect("a shared period");
    assert!(
        !text_of(&card).contains(&period.comparison_label()),
        "the loan's change line is not measured over the window"
    );
}

/// All the text of an HTML fragment, as Capybara's `assert_text` reads it.
fn text_of(html: &str) -> String {
    scraper::Html::parse_fragment(html)
        .root_element()
        .text()
        .collect::<String>()
}

/// Sets the fixture loan's rate type (`loan.update!(rate_type:)`), leaving it without a schedule when blank.
async fn edit_loan_rate_type(db: &Db, account: Uuid, rate_type: &str) {
    let mut loan = load_loan(db, dylan_family(), account).await;
    loan.rate_type = Some(rate_type.to_string());
    feat_loans::store::write_loan(db, loan.id, &loan, now())
        .await
        .expect("the loan is written");
}
