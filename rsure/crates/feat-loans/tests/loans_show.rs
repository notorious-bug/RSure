//! Port of the account-page tests of `test/controllers/loans_controller_test.rb` that the W8 port
//! left out (Sure's show page: the overview, schedule and chart). Each test names the Sure test it
//! follows. The two tests that stub `Loan::PayoffChart#payload` in Sure register a payload source of
//! their own for the chart card, which fails or counts its builds.

mod common;
mod web_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::StatusCode;
use chrono::{Months, NaiveDate};
use common::*;
use feat_loans::loan::Loan;
use feat_loans::store::write_loan;
use kernel::db::Db;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;
use web_support::*;

/// `n.years.ago.to_date`: `years` calendar years before today.
fn years_ago(years: u32) -> NaiveDate {
    today()
        .checked_sub_months(Months::new(12 * years))
        .expect("a valid date years before today")
}

/// `account_path(account)`.
fn account_path(account: Uuid) -> String {
    format!("/accounts/{account}")
}

/// The stored loan of `account`, as the database holds it now.
async fn stored_loan(db: &Db, account: Uuid) -> Loan {
    load_loan(db, dylan_family(), account).await
}

/// Writes the loan of `account` as the form would: the change is applied to the stored loan and the
/// whole loan row is written back.
async fn edit_loan(db: &Db, account: Uuid, change: impl FnOnce(&mut Loan)) {
    let mut loan = stored_loan(db, account).await;
    change(&mut loan);
    write_loan(db, loan.id, &loan, now())
        .await
        .expect("the loan is written");
}

/// `account.update!(balance: balance)`.
async fn set_balance(db: &Db, account: Uuid, balance: Decimal) {
    sqlx::query("UPDATE accounts SET balance = $1 WHERE id = $2")
        .bind(balance)
        .bind(account)
        .execute(db)
        .await
        .expect("the balance is set");
}

/// The cached balance of `account`.
async fn account_balance(db: &Db, account: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("the account has a balance")
}

/// `account.balances.create!(date:, balance:, currency:)` with the start cash columns Sure fills.
async fn create_balance(db: &Db, account: Uuid, date: NaiveDate, balance: Decimal) {
    insert_balance(db, account, date, balance, "USD").await;
}

/// The text of an element with its surrounding whitespace removed, as Ruby's `text.strip`.
fn stripped(element: scraper::ElementRef<'_>) -> String {
    element.text().collect::<String>().trim().to_string()
}

/// The elements matching `selector` in `html`.
fn select<'a>(document: &'a scraper::Html, selector: &str) -> Vec<scraper::ElementRef<'a>> {
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document.select(&selector).collect()
}

/// `css_select("h4").select { |h4| h4.text.strip == title }.size`: `assert_select "h4", text:, count:`.
fn h4_count(html: &str, title: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    select(&document, "h4")
        .into_iter()
        .filter(|h4| stripped(*h4) == title)
        .count()
}

/// `count` elements matching `selector` whose stripped text contains `needle`.
fn count_text(html: &str, selector: &str, needle: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    select(&document, selector)
        .into_iter()
        .filter(|element| stripped(*element).contains(needle))
        .count()
}

/// `css_select(selector).size` for the body.
fn count_selector(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    select(&document, selector).len()
}

/// `card_values(title)`: the figure under every summary card titled exactly `title`, in page order.
fn card_values(html: &str, title: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    select(&document, "h4")
        .into_iter()
        .filter(|h4| stripped(*h4) == title)
        .map(|h4| {
            let next = h4
                .next_siblings()
                .find_map(scraper::ElementRef::wrap)
                .expect("a card's figure follows its title");
            stripped(next)
        })
        .collect()
}

/// The summary card whose title is exactly `title` (`css_select("h4").find{..}&.parent`): the
/// title's parent element, as HTML.
fn card_html(html: &str, title: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    select(&document, "h4")
        .into_iter()
        .find(|h4| stripped(*h4) == title)
        .and_then(|h4| h4.parent())
        .and_then(scraper::ElementRef::wrap)
        .map(|card| card.html())
}

