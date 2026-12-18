//! Port of the Extra repayments cases of `test/controllers/loans_controller_test.rb`: the tab, its form,
//! the extra's cards, the revised schedule and the chart's extra line. Each test names the Sure test it
//! follows.
//!
//! The two tests that travel to 2026-10-16 in Sure render the tab through `render_partial`, whose
//! `today` argument is the page's one date. "the baseline and the extra projections are built once
//! each, on the page's one date" keeps its dating assertions; its Mocha count of `payoff_projection`
//! calls is not ported, because the account page's hooks (chart, tab, cards) each load the loan and
//! build their own projections.

mod common;
mod web_support;

use std::collections::BTreeMap;

use axum::http::StatusCode;
use chrono::{Months, NaiveDate};
use common::*;
use feat_loans::loan::Loan;
use feat_loans::store::{self, write_loan};
use feat_loans::web::tabs::extra_repayments::render_partial;
use kernel::db::Db;
use kernel::money::Money;
use rust_decimal::Decimal;
use serde_json::Value;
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

/// `get account_path(account, query)`: the page answers with success.
async fn show(app: &SignedIn, account: Uuid, query: &str) -> String {
    let response = app.get(&format!("{}{query}", account_path(account))).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the account page answers for {query}"
    );
    body(response).await
}

/// The loan of `account`, as the database holds it now.
async fn stored_loan(db: &Db, account: Uuid) -> Loan {
    load_loan(db, dylan_family(), account).await
}

/// Writes the loan of `account` as the form would.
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

/// `format_money(money)`.
fn format_money(money: Money) -> String {
    money.format()
}

/// `I18n.l(date, format: :long)`.
fn long_date(date: NaiveDate) -> String {
    kernel::i18n::l_date(date, "long")
}

/// `I18n.t(key, **args)`, with `count` selecting the plural form.
fn i18n(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t_with(key, args)
}

/// `I18n.t(key)`.
fn i18n_plain(key: &str) -> String {
    kernel::i18n::ensure_loaded();
    kernel::i18n::t(key)
}

/// The mounted loan chart's payload, read off its controller's data attribute.
fn chart_payload(html: &str) -> Option<Value> {
    let document = scraper::Html::parse_document(html);
    let selector =
        scraper::Selector::parse("[data-controller='loan-payoff-chart']").expect("valid selector");
    document.select(&selector).next().map(|node| {
        let data = node
            .value()
            .attr("data-loan-payoff-chart-data-value")
            .expect("the mount carries its payload");
        serde_json::from_str(data).expect("the payload is JSON")
    })
}

/// `chart_payload["visible"]`.
fn visible(html: &str) -> Vec<String> {
    chart_payload(html).expect("the loan chart is mounted")["visible"]
        .as_array()
        .expect("the visible series")
        .iter()
        .map(|series| series.as_str().expect("a series name").to_string())
        .collect()
}

