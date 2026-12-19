//! Sure's `test/controllers/accounts_controller_test.rb` credit card Overview cases (the account page
//! tab that shows the statement cycle). The tab's figures read the clock, so the dated cases render
//! it with the clock given, as Sure's `travel_to` does; the tab itself is checked on the page.

mod common;

use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use common::{SignedIn, body};
use engine_balances::calc::Strategy;
use engine_balances::materializer::Materializer;
use kernel::hooks::{AccountContext, AccountTab};
use kernel::models::AccountableType;
use kernel::money::Money;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use ui::helpers::format_date;
use ui::i18n::{t, t_with};
use uuid::Uuid;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// Noon UTC on `day`, so the family's date is `day` in any zone the fixtures use.
fn at(day: NaiveDate) -> DateTime<Utc> {
    Utc.from_utc_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

fn long(day: NaiveDate) -> String {
    format_date(day, "long", None)
}

/// The fixture credit card account, as the tests read it.
async fn credit_card(app: &SignedIn) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 AND name = 'Credit Card'")
        .bind(common::family_id())
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// Sets the card's cycle and rates, as `card.update!` does in the Sure tests.
async fn set_card(
    app: &SignedIn,
    account: Uuid,
    close: Option<i32>,
    due: Option<i32>,
    apr: Option<&str>,
    minimum: Option<&str>,
) {
    sqlx::query(
        "UPDATE credit_cards SET statement_close_day = $2, due_day = $3, apr = $4, minimum_payment = $5 \
         WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(account)
    .bind(close)
    .bind(due)
    .bind(apr.map(dec))
    .bind(minimum.map(dec))
    .execute(&*app.db)
    .await
    .unwrap();
}

/// An entry on the account: positive is a charge, negative a payment. The balances are rebuilt
/// as of `today`, as the sync does.
async fn entry(app: &SignedIn, account: Uuid, on: NaiveDate, amount: &str, today: NaiveDate) {
    let transaction = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(transaction)
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
             entryable_id, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, 'Cycle entry', 'Transaction', $5, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(dec(amount))
    .bind(on)
    .bind(transaction)
    .execute(&*app.db)
    .await
    .unwrap();
    materialize(app, account, today).await;
}

async fn materialize(app: &SignedIn, account: Uuid, today: NaiveDate) {
    Materializer::new(account, Strategy::Forward, today)
        .materialize_balances(&app.db)
        .await
        .unwrap();
}

/// The Overview tab's markup at `now`, as the account page renders it for the fixture family.
async fn overview_at(app: &SignedIn, account: Uuid, now: DateTime<Utc>) -> String {
    feat_accounts::credit_card_overview::render_at(
        app.state.clone(),
        AccountContext {
            family_id: common::family_id(),
            account_id: account,
            query: Vec::new(),
            user_id: None,
            session_id: None,
        },
        now,
    )
    .await
    .unwrap()
}

/// The first figure card of the summary grid, the bill: from its start to the start of the next.
fn first_card(html: &str) -> &str {
    let grid = summary_grid(html);
    let first = grid.find("rounded-xl").expect("a figure card");
    let next = grid[first + 1..]
        .find("rounded-xl")
        .map_or(grid.len(), |at| first + 1 + at);
    &grid[first..next]
}

/// The summary grid: from its opening tag to the actions that follow it.
fn summary_grid(html: &str) -> &str {
    let start = html
        .find("data-testid=\"credit-card-summary-grid\"")
        .expect("the summary grid");
    let rest = &html[start..];
    &rest[..rest.find("flex justify-center py-8").unwrap_or(rest.len())]
}

#[tokio::test]
async fn credit_card_page_offers_an_overview_tab() {
    // The page shows its tab bar once there are two tabs; the activity tab is the other one (WS-11
    // registers it in the app, so a stand-in is registered here).
    let app = SignedIn::with_hooks(|hooks| {
        hooks.add_account_tab(
            &[AccountableType::CreditCard],
            AccountTab::new(
                "activity",
                "accounts.show.tabs.activity",
                0,
                |_state, _context| async { Ok(String::new()) },
            ),
        );
        feat_accounts::register_hooks(hooks);
    })
    .await;
    let account = credit_card(&app).await;

    let response = app.get(&format!("/accounts/{account}")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("role=\"tab\""), "the tab bar is rendered");
    assert!(
        html.contains("data-id=\"overview\""),
        "the overview tab is offered"
    );
    assert!(html.contains("data-id=\"overview\"") && html.contains("role=\"tabpanel\""));
}

#[tokio::test]
async fn credit_card_overview_renders_the_statement_cycle() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(25), Some(5), None, Some("25")).await;
    entry(&app, account, date(2026, 10, 9), "100", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&t("credit_cards.tabs.overview.statement_balance")));
}