/// The first `p` of a card's HTML, stripped (`card.at_css("p").text.strip`).
fn card_figure(card: &str) -> String {
    let document = scraper::Html::parse_fragment(card);
    select(&document, "p")
        .into_iter()
        .next()
        .map(stripped)
        .expect("the card has a figure")
}

/// The text of a card's whole element, stripped (`card.text`).
fn card_text(card: &str) -> String {
    let document = scraper::Html::parse_fragment(card);
    select(&document, "*")
        .into_iter()
        .next()
        .map(stripped)
        .unwrap_or_default()
}

/// The HTML of the turbo frame `id` (`turbo-frame#id`), as its own fragment.
fn frame_html(html: &str, id: &str) -> String {
    let document = scraper::Html::parse_document(html);
    select(&document, &format!("turbo-frame#{id}"))
        .into_iter()
        .next()
        .map(|frame| frame.inner_html())
        .unwrap_or_default()
}

/// The `chart_payload` helper: the mounted loan chart's data, or None when nothing is mounted.
fn chart_payload(html: &str) -> Option<Value> {
    let document = scraper::Html::parse_document(html);
    select(&document, "[data-controller='loan-payoff-chart']")
        .into_iter()
        .next()
        .map(|node| {
            let data = node
                .value()
                .attr("data-loan-payoff-chart-data-value")
                .expect("the mount carries its payload");
            serde_json::from_str(data).expect("the payload is JSON")
        })
}

/// The payment cells of the Schedule tab's table: `css_select("table tbody td")`, stripped.
fn schedule_table_cells(html: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    select(&document, "table tbody td")
        .into_iter()
        .map(stripped)
        .collect()
}

/// `number_to_rounded(amount, precision: 2, delimiter: ",")`.
fn rounded_with_delimiter(amount: Decimal) -> String {
    let fixed = format!("{:.2}", amount.round_dp(2));
    let (whole, fraction) = fixed.split_once('.').expect("two decimal places");
    let (sign, digits) = match whole.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", whole),
    };
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped}.{fraction}")
}