/// `chart_payload["extra_payoff_date"]`, as the ISO date string the payload carries.
fn chart_extra_payoff_date(html: &str) -> Option<String> {
    chart_payload(html)
        .expect("the loan chart is mounted")
        .get("extra_payoff_date")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// `hash.except(*keys)`: the object without the keys.
fn except(value: &Value, keys: &[&str]) -> Value {
    let mut object = value.as_object().expect("a payload object").clone();
    for key in keys {
        object.remove(*key);
    }
    Value::Object(object)
}

/// Ruby's `text.split(/(?<=\.)\s+/)`: sentences split after a full stop and its whitespace.
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character.is_whitespace() && current.ends_with('.') {
            out.push(std::mem::take(&mut current));
            while chars.peek().is_some_and(|next| next.is_whitespace()) {
                chars.next();
            }
        } else {
            current.push(character);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Ruby's `left - right` for arrays: the items of `left` that `right` does not hold.
fn difference(left: &[String], right: &[String]) -> Vec<String> {
    left.iter()
        .filter(|item| !right.contains(item))
        .cloned()
        .collect()
}

/// The schedule tab's column headers, in order.
fn schedule_headers() -> Vec<String> {
    [
        "number",
        "date",
        "payment",
        "principal",
        "interest",
        "remaining_balance",
    ]
    .iter()
    .map(|key| i18n_plain(&format!("loans.tabs.schedule.{key}")))
    .collect()
}

/// Percent-decodes a query component (`%5B` and `+`), as Rack does.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[index], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                index += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                index += 1;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The query of every period link in the chart card's picker, as the decoded pairs of each link.
fn period_link_queries(html: &str, account: Uuid) -> Vec<Vec<(String, String)>> {
    let document = scraper::Html::parse_document(html);
    let selector =
        scraper::Selector::parse(&format!("#chart_account_{account} a[href*='period=']"))
            .expect("valid selector");
    document
        .select(&selector)
        .map(|link| {
            let href = link.value().attr("href").expect("a link has an href");
            let query = href.split_once('?').map(|(_, query)| query).unwrap_or("");
            query
                .split('&')
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (decode(key), decode(value))
                })
                .collect()
        })
        .collect()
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

/// Sure: test/controllers/loans_controller_test.rb: "the extra repayments tab shows for a loan that can be amortized, and not otherwise"
#[tokio::test]
async fn the_extra_repayments_tab_shows_for_a_loan_that_can_be_amortized_and_not_otherwise() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(&app, account, "").await;
    assert_eq!(
        count(&html, "button[role='tab'][data-id='extra_repayments']"),
        1
    );

    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some(String::new())
    })
    .await;
    let html = show(&app, account, "").await;
    assert_eq!(
        count(&html, "button[role='tab'][data-id='extra_repayments']"),
        0
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "an extra amount adds the extra's cards and the chart's extra line"
#[tokio::test]
async fn an_extra_amount_adds_the_extra_s_cards_and_the_chart_s_extra_line() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(&app, account, "?tab=extra_repayments").await;

    assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
    // With nothing entered, the total is the loan's own, with no saving to quote.
    let loan = stored_loan(&app.db, account).await;
    let no_extra = loan
        .payoff_projection(today(), None, "monthly")
        .expect("the projection builds");
    assert!(has_text(
        &html,
        "[data-testid='total-cost']",
        &format_money(no_extra.total_cost().expect("the fixture has a total cost"))
    ));
    assert_eq!(count(&html, "[data-testid='total-cost-saved']"), 0);
    assert!(!visible(&html).contains(&"extra".to_string()));

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=500",
    )
    .await;

    let loan = stored_loan(&app.db, account).await;
    let baseline = loan
        .payoff_projection(today(), None, "monthly")
        .expect("the baseline builds");
    let extra = loan
        .payoff_projection(today(), Some(Decimal::from(500)), "monthly")
        .expect("the extra projection builds");
    let payoff = extra.payoff_date().expect("the extra clears the loan");
    assert!(has_text(
        &html,
        "[data-testid='extra-payoff-date']",
        &long_date(payoff)
    ));
    let sooner = extra
        .months_sooner_than(&baseline)
        .expect("a months-sooner figure");
    assert!(has_text(
        &html,
        "[data-testid='extra-months-sooner']",
        &i18n(
            "loans.tabs.extra_repayments.months_sooner",
            &[("count", &sooner as &dyn std::fmt::Display)]
        )
    ));
    assert!(has_text(
        &html,
        "[data-testid='extra-interest-saved']",
        &format_money(extra.interest_saved_versus(&baseline).expect("a saving"))
    ));
    // The third card is the total still to repay with the extra, and how much
    // less that is than paying no extra, over the rest of the loan.
    assert!(has_text(
        &html,
        "[data-testid='total-cost']",
        &format_money(extra.total_cost().expect("a total cost"))
    ));
    let saved = extra
        .total_cost_saved_versus(&baseline)
        .expect("a total cost saving");
    assert!(has_text(
        &html,
        "[data-testid='total-cost-saved']",
        &i18n(
            "loans.tabs.extra_repayments.total_cost_saved",
            &[("amount", &format_money(saved) as &dyn std::fmt::Display)]
        )
    ));
    assert!(
        extra.total_cost().expect("a total cost").amount()
            < baseline.total_cost().expect("a total cost").amount()
    );
    assert_eq!(count(&html, "[data-testid='baseline-payoff-date']"), 0);
    assert_eq!(
        count(&html, "input[name='extra_payment[amount]'][value='500.00']"),
        1
    );
    assert_eq!(
        count(
            &html,
            "select[name='extra_payment[frequency]'] option[selected][value='monthly']"
        ),
        1
    );
    assert_eq!(count(&html, "[data-testid='extra-dated-note']"), 0);
    assert!(visible(&html).contains(&"extra".to_string()));
    assert_eq!(chart_extra_payoff_date(&html), Some(payoff.to_string()));
}