#[tokio::test]
async fn credit_card_overview_hides_the_apr_card_when_apr_is_blank() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(25), Some(5), None, None).await;
    materialize(&app, account, today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(!html.contains(&format!(
        "<h4 class=\"text-secondary text-sm\">{}</h4>",
        t("credit_cards.tabs.overview.annual_percentage_rate")
    )));
    assert!(html.contains(
        "class=\"grid grid-cols-1 gap-2 sm:grid-cols-2\" data-testid=\"credit-card-summary-grid\""
    ));
    assert!(!html.contains("@3xl:grid-cols-3"));
}

#[tokio::test]
async fn credit_card_overview_shows_the_apr_card_when_apr_is_present() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(25), Some(5), Some("18.99"), None).await;
    materialize(&app, account, today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&format!(
        "<h4 class=\"text-secondary text-sm\">{}</h4>",
        t("credit_cards.tabs.overview.annual_percentage_rate")
    )));
    assert!(html.contains("@3xl:grid-cols-3"));
}

#[tokio::test]
async fn credit_card_overview_shows_the_interest_if_the_statement_is_not_paid_by_its_due_date() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), Some("12"), None).await;
    entry(&app, account, date(2026, 9, 20), "1200", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&t("credit_cards.tabs.overview.estimated_interest_label")));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.interest_if_not_paid_by",
        &[
            ("amount", &Money::new(dec("2.37"), "USD").format()),
            ("date", &"Oct 26, 2026"),
        ]
    )));
    assert!(html.contains(&t("credit_cards.tabs.overview.daily_rate_label")));
    assert!(html.contains("0.03288%"));
    assert!(html.contains(&t("credit_cards.tabs.overview.balance_carried_label")));
    assert!(html.contains("data-testid=\"apr-value\""));
    assert!(html.contains("12.000%"));
}

#[tokio::test]
async fn credit_card_overview_hides_the_minimum_warning_when_minimum_payment_is_blank() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "100", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(!html.contains("This statement came to"));
}

#[tokio::test]
async fn credit_card_overview_shows_the_remaining_amount_and_partial_status() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "100", today).await;
    entry(&app, account, date(2026, 10, 12), "-40", today).await;

    let html = overview_at(&app, account, at(today)).await;

    // The bill card shows what is still owed on the statement: 100 less the 40 paid.
    assert!(first_card(&html).contains(&Money::new(dec("60"), "USD").format()));
    assert!(html.contains(&t("credit_cards.tabs.overview.status_partial")));
}

#[tokio::test]
async fn credit_card_overview_shows_the_cycle_breakdown_and_next_close() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 10, 12), "100", today).await;
    entry(&app, account, date(2026, 10, 14), "-40", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&t("credit_cards.tabs.overview.charges")));
    assert!(html.contains(&t("credit_cards.tabs.overview.payments_applied")));
    assert!(html.contains(&Money::new(dec("100"), "USD").format()));
    assert!(html.contains(&Money::new(dec("40"), "USD").format()));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.closes_on_days",
        &[("date", &long(date(2026, 11, 10))), ("count", &25_i64)]
    )));
}

#[tokio::test]
async fn credit_card_overview_shows_the_next_open_scheduled_card_payment() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    let series = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO recurring_transactions (id, family_id, account_id, destination_account_id, \
             name, amount, currency, status, bill_type, manual, dedup_scope, expected_day_of_month, \
             last_occurrence_date, next_expected_date, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Card payment', 40, 'USD', 'active', 'transfer', true, $5, 24, \
             $6, $7, now(), now())",
    )
    .bind(series)
    .bind(common::family_id())
    .bind(identify("depository"))
    .bind(account)
    .bind(format!("card-payment-{series}"))
    .bind(date(2026, 9, 24))
    .bind(date(2026, 10, 24))
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO recurring_occurrences (id, recurring_transaction_id, family_id, currency, due_on, \
             original_due_on, status, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, 'USD', $3, $3, 'scheduled', now(), now())",
    )
    .bind(series)
    .bind(common::family_id())
    .bind(date(2026, 10, 24))
    .execute(&*app.db)
    .await
    .unwrap();
    materialize(&app, account, today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.scheduled_payment",
        &[
            ("amount", &Money::new(dec("40"), "USD").format()),
            ("date", &long(date(2026, 10, 24))),
        ]
    )));
}