/// `draw_down_loan_two_years_ago`: the loan's start two years back, with the opening valuation the
/// account form records for its balance.
async fn draw_down_loan_two_years_ago(db: &Db, account: Uuid) {
    let start_date = years_ago(2);
    edit_loan(db, account, |loan| loan.start_date = Some(start_date)).await;
    let balance = account_balance(db, account).await;
    add_entry(
        db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: start_date,
            balance,
        },
    )
    .await;
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview shows leverage and insurance once they are recorded"
#[tokio::test]
async fn the_overview_shows_leverage_and_insurance_once_they_are_recorded() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let response = app.get(&account_path(account)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        !html.contains("Leverage"),
        "nothing to compute a ratio from yet"
    );
    // The summary card's own title, not the word: the repayment breakdown below
    // the cards has an "Insurance" row of its own, which would satisfy a match
    // on the page body with the card deleted.
    assert_eq!(h4_count(&html, "Insurance"), 0, "and no premium recorded");

    edit_loan(&app.db, account, |loan| {
        loan.down_payment = Some(Decimal::from(100_000));
        loan.interest_rate = Some(Decimal::from(5));
        loan.term_months = Some(120);
        loan.rate_type = Some("fixed".to_string());
        loan.start_date = Some(years_ago(2));
        loan.insurance_rate = Some(dec("0.36"));
        loan.insurance_rate_type = Some("level_term".to_string());
    })
    .await;

    let response = app.get(&account_path(account)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;

    assert!(html.contains("Leverage"));
    assert!(
        html.contains("5.0x"),
        "500,000 borrowed against 100,000 put in"
    );
    assert!(html.contains("Moderate"), "and the band that ratio sits in");
    assert_eq!(
        h4_count(&html, "Insurance"),
        1,
        "the insurance summary card"
    );
    assert!(html.contains("Total Cost"));
    assert_eq!(
        count_selector(&html, "[data-controller='donut-chart']"),
        1,
        "the repayment ring"
    );
    // The amount borrowed is money like the ratio beside it, so Privacy Mode
    // must blur it too.
    assert_eq!(
        count_text(
            &html,
            "[data-controller='donut-chart'] p.privacy-sensitive",
            "of $500,000"
        ),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview's total cost agrees with the schedule's and names the premium it adds"
#[tokio::test]
async fn the_overview_s_total_cost_agrees_with_the_schedule_s_and_names_the_premium_it_adds() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.interest_rate = Some(Decimal::from(5));
        loan.term_months = Some(120);
        loan.rate_type = Some("fixed".to_string());
        loan.start_date = Some(years_ago(2));
    })
    .await;

    let html = body(app.get(&account_path(account)).await).await;
    let uninsured = card_values(&html, "Total Cost");
    assert_eq!(
        uninsured.len(),
        2,
        "precondition: the Overview and Schedule tabs each render the card"
    );
    assert_eq!(
        uninsured
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        1,
        "with no premium the two figures are the same figure"
    );

    edit_loan(&app.db, account, |loan| {
        loan.insurance_rate = Some(dec("0.36"));
        loan.insurance_rate_type = Some("level_term".to_string());
    })
    .await;
    let loan = stored_loan(&app.db, account).await;

    let html = body(app.get(&account_path(account)).await).await;
    assert_eq!(
        card_values(&html, "Total Cost"),
        uninsured[..1].to_vec(),
        "one card still calls itself Total Cost, and it has not moved"
    );
    let schedule = loan
        .amortization_schedule()
        .expect("the loan has a schedule");
    assert_eq!(
        card_values(&html, "Total Cost incl. Insurance"),
        vec![(schedule.total_paid() + loan.total_insurance()).format()],
        "the Overview names the premium it adds, and adds it to the Schedule's figure"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a recorded insurance rate shows even when no premium can be projected"
#[tokio::test]
async fn a_recorded_insurance_rate_shows_even_when_no_premium_can_be_projected() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.term_months = None;
        loan.insurance_rate = Some(dec("0.36"));
        loan.insurance_rate_type = Some("level_term".to_string());
    })
    .await;
    assert!(
        stored_loan(&app.db, account).await.insurance().is_none(),
        "precondition: nothing to project against"
    );

    let response = app.get(&account_path(account)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(card_values(&html, "Insurance"), vec!["0.36% a year"]);
}

