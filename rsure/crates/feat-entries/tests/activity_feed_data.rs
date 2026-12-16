//! Sure's `test/models/account/activity_feed_data_test.rb`, ported to the rendered activity tab. Each
//! day of the feed is read from its header: the end-of-day balance, the projection, the note for a
//! day with no Balance row, and the transfers its rows link to.

mod common;

use chrono::{Duration, NaiveDate, Utc};
use common::{SignedIn, family_id};
use feat_entries::activity::feed_at;
use feat_entries::service::{
    Nature, NewTransaction, NewValuation, create_transaction, create_valuation,
};
use kernel::hooks::AccountContext;
use kernel::models::{AccountableType, TransactionKind};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

/// The activity tab of `account`, rendered the way the account page renders it.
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

/// The part of the feed from a day's long date onwards: its header, its note and its rows.
fn day_from(html: &str, date: NaiveDate) -> &str {
    let label = date.format("%B %d, %Y").to_string();
    let start = html
        .find(&label)
        .unwrap_or_else(|| panic!("no day {label} in the feed: {html}"));
    &html[start..]
}

/// A day's header: the date, count and balance, up to the rows of the day.
fn header_of(html: &str, date: NaiveDate) -> &str {
    let rest = day_from(html, date);
    &rest[..rest.find("<ul>").unwrap_or(rest.len())]
}

/// A day's header shows the day's balance, so a day's balance is a substring of it.
fn assert_balance(html: &str, date: NaiveDate, expected: &str) {
    let header = header_of(html, date);
    assert!(
        header.contains(expected),
        "{date}: no {expected} in {header}"
    );
}

fn today() -> NaiveDate {
    kernel::period::today_in("")
}

/// Sure's `@test_period_start`: four days before today.
fn period_start() -> NaiveDate {
    today() - Duration::days(4)
}

/// Writes the Balance row Balance::Materializer writes for a depository day: the end of the day is
/// the start plus the cash inflows, and `end_balance` is the generated column the feed reads.
async fn balance_row(
    app: &SignedIn,
    account: Uuid,
    date: NaiveDate,
    start: Decimal,
    inflows: Decimal,
) {
    let end = start + inflows;
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $3, $4, 0, $5, 0, 0, 0, 0, 0, 0, 1, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(end)
    .bind(start)
    .bind(inflows)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn outflow(app: &SignedIn, account: Uuid, name: &str, date: NaiveDate, amount: &str) -> Uuid {
    transaction(
        app,
        account,
        name,
        date,
        amount,
        Nature::Outflow,
        TransactionKind::Standard,
    )
    .await
}

async fn transaction(
    app: &SignedIn,
    account: Uuid,
    name: &str,
    date: NaiveDate,
    amount: &str,
    nature: Nature,
    kind: TransactionKind,
) -> Uuid {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: account,
            name: name.to_string(),
            date,
            amount: Decimal::from_str(amount).unwrap(),
            nature,
            currency: "USD".to_string(),
            kind,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap()
}

/// Sure's fixture balances for the depository sit on the last two days, inside this test's
/// history; the test writes its own rows, so it drops them first (`@checking.balances.destroy_all`).
async fn clear_balances(app: &SignedIn, account: Uuid) {
    sqlx::query("DELETE FROM balances WHERE account_id = $1")
        .bind(account)
        .execute(&*app.db)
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

/// Sure's `setup_test_data` for the checking account: five days, each ending 100 higher than the
/// day before, starting at 1000 on the first day.
async fn checking_history(app: &SignedIn, checking: Uuid) {
    clear_balances(app, checking).await;
    for i in 0..5 {
        let date = period_start() + Duration::days(i);
        let start = if i == 0 {
            Decimal::ZERO
        } else {
            Decimal::from(1000 + (i - 1) * 100)
        };
        let inflows = if i == 0 {
            Decimal::from(1000)
        } else {
            Decimal::from(100)
        };
        balance_row(app, checking, date, start, inflows).await;
    }
}

#[tokio::test]
async fn returns_balance_for_date_with_complete_balance_history() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    checking_history(&app, checking).await;
    outflow(&app, checking, "Grocery Store", period_start(), "50").await;

    let html = activity_of(&app, checking).await;

    // End of day 2.
    assert_balance(&html, period_start() + Duration::days(1), "$1,100.00");
}

#[tokio::test]
async fn returns_balance_for_first_day() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    checking_history(&app, checking).await;
    outflow(&app, checking, "Grocery Store", period_start(), "50").await;

    let html = activity_of(&app, checking).await;

    // End of the first day.
    assert_balance(&html, period_start(), "$1,000.00");
}

