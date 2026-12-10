//! Sure's `test/components/UI/account/activity_date_test.rb`, ported to the rendered day header of the
//! activity tab: the balance a day shows, the projected marker, and the note for a day with no
//! Balance row.

mod common;

use chrono::{Duration, NaiveDate};
use common::{SignedIn, family_id};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::hooks::AccountContext;
use kernel::models::{AccountableType, TransactionKind};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

async fn activity_of(app: &SignedIn, account: Uuid) -> String {
    let tabs = app.state.hooks.account_tabs(AccountableType::Depository);
    let tab = tabs
        .into_iter()
        .find(|tab| tab.key == "activity")
        .expect("the activity tab is registered for depositories");
    tab.render(
        app.state.clone(),
        AccountContext {
            family_id: family_id(),
            account_id: account,
            query: Vec::new(),
            user_id: None,
            session_id: None,
        },
    )
    .await
    .unwrap()
}

/// A day's header: its date, count, projected marker, balance and note, up to its rows.
fn header_of(html: &str, date: NaiveDate) -> &str {
    let label = date.format("%B %d, %Y").to_string();
    let start = html
        .find(&label)
        .unwrap_or_else(|| panic!("no day {label} in the feed: {html}"));
    let rest = &html[start..];
    &rest[..rest.find("<ul>").unwrap_or(rest.len())]
}

async fn outflow(app: &SignedIn, account: Uuid, name: &str, date: NaiveDate, amount: &str) {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: account,
            name: name.to_string(),
            date,
            amount: Decimal::from_str(amount).unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
}

async fn set_balance(app: &SignedIn, account: Uuid, balance: &str) {
    sqlx::query("UPDATE accounts SET balance = $2 WHERE id = $1")
        .bind(account)
        .bind(Decimal::from_str(balance).unwrap())
        .execute(&*app.db)
        .await
        .unwrap();
}

/// The Balance row Balance::Materializer writes for a day that ends at `end`.
async fn balance_row(app: &SignedIn, account: Uuid, date: NaiveDate, end: &str) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $3, 0, 0, $3, 0, 0, 0, 0, 0, 0, 1, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(Decimal::from_str(end).unwrap())
    .execute(&*app.db)
    .await
    .unwrap();
}

/// Sure's `Date.current + 5.days`: a scheduled day with no Balance row.
fn scheduled_day() -> NaiveDate {
    kernel::period::today_in("") + Duration::days(5)
}

#[tokio::test]
async fn shows_the_projected_balance_and_marks_it_as_such_for_a_scheduled_date() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let account = identify("depository");
    // The account's balance is 5400 and the scheduled bill takes 100 of it: the projection is 5300.
    set_balance(&app, account, "5400").await;
    outflow(&app, account, "Scheduled bill", scheduled_day(), "100").await;

    let html = activity_of(&app, account).await;

    let header = header_of(&html, scheduled_day());
    assert!(header.contains("$5,300.00"), "{header}");
    assert!(header.contains("Projected"), "{header}");
    assert!(!html.contains("translation_missing"), "{html}");
}

#[tokio::test]
async fn falls_back_to_zero_when_neither_a_balance_row_nor_a_projection_exists() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let account = identify("depository");
    let past = kernel::period::today_in("") - Duration::days(10);
    outflow(&app, account, "Coffee shop", past, "4.50").await;

    let html = activity_of(&app, account).await;

    let header = header_of(&html, past);
    assert!(header.contains("$0.00"), "{header}");
    assert!(
        header.contains("No balance data available for this date"),
        "{header}"
    );
    assert!(!header.contains("Projected"), "{header}");
    assert!(!html.contains("translation_missing"), "{html}");
}

#[tokio::test]
async fn uses_the_dates_own_balance_row_when_one_exists_even_if_a_projection_was_computed() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let account = identify("depository");
    set_balance(&app, account, "5400").await;
    outflow(&app, account, "Scheduled bill", scheduled_day(), "100").await;
    balance_row(&app, account, scheduled_day(), "700").await;

    let html = activity_of(&app, account).await;

    let header = header_of(&html, scheduled_day());
    assert!(header.contains("$700.00"), "{header}");
    assert!(!header.contains("Projected"), "{header}");
    assert!(
        !header.contains("No balance data available for this date"),
        "{header}"
    );
    assert!(!html.contains("translation_missing"), "{html}");
}