/// Sure: test/controllers/loans_controller_test.rb: "a refused amount shows a message and no extra, keeping what a number field can hold"
#[tokio::test]
async fn a_refused_amount_shows_a_message_and_no_extra_keeping_what_a_number_field_can_hold() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    for (input, kept) in [
        ("-1", "input[value='-1.00']"),
        ("abc", "input:not([value])"),
    ] {
        let html = show(
            &app,
            account,
            &format!("?tab=extra_repayments&extra_payment[amount]={input}"),
        )
        .await;

        assert!(has_text(
            &html,
            "[data-testid='extra-amount-error']",
            &i18n_plain("loans.tabs.extra_repayments.invalid_amount")
        ));
        assert_eq!(
            count(
                &html,
                &format!("{kept}[name='extra_payment[amount]'][aria-invalid='true']")
            ),
            1
        );
        assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
        assert!(!visible(&html).contains(&"extra".to_string()));
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "a weekly extra shows the weekly projection's figures, with the choice kept"
#[tokio::test]
async fn a_weekly_extra_shows_the_weekly_projection_s_figures_with_the_choice_kept() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=100&extra_payment[frequency]=weekly",
    )
    .await;

    let loan = stored_loan(&app.db, account).await;
    let baseline = loan
        .payoff_projection(today(), None, "monthly")
        .expect("the baseline builds");
    let weekly = loan
        .payoff_projection(today(), Some(Decimal::from(100)), "weekly")
        .expect("the weekly projection builds");
    let monthly = loan
        .payoff_projection(today(), Some(Decimal::from(100)), "monthly")
        .expect("the monthly projection builds");
    assert_ne!(
        monthly.total_interest().amount(),
        weekly.total_interest().amount(),
        "the fixture must tell weekly from monthly"
    );
    assert!(has_text(
        &html,
        "[data-testid='extra-interest-saved']",
        &format_money(weekly.interest_saved_versus(&baseline).expect("a saving"))
    ));
    assert!(has_text(
        &html,
        "[data-testid='extra-payoff-date']",
        &long_date(
            weekly
                .payoff_date()
                .expect("the weekly extra clears the loan")
        )
    ));
    assert_eq!(
        count(
            &html,
            "select[name='extra_payment[frequency]'] option[selected][value='weekly']"
        ),
        1
    );
    assert!(has_text(
        &html,
        "[data-testid='extra-dated-note']",
        &i18n_plain("loans.tabs.extra_repayments.dated_note")
    ));
}

/// Sure: test/controllers/loans_controller_test.rb: "the schedule tab's table is unchanged when an extra applies"
#[tokio::test]
async fn the_schedule_tab_s_table_is_unchanged_when_an_extra_applies() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=100&extra_payment[frequency]=weekly",
    )
    .await;

    let schedule = format!(
        "[role='region'][aria-label='{}']",
        i18n_plain("accounts.show.tabs.schedule")
    );
    assert_eq!(
        texts(&html, &format!("{schedule} thead th")),
        schedule_headers()
    );
    assert_eq!(
        count(&html, &format!("{schedule} tbody tr")),
        stored_loan(&app.db, account)
            .await
            .term_months
            .expect("the fixture has a term") as usize
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a frequency the form does not offer shows a message and no extra"
#[tokio::test]
async fn a_frequency_the_form_does_not_offer_shows_a_message_and_no_extra() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=100&extra_payment[frequency]=daily",
    )
    .await;

    assert!(has_text(
        &html,
        "[data-testid='extra-frequency-error']",
        &i18n_plain("loans.tabs.extra_repayments.invalid_frequency")
    ));
    assert_eq!(
        count(
            &html,
            "select[name='extra_payment[frequency]'][aria-invalid='true']"
        ),
        1
    );
    assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
    assert!(!visible(&html).contains(&"extra".to_string()));
}