#[tokio::test]
async fn returns_nil_balance_when_no_balance_exists_for_date() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    outflow(&app, checking, "Grocery Store", period_start(), "50").await;

    let html = activity_of(&app, checking).await;

    // No Balance row and no projection: the day shows the historical zero and says there is no
    // balance data for it.
    let header = header_of(&html, period_start());
    assert!(header.contains("$0.00"), "{header}");
    assert!(
        header.contains("No balance data available for this date"),
        "{header}"
    );
    assert!(!header.contains("Projected"), "{header}");
}

#[tokio::test]
async fn projects_a_balance_for_a_scheduled_future_entry_with_no_balance_row() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    set_balance(&app, checking, "1000").await;
    let scheduled = today() + Duration::days(5);
    outflow(&app, checking, "Scheduled bill", scheduled, "150").await;

    let html = activity_of(&app, checking).await;

    // The account's balance less the scheduled 150, marked as a projection.
    let header = header_of(&html, scheduled);
    assert!(header.contains("$850.00"), "{header}");
    assert!(header.contains("Projected"), "{header}");
}

#[tokio::test]
async fn identifies_transfers_for_a_specific_date() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    let counterpart = identify("other_asset");
    let day1 = period_start();
    let day2 = day1 + Duration::days(1);
    let out_entry = transaction(
        &app,
        checking,
        "Transfer to savings",
        day2,
        "200",
        Nature::Outflow,
        TransactionKind::FundsMovement,
    )
    .await;
    let in_entry = transaction(
        &app,
        counterpart,
        "Transfer from checking",
        day2,
        "200",
        Nature::Inflow,
        TransactionKind::FundsMovement,
    )
    .await;
    let transfer = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transfers (id, amount, status, created_at, updated_at,            inflow_transaction_id, outflow_transaction_id)          SELECT $1, 200, 'confirmed', now(), now(),            (SELECT entryable_id FROM entries WHERE id = $3),            (SELECT entryable_id FROM entries WHERE id = $2)",
    )
    .bind(transfer)
    .bind(out_entry)
    .bind(in_entry)
    .execute(&*app.db)
    .await
    .unwrap();

    let html = activity_of(&app, checking).await;

    // Day 2's outflow is the transfer's leg, so its row links to the transfer.
    let link = format!("/transfers/{transfer}");
    assert!(day_from(&html, day2).contains(&link), "{html}");
    // Day 1 has no transfer.
    assert!(!day_from(&html, day1).contains(&link), "{html}");
}

#[tokio::test]
async fn returns_complete_activity_date_data_objects_with_all_required_fields() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let checking = identify("depository");
    checking_history(&app, checking).await;
    outflow(&app, checking, "Grocery Store", period_start(), "50").await;
    outflow(
        &app,
        checking,
        "Coffee",
        period_start() + Duration::days(2),
        "4.50",
    )
    .await;

    let html = activity_of(&app, checking).await;

    // Every day carries its long date, its number of entries, its balance and its rows. The count
    // is the number of rows the day lists, the fixture account having entries of its own.
    for date in [period_start(), period_start() + Duration::days(2)] {
        let header = header_of(&html, date);
        let from_day = day_from(&html, date);
        let list = &from_day[from_day.find("<ul>").unwrap()..];
        let rows = list[..list.find("</ul>").unwrap()]
            .matches("<li id=\"entry_")
            .count();
        assert!(rows >= 1, "{date}: {html}");
        assert!(
            header.contains(&format!("<span>{rows}</span>")),
            "{date}: {header}"
        );
        assert!(
            header.contains("<span class=\"font-medium privacy-sensitive\">"),
            "{header}"
        );
    }
}

#[tokio::test]
async fn handles_valuations_correctly_with_new_balance_schema() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let account = identify("depository");
    let day1 = period_start();
    let day2 = period_start() + Duration::days(1);
    clear_balances(&app, account).await;
    // Day 1 starts at zero with 1000 of cash; day 2 adds 70 of cash and 750 of non-cash flows,
    // and a 358.44 non-cash adjustment brings the holding to the valuation of 8500.
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', 7321.56, 1000, 0, 0, 1000, 0, 6321.56, 0, 0, 0, 0, 1, now(), now()), \
                ($1, $3, 'USD', 8500, 1070, 1000, 6321.56, 70, 0, 750, 0, 0, 358.44, 0, 1, now(), now())",
    )
    .bind(account)
    .bind(day1)
    .bind(day2)
    .execute(&*app.db)
    .await
    .unwrap();
    outflow(&app, account, "Interest payment", day2, "50").await;
    outflow(&app, account, "Interest payment", day2, "20").await;
    create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: account,
            date: day2,
            amount: Decimal::from_str("8500").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let html = activity_of(&app, account).await;

    // The day's balance is the end balance of its row, the cash and non-cash split of which the
    // schema derives.
    assert_balance(&html, day2, "$8,500.00");
}