/// Sure: test/controllers/loans_controller_test.rb: "a negative opening balance shows no leverage card rather than a missing translation"
#[tokio::test]
async fn a_negative_opening_balance_shows_no_leverage_card_rather_than_a_missing_translation() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.down_payment = Some(Decimal::from(100_000));
    })
    .await;
    add_entry(
        &app.db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: years_ago(2),
            balance: Decimal::from(-500_000),
        },
    )
    .await;
    assert!(
        stored_loan(&app.db, account)
            .await
            .original_balance()
            .expect("the loan has an original balance")
            .amount()
            < Decimal::ZERO,
        "precondition: the opening balance is negative"
    );

    let response = app.get(&account_path(account)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(!html.contains("translation missing: en.loans"));
    assert_eq!(h4_count(&html, "Leverage"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "renders the amortization schedule tab for a fixed rate loan"
#[tokio::test]
async fn renders_the_amortization_schedule_tab_for_a_fixed_rate_loan() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count_selector(&html, "table tbody tr"),
        stored_loan(&app.db, account)
            .await
            .term_months
            .expect("the fixture has a term") as usize
    );
    assert!(html.contains("Total Interest"));
}

/// Sure: test/controllers/loans_controller_test.rb: "hides the schedule tab when the loan cannot be amortized"
#[tokio::test]
async fn hides_the_schedule_tab_when_the_loan_cannot_be_amortized() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some(String::new())
    })
    .await;

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count_selector(&html, "table tbody tr"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the schedule tab reflects a recorded rate change"
#[tokio::test]
async fn the_schedule_tab_reflects_a_recorded_rate_change() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.interest_rate = Some(Decimal::from(6));
        loan.term_months = Some(24);
    })
    .await;

    let flat_payments = schedule_table_cells(
        &body(
            app.get(&format!("{}?tab=schedule", account_path(account)))
                .await,
        )
        .await,
    );

    // A year into the 24-month term, whatever today is. The fixture loan has no
    // start_date, so its origination moves with the clock; a fixed date would
    // fall before the first payment once the calendar passed it, and the
    // schedule would stop re-amortising.
    let change_date = stored_loan(&app.db, account)
        .await
        .origination_date()
        .expect("the loan has an origination date")
        .checked_add_months(Months::new(12))
        .expect("a valid date a year on");
    let mut schedule = serde_json::Map::new();
    schedule.insert(change_date.to_string(), json!("18.0"));
    edit_loan(&app.db, account, |loan| {
        loan.variable_rate_schedule = Value::Object(schedule.clone());
    })
    .await;

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    // The schedule's own cells, not the whole body: the chart card above the
    // tabs moves for the same change.
    let changed = schedule_table_cells(&html);
    assert_eq!(flat_payments.len(), changed.len());
    assert_ne!(
        flat_payments, changed,
        "recording a rate change must change the payments the schedule tab renders"
    );
    // A substring free of characters ERB escapes -- the full string contains an
    // apostrophe and renders as &#39;.
    assert!(
        html.contains("re-amortises at each recorded change"),
        "re-amortises at each recorded change"
    );
    assert!(
        html.contains(&ui::i18n::t("loans.tabs.schedule.opening_payment")),
        "a re-amortising schedule must not label its first payment as THE monthly payment"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the account page mounts the loan balance chart with its three series"
#[tokio::test]
async fn the_account_page_mounts_the_loan_balance_chart_with_its_three_series() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    // All three lines need somewhere to be: a period that reaches past today
    // for the forecasts, and a recorded history for the actual line. The
    // earlier intersection assertion here passed with `visible` empty.
    let origination = years_ago(1);
    edit_loan(&app.db, account, |loan| loan.start_date = Some(origination)).await;
    create_balance(&app.db, account, origination, Decimal::from(500_000)).await;
    create_balance(&app.db, account, today(), Decimal::from(490_000)).await;

    let response = app
        .get(&format!("{}?period=all_time", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let payload = chart_payload(&html).expect("the chart payload is mounted");
    assert!(payload["scheduled"].as_array().expect("a series").len() > 1);
    assert!(payload["projected"].as_array().expect("a series").len() > 1);
    let mut visible: Vec<&str> = payload["visible"]
        .as_array()
        .expect("the visible series")
        .iter()
        .map(|series| series.as_str().expect("a series name"))
        .collect();
    visible.sort_unstable();
    assert_eq!(visible, ["actual", "projected", "scheduled"]);
    let frame = format!("chart_details_account_{account}");
    assert_eq!(
        count_in_frame(&html, &frame, "[data-controller='loan-payoff-chart']"),
        1
    );
    // Owner review of #3474: the chart card carries no data table; the Schedule
    // tab has the figures.
    assert_eq!(count_in_frame(&html, &frame, "table"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the schedule tab renders its table without a chart of its own"
#[tokio::test]
async fn the_schedule_tab_renders_its_table_without_a_chart_of_its_own() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count_selector(&html, "[data-controller='loan-payoff-chart']"),
        1,
        "one chart on the page, in the chart card"
    );
    assert_eq!(
        count_selector(&html, "table"),
        1,
        "the Schedule tab's table is the only one: the chart has no data table"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a loan with no schedule renders the page without a loan chart"
#[tokio::test]
async fn a_loan_with_no_schedule_renders_the_page_without_a_loan_chart() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some(String::new())
    })
    .await;

    let response = app.get(&account_path(account)).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(chart_payload(&html).is_none());
    assert_eq!(
        count_selector(&html, "[data-controller='time-series-chart']"),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview tab shows the rate in force, not the origination rate"
#[tokio::test]
async fn the_overview_tab_shows_the_rate_in_force_not_the_origination_rate() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    // Drawn down two years ago, so the change a month ago re-sizes a repayment
    // the loan was already making rather than setting its first one.
    let change_date = today()
        .checked_sub_months(Months::new(1))
        .expect("a valid date a month back");
    let mut schedule = serde_json::Map::new();
    schedule.insert(change_date.to_string(), json!("7.25"));
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.interest_rate = Some(Decimal::from(6));
        loan.start_date = Some(years_ago(2));
        loan.variable_rate_schedule = Value::Object(schedule.clone());
    })
    .await;

    let response = app
        .get(&format!("{}?tab=overview", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        h4_count(&html, &ui::i18n::t("loans.tabs.overview.interest_rate")) >= 1,
        "the overview has an interest rate card"
    );
    assert!(
        html.contains("7.250%"),
        "the recorded change is the rate in force"
    );
    assert!(
        !html.contains("6.000%"),
        "the origination rate is not what the loan is charging"
    );

    // Owner review of #3474: the repayment card quotes the scheduled repayment
    // in force today -- the next payment on or after it, sized at the rates
    // recorded so far -- rather than N/A.
    let loan = stored_loan(&app.db, account).await;
    let schedule = loan
        .amortization_schedule()
        .expect("the loan has a schedule");
    let in_force = schedule
        .payments()
        .iter()
        .find(|payment| payment.date >= today())
        .expect("a payment on or after today")
        .payment;
    assert_ne!(
        schedule.periodic_payment(),
        in_force,
        "the fixture must re-amortise before today, or this cannot tell today's repayment from the opening one"
    );
    // Scoped to the card: the Schedule tab's table on the same page lists every
    // payment, so the figure turns up in the body whether or not the card has it.
    let card = card_html(&html, &ui::i18n::t("loans.tabs.overview.monthly_payment"))
        .expect("the overview has a monthly payment card");
    assert!(
        card_figure(&card).contains(&rounded_with_delimiter(in_force.amount())),
        "the card quotes the repayment in force today"
    );
    assert!(!card_text(&card).contains(&ui::i18n::t("loans.tabs.overview.not_applicable")),);
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview tab of a fixed loan still shows its rate and monthly payment"
#[tokio::test]
async fn the_overview_tab_of_a_fixed_loan_still_shows_its_rate_and_monthly_payment() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("fixed".to_string());
        loan.interest_rate = Some(Decimal::from(6));
        loan.term_months = Some(360);
    })
    .await;

    let response = app
        .get(&format!("{}?tab=overview", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("6.000%"));
    // 500,000 at 6% over 360 months, the fixture loan's contracted repayment.
    assert!(html.contains("2,997.75"));
}

/// Sure: test/controllers/loans_controller_test.rb: "a chart_details frame request carries the mount and both cards inside the frame"
#[tokio::test]
async fn a_chart_details_frame_request_carries_the_mount_and_both_cards_inside_the_frame() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let frame_id = format!("chart_details_account_{account}");

    let response = app
        .get_with(
            &format!("{}?period=all_time", account_path(account)),
            &[("Turbo-Frame", frame_id.as_str())],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let frame = frame_html(&html, &frame_id);
    assert_eq!(
        count_selector(&frame, "[data-controller='loan-payoff-chart']"),
        1
    );
    assert_eq!(
        h4_count(
            &frame,
            &ui::i18n::t("UI.account.chart.loan.projected_payoff")
        ),
        1
    );
    assert_eq!(
        h4_count(&frame, &ui::i18n::t("UI.account.chart.loan.interest_saved")),
        1
    );
}

/// A payload source that never builds: the failure Sure's test injects with `stubs(:payload).raises`.
struct FailingPayloads;

impl feat_loans::web::chart::PayloadSource for FailingPayloads {
    fn payload<'a>(
        &'a self,
        _chart: &'a feat_loans::engine::payoff_chart::PayoffChart<'_>,
        _db: &'a Db,
    ) -> feat_loans::web::chart::PayloadFuture<'a> {
        Box::pin(async {
            Err(
                feat_loans::engine::payoff_chart::PayoffChartError::Projection(
                    feat_loans::engine::amortization_math::ArgumentError("boom".to_string()),
                ),
            )
        })
    }
}