/// Sure: test/controllers/loans_controller_test.rb: "the extra repayments form uses the money field and a frequency select"
#[tokio::test]
async fn the_extra_repayments_form_uses_the_money_field_and_a_frequency_select() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(&app, account, "?tab=extra_repayments").await;

    assert!(has_text(
        &html,
        "form[method='get'] [data-controller='money-field'] [data-money-field-target='symbol']",
        &Money::new(Decimal::ZERO, "USD").currency().symbol
    ));
    assert_eq!(
        count(
            &html,
            "form[method='get'] select[name='extra_payment[currency]'][disabled]"
        ),
        1
    );
    let labels: Vec<String> = ["weekly", "fortnightly", "monthly"]
        .iter()
        .map(|frequency| {
            i18n_plain(&format!(
                "loans.tabs.extra_repayments.frequencies.{frequency}"
            ))
        })
        .collect();
    let options = texts(&html, "select[name='extra_payment[frequency]'] option");
    assert_eq!(
        options
            .iter()
            .filter(|option| labels.iter().any(|label| option.contains(label)))
            .count(),
        3
    );
    assert_eq!(options.len(), 3);
}

/// Sure: test/controllers/loans_controller_test.rb: "a zero or blank amount shows no extra and no message"
#[tokio::test]
async fn a_zero_or_blank_amount_shows_no_extra_and_no_message() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    for input in ["0", ""] {
        let html = show(
            &app,
            account,
            &format!("?tab=extra_repayments&extra_payment[amount]={input}"),
        )
        .await;

        assert_eq!(count(&html, "[data-testid='extra-amount-error']"), 0);
        assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
        assert!(!visible(&html).contains(&"extra".to_string()));
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "extra repayment params of the wrong shape are ignored"
#[tokio::test]
async fn extra_repayment_params_of_the_wrong_shape_are_ignored() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(&app, account, "?tab=extra_repayments&extra_payment=500").await;
    assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount][]=500",
    )
    .await;
    assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "when only the extra clears the loan, the tab gives its date and says the repayment alone never does"
#[tokio::test]
async fn when_only_the_extra_clears_the_loan_the_tab_gives_its_date_and_says_the_repayment_alone_never_does()
 {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    draw_down_loan_two_years_ago(&app.db, account).await;
    set_balance(&app.db, account, Decimal::from(600_000)).await;
    let loan = stored_loan(&app.db, account).await;
    let baseline = loan
        .payoff_projection(today(), None, "monthly")
        .expect("the baseline builds");
    let extra = loan
        .payoff_projection(today(), Some(Decimal::from(5000)), "monthly")
        .expect("the extra projection builds");
    assert!(
        !baseline.converged(),
        "the fixture must be too far behind to clear"
    );
    assert!(extra.converged(), "and the extra must clear it");

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=5000",
    )
    .await;

    assert!(has_text(
        &html,
        "[data-testid='extra-payoff-date']",
        &long_date(extra.payoff_date().expect("the extra clears the loan"))
    ));
    assert_eq!(count(&html, "[data-testid='extra-months-sooner']"), 0);
    assert_eq!(count(&html, "[data-testid='extra-interest-saved']"), 0);
    assert!(has_text(
        &html,
        "[data-testid='baseline-not-cleared']",
        &i18n(
            "loans.tabs.extra_repayments.baseline_not_cleared",
            &[(
                "balloon",
                &format_money(baseline.balloon_amount()) as &dyn std::fmt::Display
            )]
        )
    ));
}