/// The flows of one Balance row: the day's starting cash and non-cash balances, then the flows that
/// move them. The row's ends are the generated columns the feed reads.
struct Flows {
    start_cash: i64,
    start_non_cash: i64,
    cash_in: i64,
    cash_out: i64,
    non_cash_in: i64,
}

/// Writes a Balance row for an investment day with the given flows.
async fn balance_on(
    app: &SignedIn,
    account: Uuid,
    date: NaiveDate,
    balance: i64,
    cash_balance: i64,
    flows: Flows,
) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, $6, $7, $8, $9, 0, 0, 0, 0, 1, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(Decimal::from(balance))
    .bind(Decimal::from(cash_balance))
    .bind(Decimal::from(flows.start_cash))
    .bind(Decimal::from(flows.start_non_cash))
    .bind(Decimal::from(flows.cash_in))
    .bind(Decimal::from(flows.cash_out))
    .bind(Decimal::from(flows.non_cash_in))
    .execute(&*app.db)
    .await
    .unwrap();
}

/// The feed of `account`, as the activity tab reads it with the clock at now.
async fn feed_of(app: &SignedIn, account: Uuid) -> feat_entries::activity::Feed {
    feed_at(
        app.state.clone(),
        AccountContext {
            family_id: family_id(),
            account_id: account,
            query: Vec::new(),
            user_id: None,
            session_id: None,
        },
        Utc::now(),
    )
    .await
    .unwrap()
    .expect("the account belongs to the family")
}

/// Sure's `setup_test_data` for the investment account: 500 of cash on the first two days, then on
/// the third a 100 cash outflow and a 1500 non-cash inflow, so the day ends with 400 of cash and
/// 1500 of holdings. The trade and the exchange rate of Sure's setup are not written here: feat-entries
/// cannot create trades, and the balances this test reads are written directly.
async fn investment_history(app: &SignedIn, investment: Uuid) {
    clear_balances(app, investment).await;
    balance_on(
        app,
        investment,
        period_start(),
        500,
        500,
        Flows {
            start_cash: 0,
            start_non_cash: 0,
            cash_in: 500,
            cash_out: 0,
            non_cash_in: 0,
        },
    )
    .await;
    balance_on(
        app,
        investment,
        period_start() + Duration::days(1),
        500,
        500,
        Flows {
            start_cash: 500,
            start_non_cash: 0,
            cash_in: 0,
            cash_out: 0,
            non_cash_in: 0,
        },
    )
    .await;
    balance_on(
        app,
        investment,
        period_start() + Duration::days(2),
        1900,
        400,
        Flows {
            start_cash: 500,
            start_non_cash: 0,
            cash_in: 0,
            cash_out: 100,
            non_cash_in: 1500,
        },
    )
    .await;
    // Sure's "International Wire": -100 in EUR on the third day.
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: investment,
            name: "International Wire".to_string(),
            date: period_start() + Duration::days(2),
            amount: Decimal::from(100),
            nature: Nature::Inflow,
            currency: "EUR".to_string(),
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

/// Sure: test/models/account/activity_feed_data_test.rb: "returns cash and holdings data for investment accounts"
#[tokio::test]
async fn returns_cash_and_holdings_data_for_investment_accounts() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let investment = identify("investment");
    investment_history(&app, investment).await;

    let feed = feed_of(&app, investment).await;

    let day3 = feed
        .days
        .iter()
        .find(|day| day.day == period_start() + Duration::days(2));
    assert!(day3.is_some());
    let day3 = day3.unwrap();
    assert!(day3.balance_detail.is_some());
    let balance = day3.balance_detail.unwrap();
    assert_eq!(balance.end_cash_balance, Decimal::from(400));
    assert_eq!(balance.end_non_cash_balance, Decimal::from(1500));
    assert_eq!(balance.end_balance, Decimal::from(1900));
}