/// A payload source that counts its builds, where Sure's test says `expects(:payload).never`.
#[derive(Default)]
struct CountingPayloads {
    builds: AtomicUsize,
}

impl feat_loans::web::chart::PayloadSource for CountingPayloads {
    fn payload<'a>(
        &'a self,
        chart: &'a feat_loans::engine::payoff_chart::PayoffChart<'_>,
        db: &'a Db,
    ) -> feat_loans::web::chart::PayloadFuture<'a> {
        self.builds.fetch_add(1, Ordering::SeqCst);
        Box::pin(chart.payload(db))
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "a chart payload that raises degrades to the time-series chart instead of a 500"
#[tokio::test]
async fn a_chart_payload_that_raises_degrades_to_the_time_series_chart_instead_of_a_500() {
    let app = SignedIn::account_page_with_payloads(Arc::new(FailingPayloads)).await;
    let account = loan_account();

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count_selector(&html, "[data-controller='time-series-chart']"),
        1
    );
    assert_eq!(
        count_selector(&html, "[data-controller='loan-payoff-chart']"),
        0
    );
    assert!(
        html.contains("Total Interest"),
        "the Schedule tab still renders"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a frame request outside the chart card does not build the chart payload"
#[tokio::test]
async fn a_frame_request_outside_the_chart_card_does_not_build_the_chart_payload() {
    let payloads = Arc::new(CountingPayloads::default());
    let app = SignedIn::account_page_with_payloads(payloads.clone()).await;
    let account = loan_account();
    let frame_id = format!("entries_account_{account}");

    let response = app
        .get_with(
            &format!("{}?page=2", account_path(account)),
            &[("Turbo-Frame", frame_id.as_str())],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(payloads.builds.load(Ordering::SeqCst), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the account's container frame request still builds the chart payload"
#[tokio::test]
async fn the_account_s_container_frame_request_still_builds_the_chart_payload() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let frame_id = format!("container_account_{account}");
    let response = app
        .get_with(
            &format!("{}?period=all_time", account_path(account)),
            &[("Turbo-Frame", frame_id.as_str())],
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count_selector(&html, "[data-controller='loan-payoff-chart']"),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview tab names the original and remaining loan amounts"
#[tokio::test]
async fn the_overview_tab_names_the_original_and_remaining_loan_amounts() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let response = app
        .get(&format!("{}?tab=overview", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(h4_count(&html, "Original Loan Amount"), 1);
    assert_eq!(h4_count(&html, "Remaining Loan Amount"), 1);
    assert_eq!(count_text_h4(&html, "Principal"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the overview tab shows the original payoff date and the schedule tab does not"
#[tokio::test]
async fn the_overview_tab_shows_the_original_payoff_date_and_the_schedule_tab_does_not() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let payoff_date = stored_loan(&app.db, account)
        .await
        .amortization_schedule()
        .and_then(|schedule| schedule.payoff_date());
    assert!(
        payoff_date.is_some(),
        "the fixture loan must have a schedule, or there is no date to show"
    );
    let payoff_date = payoff_date.expect("checked above");

    let response = app
        .get(&format!("{}?tab=overview", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    // Both tabs render into the page, so the card is found by its title and
    // placed by the cards beside it.
    let card = card_html(&html, "Original Payoff Date")
        .expect("the overview has an original payoff date card");
    assert_eq!(
        kernel::i18n::l_date(payoff_date, "long"),
        card_figure(&card)
    );
    assert!(
        card_siblings_titles(&html, "Original Payoff Date")
            .contains(&"Original Loan Amount".to_string()),
        "the card sits among the Overview cards"
    );
    assert_eq!(h4_count(&html, "Payoff Date"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the schedule tab forecasts the payoff date from today's balance"
#[tokio::test]
async fn the_schedule_tab_forecasts_the_payoff_date_from_today_s_balance() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    draw_down_loan_two_years_ago(&app.db, account).await;
    let loan = stored_loan(&app.db, account).await;
    let schedule = loan
        .amortization_schedule()
        .expect("the loan has a schedule");
    let scheduled_today = schedule
        .payments()
        .iter()
        .rfind(|payment| payment.date <= today())
        .expect("the fixture loan must be part-way through its schedule")
        .clone();
    set_balance(
        &app.db,
        account,
        scheduled_today.ending_balance.amount() / Decimal::from(2),
    )
    .await;

    let forecast = stored_loan(&app.db, account)
        .await
        .payoff_projection(today(), None, "monthly")
        .expect("the projection builds")
        .payoff_date();
    assert!(
        forecast.is_some(),
        "a loan ahead of schedule has a forecast payoff date"
    );
    let forecast = forecast.expect("checked above");
    assert!(
        forecast
            < schedule
                .payoff_date()
                .expect("the schedule has a payoff date"),
        "the fixture must be ahead, or this cannot tell the forecast from the original date"
    );

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let card = card_html(&html, "Forecasted Payoff Date")
        .expect("the schedule tab has a forecasted payoff date card");
    assert_eq!(kernel::i18n::l_date(forecast, "long"), card_figure(&card));
    assert!(
        card_siblings_titles(&html, "Forecasted Payoff Date")
            .contains(&"Total Interest".to_string()),
        "the card sits among the Schedule cards"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the forecasted payoff date card says when the repayment no longer clears the loan"
#[tokio::test]
async fn the_forecasted_payoff_date_card_says_when_the_repayment_no_longer_clears_the_loan() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    draw_down_loan_two_years_ago(&app.db, account).await;
    let original = stored_loan(&app.db, account)
        .await
        .original_balance()
        .expect("the loan has an original balance")
        .amount();
    set_balance(&app.db, account, original * Decimal::from(10)).await;
    assert!(
        !stored_loan(&app.db, account)
            .await
            .payoff_projection(today(), None, "monthly")
            .expect("the projection builds")
            .converged(),
        "the fixture must be too far behind to clear, or this cannot reach the notice"
    );

    let response = app
        .get(&format!("{}?tab=schedule", account_path(account)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let card = card_html(&html, "Forecasted Payoff Date")
        .expect("the schedule tab has a forecasted payoff date card");
    assert_eq!(card_figure(&card), "Not paid off on the current repayment");
}

/// The h4 titles that are the siblings of the card titled `title` (`card.parent.css("h4")`).
fn card_siblings_titles(html: &str, title: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    select(&document, "h4")
        .into_iter()
        .find(|h4| stripped(*h4) == title)
        .and_then(|h4| h4.parent())
        .and_then(|card| card.parent())
        .and_then(scraper::ElementRef::wrap)
        .map(|grid| select_in(grid, "h4").into_iter().map(stripped).collect())
        .unwrap_or_default()
}

fn select_in<'a>(element: scraper::ElementRef<'a>, selector: &str) -> Vec<scraper::ElementRef<'a>> {
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    element.select(&selector).collect()
}

/// `h4` titles whose text contains `needle`.
fn count_text_h4(html: &str, needle: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    select(&document, "h4")
        .into_iter()
        .filter(|h4| stripped(*h4).contains(needle))
        .count()
}

/// `css_select("turbo-frame##{id} #{selector}").size` over the frame's own markup.
fn count_in_frame(html: &str, frame_id: &str, selector: &str) -> usize {
    count_selector(&frame_html(html, frame_id), selector)
}