/// Sure: test/controllers/loans_controller_test.rb: "an extra too small to clear the loan says so instead of quoting a date"
#[tokio::test]
async fn an_extra_too_small_to_clear_the_loan_says_so_instead_of_quoting_a_date() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    draw_down_loan_two_years_ago(&app.db, account).await;
    set_balance(&app.db, account, Decimal::from(600_000)).await;

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=1",
    )
    .await;

    assert_eq!(count(&html, "[data-testid='extra-payoff-date']"), 0);
    assert!(has_text(
        &html,
        "[data-testid='extra-not-cleared']",
        &i18n_plain("loans.tabs.extra_repayments.extra_not_cleared")
    ));
    // no payoff date for the revised schedule to end at
    assert_eq!(count(&html, "[data-testid='revised-schedule']"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the extra repayments form ends in the design system's form actions"
#[tokio::test]
async fn the_extra_repayments_form_ends_in_the_design_system_s_form_actions() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let clear_href = format!("{}?tab=extra_repayments", account_path(account));
    let form = "form#extra_repayments_form[method='get']";

    let html = show(&app, account, "?tab=extra_repayments").await;
    assert_eq!(count(&html, &format!("{form} button[type='submit']")), 1);
    let class = first_attr(&html, &format!("{form} button[type='submit']"), "class")
        .expect("the apply button has classes");
    assert!(class.contains("w-full"), "a single action is full width");
    assert!(class.contains("bg-inverse"), "and primary, not outline");
    assert_eq!(count(&html, &format!("{form} a[href='{clear_href}']")), 0);

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=500",
    )
    .await;
    assert_eq!(count(&html, &format!("{form} div.justify-end")), 1);
    assert_eq!(
        count(
            &html,
            &format!("{form} div.justify-end > a[href='{clear_href}'] + button[type='submit']")
        ),
        1
    );
    let class = first_attr(&html, &format!("{form} button[type='submit']"), "class")
        .expect("the apply button has classes");
    assert!(!class.contains("w-full"), "a pair keeps natural widths");
    assert!(class.contains("bg-inverse"), "Apply stays the primary");
}

/// Sure: test/controllers/loans_controller_test.rb: "the extra repayments tab tells a repaid loan from one past maturity with a balance owing"
#[tokio::test]
async fn the_extra_repayments_tab_tells_a_repaid_loan_from_one_past_maturity_with_a_balance_owing()
{
    let app = SignedIn::account_page().await;
    let account = loan_account();
    // The opening valuation keeps the loan amortizable, and so its tab shown,
    // once the balance is zero.
    draw_down_loan_two_years_ago(&app.db, account).await;
    set_balance(&app.db, account, Decimal::ZERO).await;
    assert!(
        stored_loan(&app.db, account).await.is_amortizable(),
        "the tab must still be offered"
    );

    let html = show(&app, account, "?tab=extra_repayments").await;

    assert!(has_text(
        &html,
        "[data-testid='extra-not-applicable']",
        &i18n_plain("loans.tabs.extra_repayments.not_applicable")
    ));
    assert_eq!(count(&html, "input[name='extra_payment[amount]']"), 0);

    set_balance(&app.db, account, Decimal::from(500_000)).await;
    edit_loan(&app.db, account, |loan| {
        loan.start_date = Some(years_ago(3));
        loan.term_months = Some(24);
    })
    .await;
    assert!(
        !stored_loan(&app.db, account)
            .await
            .payoff_projection(today(), None, "monthly")
            .expect("the projection builds")
            .applicable(),
        "the fixture must be past maturity"
    );

    let html = show(&app, account, "?tab=extra_repayments").await;

    assert!(has_text(
        &html,
        "[data-testid='extra-not-applicable']",
        &i18n_plain("loans.tabs.extra_repayments.no_scheduled_repayments")
    ));
    assert_eq!(count(&html, "input[name='extra_payment[amount]']"), 0);
}