#[tokio::test]
async fn credit_card_overview_highlights_an_overdue_statement() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 30);
    set_card(&app, account, Some(5), Some(21), None, None).await;
    entry(&app, account, date(2026, 9, 20), "552", today).await;

    let html = overview_at(&app, account, at(today)).await;

    let overdue = t_with(
        "credit_cards.tabs.overview.due_overdue_days",
        &[("date", &long(date(2026, 10, 21))), ("count", &9_i64)],
    );
    assert!(html.contains(&format!(
        "<span class=\"block text-destructive\">{overdue}</span>"
    )));
}

#[tokio::test]
async fn credit_card_overview_shows_the_payment_due_this_month_for_an_early_close_day() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    materialize(&app, account, today).await;

    // A card closing on the 10th and due on the 26th, read on the 16th. The bill due is the
    // statement that closed on the 10th, which falls on the 26th of this month.
    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&long(date(2026, 10, 26))));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.due_on_days",
        &[("date", &long(date(2026, 10, 26))), ("count", &10_i64)]
    )));
}

#[tokio::test]
async fn credit_card_overview_reads_a_negative_since_statement_balance_as_a_credit() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "100", today).await;
    entry(&app, account, date(2026, 10, 12), "-250", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains(&t("credit_cards.tabs.overview.credit_toward_next")));
}

#[tokio::test]
async fn credit_card_overview_shows_the_credit_label_when_a_credit_outlives_the_due_date() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 30);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "100", today).await;
    entry(&app, account, date(2026, 10, 12), "-250", today).await;

    // Read after the 26th: the due date has rolled to the statement still building, and the
    // cardholder has paid down more than that statement has accrued. The credit is the fact worth
    // stating; a due date here would promise a payment the credit may cancel.
    let html = overview_at(&app, account, at(today)).await;

    // The activity tab, which Sure's test also reads, is not part of this tab; the grid is.
    let grid = summary_grid(&html);
    assert!(grid.contains(&t("credit_cards.tabs.overview.credit_toward_next")));
    assert!(!grid.contains(&long(date(2026, 11, 26))));
}

#[tokio::test]
async fn credit_card_overview_asks_for_a_cycle_when_none_is_set() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    materialize(&app, account, date(2026, 10, 16)).await;

    let html = overview_at(&app, account, at(date(2026, 10, 16))).await;

    assert!(html.contains(&t("credit_cards.tabs.overview.no_cycle_title")));
}

/// Sets other columns of the card's row, as `card.update!` does.
async fn set_columns(app: &SignedIn, account: Uuid, assignments: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE credit_cards SET {assignments} \
          WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)"
    )))
    .bind(account)
    .execute(&*app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn credit_card_overview_shows_the_limit_and_how_much_of_it_the_balance_uses() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    sqlx::query("UPDATE accounts SET balance = 4800 WHERE id = $1")
        .bind(account)
        .execute(&*app.db)
        .await
        .unwrap();
    set_columns(
        &app,
        account,
        "credit_limit = 6000, statement_close_day = NULL, due_day = NULL",
    )
    .await;

    let html = overview_at(&app, account, at(today)).await;

    // The limit shows even though no statement cycle is set.
    assert!(html.contains(&t("credit_cards.tabs.overview.credit_limit")));
    assert!(html.contains(&Money::new(dec("6000"), "USD").format()));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.utilization",
        &[("percent", &"80%")]
    )));
    assert!(html.contains(&t("credit_cards.tabs.overview.no_cycle_title")));

    set_columns(&app, account, "credit_limit = NULL").await;
    let html = overview_at(&app, account, at(today)).await;
    assert!(!html.contains(&t("credit_cards.tabs.overview.credit_limit")));
}

#[tokio::test]
async fn credit_card_overview_shows_the_intro_rate_and_when_it_steps_up() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), Some("0"), None).await;
    set_columns(
        &app,
        account,
        "after_intro_apr = 22.9, intro_apr_expires_on = '2026-11-15'",
    )
    .await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"intro-apr\""));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.intro_apr_until",
        &[
            ("date", &long(date(2026, 11, 15))),
            ("rate", &"22.900%"),
            ("count", &30),
        ]
    )));
    assert!(
        html.contains("0.000%"),
        "the intro rate is the rate in force"
    );

    // From the expiry the step-up rate is the rate shown and the intro line is gone.
    let later = overview_at(&app, account, at(date(2026, 11, 15))).await;
    assert!(!later.contains("data-testid=\"intro-apr\""));
    assert!(later.contains("22.900%"));
}