/// Sure: test/controllers/loans_controller_test.rb: "the chart's period links keep an applied extra and its tab"
#[tokio::test]
async fn the_chart_s_period_links_keep_an_applied_extra_and_its_tab() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(
        &app,
        account,
        "?tab=extra_repayments&extra_payment[amount]=100&extra_payment[frequency]=weekly",
    )
    .await;

    let queries = period_link_queries(&html, account);
    assert!(!queries.is_empty());
    for query in &queries {
        let extra: BTreeMap<String, String> = query
            .iter()
            .filter(|(key, _)| key.starts_with("extra_payment"))
            .cloned()
            .collect();
        let expected: BTreeMap<String, String> = [
            ("extra_payment[amount]".to_string(), "100".to_string()),
            ("extra_payment[frequency]".to_string(), "weekly".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(extra, expected);
        assert!(query.contains(&("tab".to_string(), "extra_repayments".to_string())));
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "the chart's period links carry nothing when no extra applies"
#[tokio::test]
async fn the_chart_s_period_links_carry_nothing_when_no_extra_applies() {
    let app = SignedIn::account_page().await;
    let account = loan_account();

    for query in [
        "?tab=extra_repayments",
        "?tab=extra_repayments&extra_payment[amount]=0",
        "?tab=extra_repayments&extra_payment[amount]=abc",
        "?tab=extra_repayments&extra_payment[amount]=100&extra_payment[frequency]=daily",
    ] {
        let html = show(&app, account, query).await;

        let queries = period_link_queries(&html, account);
        assert!(!queries.is_empty());
        for query in &queries {
            let keys: Vec<&str> = query.iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(keys, ["period"], "for {query:?}");
        }
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "an extra-payment parameter adds the extra line and leaves the rest of the chart as it was"
#[tokio::test]
async fn an_extra_payment_parameter_adds_the_extra_line_and_leaves_the_rest_of_the_chart_as_it_was()
{
    let app = SignedIn::account_page().await;
    let account = loan_account();

    let html = show(&app, account, "").await;
    let baseline = chart_payload(&html).expect("the loan chart is mounted");
    let html = show(
        &app,
        account,
        "?extra_payment[amount]=2000&extra_payment[frequency]=monthly",
    )
    .await;

    let with_extra = chart_payload(&html).expect("the loan chart is mounted");
    let described = ["visible", "labels", "aria_description"];
    assert_eq!(
        except(&baseline, &described),
        except(
            &with_extra,
            &[
                "extra",
                "extra_payoff_date",
                "visible",
                "labels",
                "aria_description"
            ]
        )
    );
    let mut expected_visible: Vec<Value> = baseline["visible"]
        .as_array()
        .expect("the visible series")
        .clone();
    expected_visible.push(Value::from("extra"));
    assert_eq!(with_extra["visible"], Value::Array(expected_visible));
    let mut expected_labels = baseline["labels"].as_object().expect("the labels").clone();
    expected_labels.insert(
        "extra".to_string(),
        Value::from(i18n_plain("UI.account.chart.loan.extra")),
    );
    assert_eq!(with_extra["labels"], Value::Object(expected_labels));
    // Sentences, not the whole string: the interest/principal share sentence
    // is appended to every description and the what-if sentence lands before
    // it, so a starts-with check over the full string would fail by
    // construction. The extra adds its one sentence and every baseline sentence
    // still appears.
    let baseline_sentences = sentences(
        baseline["aria_description"]
            .as_str()
            .expect("a description"),
    );
    let with_sentences = sentences(
        with_extra["aria_description"]
            .as_str()
            .expect("a description"),
    );
    assert_eq!(difference(&with_sentences, &baseline_sentences).len(), 1);
    assert!(difference(&baseline_sentences, &with_sentences).is_empty());
}

/// The Extra repayments tab for the fixture loan on `as_of`, as the account page renders it on that day.
async fn tab_on(db: &Db, account: Uuid, as_of: NaiveDate, query: &[(&str, &str)]) -> String {
    let query: Vec<(String, String)> = query
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    render_partial(db, dylan_family(), account, as_of, &query)
        .await
        .expect("the tab renders")
}

/// The first four cells of every row of the revised schedule's table (`tr.css("td").first(4)`).
fn revised_schedule_cells(html: &str) -> Vec<Vec<String>> {
    let document = scraper::Html::parse_fragment(html);
    let rows = scraper::Selector::parse("[data-testid='revised-schedule'] tbody tr")
        .expect("valid selector");
    let cells = scraper::Selector::parse("td").expect("valid selector");
    document
        .select(&rows)
        .map(|row| {
            row.select(&cells)
                .take(4)
                .map(|cell| cell.text().collect::<String>().trim().to_string())
                .collect()
        })
        .collect()
}

/// Sure: test/controllers/loans_controller_test.rb: "an applied extra adds the revised schedule, with each period's extra beside its repayment"
///
/// Weekly from Fri 16 Oct 2026, so the first extra is Sat 17 Oct and one falls every 7 days after.
/// Repayments are due on the 16th, so the periods to 16 Nov and to 16 Jan hold five extras each and
/// the others hold four. The figures are counted by hand, not read from the model, so the page cannot
/// agree with a model that averages.
#[tokio::test]
async fn an_applied_extra_adds_the_revised_schedule_with_each_period_s_extra_beside_its_repayment()
{
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let as_of = date(2026, 10, 16);

    let html = tab_on(&app.db, account, as_of, &[]).await;
    assert_eq!(count(&html, "[data-testid='revised-schedule']"), 0);

    let html = tab_on(
        &app.db,
        account,
        as_of,
        &[
            ("extra_payment[amount]", "100"),
            ("extra_payment[frequency]", "weekly"),
        ],
    )
    .await;

    let loan = store::load_for_account(&app.db, dylan_family(), account, as_of)
        .await
        .expect("the loan is read")
        .expect("the fixture loan exists");
    let weekly = loan
        .payoff_projection(as_of, Some(Decimal::from(100)), "weekly")
        .expect("the weekly projection builds");
    let rows = weekly.revised_schedule();
    let mut headers = schedule_headers();
    headers.insert(3, i18n_plain("loans.tabs.extra_repayments.extra"));
    assert_eq!(
        texts(&html, "[data-testid='revised-schedule'] thead th"),
        headers
    );
    let cells = revised_schedule_cells(&html);
    assert_eq!(rows.len(), cells.len());
    let money = |amount: i64| format_money(Money::new(Decimal::from(amount), "USD"));
    assert_eq!(
        cells
            .iter()
            .take(6)
            .map(|row| row[3].clone())
            .collect::<Vec<_>>(),
        [500, 400, 500, 400, 400, 400].map(money)
    );
    let before_last: std::collections::BTreeSet<&String> = cells[..cells.len() - 1]
        .iter()
        .map(|row| &row[3])
        .collect();
    assert!(
        before_last.len() > 1,
        "periods before the last must differ in length"
    );
    let from_model: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.number.to_string(),
                long_date(row.date),
                format_money(row.payment),
                format_money(row.extra),
            ]
        })
        .collect();
    assert_eq!(from_model, cells);
}

/// Sure: test/controllers/loans_controller_test.rb: "the baseline and the extra projections are built once each, on the page's one date"
///
/// Only the dating is asserted: the tab's figures are the projections of the page's one date, which
/// is not the wall clock's. The build count of the Mocha expectation has no counterpart here.
#[tokio::test]
async fn the_baseline_and_the_extra_projections_are_built_once_each_on_the_page_s_one_date() {
    let app = SignedIn::account_page().await;
    let account = loan_account();
    let as_of = date(2026, 10, 16);

    let html = tab_on(
        &app.db,
        account,
        as_of,
        &[("extra_payment[amount]", "500")],
    )
    .await;

    let loan = store::load_for_account(&app.db, dylan_family(), account, as_of)
        .await
        .expect("the loan is read")
        .expect("the fixture loan exists");
    let extra = loan
        .payoff_projection(as_of, Some(Decimal::from(500)), "monthly")
        .expect("the extra projection builds");
    let payoff = extra.payoff_date().expect("the extra clears the loan");
    assert!(has_text(
        &html,
        "[data-testid='extra-payoff-date']",
        &long_date(payoff)
    ));
}