#[tokio::test]
async fn credit_card_overview_shows_a_percentage_minimum_on_the_statement() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), Some("12"), Some("100")).await;
    set_columns(
        &app,
        account,
        "minimum_payment_percent = 2, minimum_payment_floor = 20",
    )
    .await;
    entry(&app, account, date(2026, 9, 20), "2242.12", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"statement-minimum\""));
    assert!(html.contains(&t("credit_cards.tabs.overview.minimum_label")));
    assert!(html.contains(&Money::new(dec("44.84"), "USD").format()));
    // The warning compares the statement with the computed minimum, not the fixed one.
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.above_minimum",
        &[
            ("balance", &Money::new(dec("2242.12"), "USD").format()),
            ("minimum", &Money::new(dec("44.84"), "USD").format()),
        ]
    )));
}

#[tokio::test]
async fn credit_card_overview_promises_grace_when_paying_the_bill_by_its_due_date_keeps_interest_off()
 {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), Some("12"), Some("100")).await;
    entry(&app, account, date(2026, 9, 20), "1200", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"grace-line\""));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.grace_line",
        &[
            ("amount", &Money::new(dec("1200"), "USD").format()),
            ("date", &long(date(2026, 10, 26))),
        ]
    )));

    // Part paid and then overdue, the promise is gone and the warning says what is still unpaid.
    entry(
        &app,
        account,
        date(2026, 10, 20),
        "-200",
        date(2026, 10, 28),
    )
    .await;
    let overdue = overview_at(&app, account, at(date(2026, 10, 28))).await;
    assert!(!overdue.contains("data-testid=\"grace-line\""));
    assert!(overdue.contains(&t_with(
        "credit_cards.tabs.overview.unpaid_after_due_date",
        &[("remaining", &Money::new(dec("1000"), "USD").format())]
    )));
}

#[tokio::test]
async fn credit_card_overview_forecasts_the_next_statement_with_its_due_date() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "1200", today).await;
    entry(&app, account, date(2026, 10, 12), "300", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"next-statement\""));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.next_statement_forecast",
        &[
            ("amount", &Money::new(dec("1500"), "USD").format()),
            ("date", &long(date(2026, 11, 26))),
        ]
    )));
}

#[tokio::test]
async fn credit_card_overview_names_an_earlier_bill_that_sets_the_deadline() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 12);
    set_card(&app, account, Some(10), None, Some("18"), None).await;
    set_columns(&app, account, "due_days_after_close = 45").await;
    entry(&app, account, date(2026, 9, 1), "100", today).await;
    entry(&app, account, date(2026, 9, 20), "50", today).await;
    entry(&app, account, date(2026, 10, 5), "-30", today).await;

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"earlier-bill-remaining\""));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.earlier_bill_remaining",
        &[("amount", &Money::new(dec("70"), "USD").format())]
    )));
    assert!(html.contains(&t_with(
        "credit_cards.tabs.overview.due_on_days",
        &[("date", &long(date(2026, 10, 25))), ("count", &13)]
    )));
}

#[tokio::test]
async fn credit_card_overview_marks_interest_that_waits_for_a_sync() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), Some("12"), None).await;
    entry(&app, account, date(2026, 9, 20), "1200", today).await;
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, window_start_date, \
             full_resync_requested, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'Account', $1, 'pending', '2026-10-12', false, now(), now())",
    )
    .bind(account)
    .execute(&*app.db)
    .await
    .unwrap();

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"interest-awaiting-sync\""));
    assert!(html.contains(&t("credit_cards.tabs.overview.interest_awaiting_sync")));
}

#[tokio::test]
async fn credit_card_overview_shows_the_part_of_a_printed_statement_the_records_do_not_hold() {
    let app = SignedIn::new().await;
    let account = credit_card(&app).await;
    let today = date(2026, 10, 16);
    set_card(&app, account, Some(10), Some(26), None, None).await;
    entry(&app, account, date(2026, 9, 20), "1000", today).await;
    sqlx::query(
        "INSERT INTO account_statements (id, account_id, family_id, byte_size, checksum, \
             content_type, filename, period_start_on, period_end_on, closing_balance, currency, \
             upload_status, review_status, source, sanitized_parser_output, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, 100, 'abc', 'application/pdf', 'statement.pdf', \
             '2026-09-11', '2026-10-10', 1200, 'USD', 'stored', 'linked', 'manual_upload', '{}', \
             now(), now())",
    )
    .bind(account)
    .bind(common::family_id())
    .execute(&*app.db)
    .await
    .unwrap();

    let html = overview_at(&app, account, at(today)).await;

    assert!(html.contains("data-testid=\"statement-gap\""));
    assert!(html.contains(&ui::html::escape(&t(
        "credit_cards.tabs.overview.statement_gap"
    ))));
    assert!(html.contains(&Money::new(dec("200"), "USD").format()));
}
