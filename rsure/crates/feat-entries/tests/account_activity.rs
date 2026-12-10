//! The account page's activity tab, rendered through the account-tab hook the way feat-accounts
//! renders it. It lists the account's transactions and balance updates, and nothing from another
//! family.

mod common;

use chrono::NaiveDate;
use common::{SignedIn, family_id, other_family_id};
use feat_entries::service::{
    Nature, NewTransaction, NewValuation, create_transaction, create_valuation,
};
use kernel::hooks::AccountContext;
use kernel::models::{AccountableType, TransactionKind};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;

async fn activity_html(app: &SignedIn, family: uuid::Uuid) -> String {
    let tabs = app.state.hooks.account_tabs(AccountableType::Depository);
    let tab = tabs
        .into_iter()
        .find(|tab| tab.key == "activity")
        .expect("the activity tab is registered for depositories");
    tab.render(
        app.state.clone(),
        AccountContext {
            family_id: family,
            account_id: identify("depository"),
            query: Vec::new(),
            user_id: None,
            session_id: None,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn the_activity_tab_lists_the_accounts_transactions_and_balance_updates() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Coffee shop".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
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
    create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 4, 4).unwrap(),
            amount: Decimal::from_str("900").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();

    let html = activity_html(&app, family_id()).await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(html.contains("-$4.50"), "{html}");
    // Days are headed by the long date (Sure's `I18n.l(date, format: :long)`), with the
    // count of entries that day.
    assert!(html.contains("April 04, 2026"), "{html}");
    assert!(html.contains("March 10, 2026"), "{html}");
    assert!(html.contains("/transactions/"), "{html}");
}

/// The activity tab rendered with the account page's query pairs.
async fn activity_with(app: &SignedIn, query: &[(&str, &str)]) -> String {
    let tabs = app.state.hooks.account_tabs(AccountableType::Depository);
    let tab = tabs
        .into_iter()
        .find(|tab| tab.key == "activity")
        .expect("the activity tab is registered for depositories");
    tab.render(
        app.state.clone(),
        AccountContext {
            family_id: family_id(),
            account_id: identify("depository"),
            query: query
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            user_id: None,
            session_id: None,
        },
    )
    .await
    .unwrap()
}

/// Writes the balance row Balance::Materializer writes for `date`: the day ends at `end`.
async fn balance_row(app: &SignedIn, date: NaiveDate, end: Decimal) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, \
           start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, \
           non_cash_inflows, non_cash_outflows, cash_adjustments, non_cash_adjustments, \
           net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $3, 0, 0, $3, 0, 0, 0, 0, 0, 0, 1, now(), now())",
    )
    .bind(identify("depository"))
    .bind(date)
    .bind(end)
    .execute(&*app.db)
    .await
    .unwrap();
}

async fn outflow(app: &SignedIn, name: &str, date: NaiveDate, amount: &str) {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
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

#[tokio::test]
async fn a_day_shows_its_end_of_day_balance_from_the_balance_row() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let day = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    balance_row(&app, day, Decimal::from_str("1100").unwrap()).await;
    outflow(&app, "Coffee shop", day, "4.50").await;

    let html = activity_with(&app, &[]).await;

    assert!(html.contains("$1,100.00"), "{html}");
}

#[tokio::test]
async fn a_day_with_no_balance_row_falls_back_to_zero() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    outflow(
        &app,
        "Coffee shop",
        NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
        "4.50",
    )
    .await;

    let html = activity_with(&app, &[]).await;

    assert!(html.contains("$0.00"), "{html}");
    assert!(!html.contains("Projected"), "{html}");
}

#[tokio::test]
async fn a_scheduled_day_is_projected_from_the_current_balance() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    sqlx::query("UPDATE accounts SET balance = 1000 WHERE id = $1")
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    let scheduled = kernel::period::today_in("") + chrono::Duration::days(5);
    outflow(&app, "Scheduled bill", scheduled, "150").await;

    let html = activity_with(&app, &[]).await;

    assert!(html.contains("$850.00"), "{html}");
    assert!(html.contains("Projected"), "{html}");
}

#[tokio::test]
async fn a_scheduled_day_with_its_own_balance_row_shows_that_row() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    sqlx::query("UPDATE accounts SET balance = 1000 WHERE id = $1")
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    let scheduled = kernel::period::today_in("") + chrono::Duration::days(5);
    outflow(&app, "Scheduled bill", scheduled, "150").await;
    balance_row(&app, scheduled, Decimal::from_str("700").unwrap()).await;

    let html = activity_with(&app, &[]).await;

    assert!(html.contains("$700.00"), "{html}");
    assert!(!html.contains("Projected"), "{html}");
}

#[tokio::test]
async fn the_feed_pages_ten_entries_by_default() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    for day in 1..=12 {
        outflow(
            &app,
            &format!("Day {day:02}"),
            NaiveDate::from_ymd_opt(2026, 3, day).unwrap(),
            "1",
        )
        .await;
    }

    let first = activity_with(&app, &[]).await;
    let second = activity_with(&app, &[("page", "2")]).await;

    assert!(first.contains("Day 12"), "{first}");
    assert!(!first.contains("Day 02"), "{first}");
    assert!(first.contains("page=2"), "{first}");
    assert!(second.contains("Day 02"), "{second}");
    assert!(!second.contains("Day 12"), "{second}");
}

#[tokio::test]
async fn a_per_page_choice_changes_the_page_size() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    for day in 1..=12 {
        outflow(
            &app,
            &format!("Day {day:02}"),
            NaiveDate::from_ymd_opt(2026, 3, day).unwrap(),
            "1",
        )
        .await;
    }

    let html = activity_with(&app, &[("per_page", "20")]).await;

    assert!(html.contains("Day 02"), "{html}");
}

#[tokio::test]
async fn a_linked_accounts_balance_updates_are_hidden_unless_asked_for() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    create_valuation(
        &app.state,
        family_id(),
        NewValuation {
            account_id: identify("depository"),
            date: NaiveDate::from_ymd_opt(2026, 3, 20).unwrap(),
            amount: Decimal::from_str("880").unwrap(),
            currency: "USD".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO account_providers (id, account_id, created_at, provider_id, provider_type, updated_at) \
         VALUES ($1, $2, now(), $3, 'SimplefinAccount', now())",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(identify("depository"))
    .bind(uuid::Uuid::new_v4())
    .execute(&*app.db)
    .await
    .unwrap();

    let hidden = activity_with(&app, &[]).await;
    let shown = activity_with(&app, &[("q[balance_updates]", "show")]).await;

    assert!(!hidden.contains("/valuations/"), "{hidden}");
    assert!(shown.contains("/valuations/"), "{shown}");
}

/// Sure's `totals_by_currency` for a day: one group per currency in the order the rows show them,
/// transfers left out of the sums but their currency kept, and negated as the feed reads them.
#[tokio::test]
async fn a_day_groups_its_totals_by_currency_and_leaves_out_transfers() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let day = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    // Created oldest first, so the newest (GBP) row leads the day as Sure's order does.
    for (name, currency, kind, amount) in [
        ("Refund", "USD", TransactionKind::Standard, "-5"),
        ("Card", "EUR", TransactionKind::CcPayment, "300"),
        ("Lunch", "EUR", TransactionKind::Standard, "20"),
        ("Move", "GBP", TransactionKind::FundsMovement, "100"),
    ] {
        create_transaction(
            &app.state,
            family_id(),
            NewTransaction {
                account_id: identify("depository"),
                name: name.to_string(),
                date: day,
                amount: Decimal::from_str(amount).unwrap(),
                nature: Nature::Outflow,
                currency: currency.to_string(),
                kind,
                category_id: None,
                merchant_id: None,
                notes: None,
                excluded: false,
            },
        )
        .await
        .unwrap();
    }

    let html = activity_with(&app, &[]).await;

    let gbp = html
        .find("<span>£0.00</span>")
        .unwrap_or_else(|| panic!("{html}"));
    let eur = html
        .find("<span>-€20.00</span>")
        .unwrap_or_else(|| panic!("{html}"));
    let usd = html
        .find("<span>$5.00</span>")
        .unwrap_or_else(|| panic!("{html}"));
    assert!(gbp < eur && eur < usd, "{html}");
}

/// Offsetting standard rows in one currency still show that currency's group, at zero.
#[tokio::test]
async fn offsetting_rows_keep_their_currency_group() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let day = NaiveDate::from_ymd_opt(2026, 3, 11).unwrap();
    for (name, amount) in [("Refund", "-20"), ("Charge", "20")] {
        create_transaction(
            &app.state,
            family_id(),
            NewTransaction {
                account_id: identify("depository"),
                name: name.to_string(),
                date: day,
                amount: Decimal::from_str(amount).unwrap(),
                nature: Nature::Outflow,
                currency: "GBP".to_string(),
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

    let html = activity_with(&app, &[]).await;

    assert!(html.contains("<span>£0.00</span>"), "{html}");
}

/// "Today" is the family's local date (Pacific/Auckland is a day ahead of UTC here), so the day
/// that is today locally is not projected. A UTC today would project it at $960.00.
#[tokio::test]
async fn the_projection_starts_after_the_familys_local_today() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    sqlx::query("UPDATE families SET timezone = 'Pacific/Auckland' WHERE id = $1")
        .bind(family_id())
        .execute(&*app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET balance = 1000 WHERE id = $1")
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();
    outflow(
        &app,
        "Local today bill",
        NaiveDate::from_ymd_opt(2026, 3, 11).unwrap(),
        "40",
    )
    .await;
    outflow(
        &app,
        "Next bill",
        NaiveDate::from_ymd_opt(2026, 3, 12).unwrap(),
        "150",
    )
    .await;
    let now = chrono::DateTime::parse_from_rfc3339("2026-03-10T23:30:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);

    let html = feat_entries::activity::render_at(
        app.state.clone(),
        AccountContext {
            family_id: family_id(),
            account_id: identify("depository"),
            query: Vec::new(),
            user_id: None,
            session_id: None,
        },
        now,
    )
    .await
    .unwrap();

    assert!(html.contains("$850.00"), "{html}");
    assert!(!html.contains("$960.00"), "{html}");
    assert!(html.contains("$0.00"), "{html}");
}

#[tokio::test]
async fn the_activity_tab_shows_nothing_of_another_family() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Coffee shop".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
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

    let html = activity_html(&app, other_family_id()).await;

    assert!(!html.contains("Coffee shop"), "{html}");
}

#[tokio::test]
async fn show_points_an_unmatched_transaction_with_a_counterpart_to_the_transfer_matcher() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let date = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    let outflow = create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Hint outflow".to_string(),
            date,
            amount: Decimal::from(500),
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
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("credit_card"),
            name: "Hint inflow".to_string(),
            date,
            amount: Decimal::from(500),
            nature: Nature::Inflow,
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

    let html = activity_html(&app, family_id()).await;

    let link = format!(r#"href="/transactions/{outflow}/transfer_match/new""#);
    assert!(html.contains(&link), "{html}");
    assert!(html.contains("Transfer?"), "{html}");
}

#[tokio::test]
async fn a_leg_of_a_pending_transfer_shows_the_transfer_match_partial() {
    let app = SignedIn::with_hooks(feat_entries::register_hooks).await;
    let html = activity_html(&app, family_id()).await;
    let id = format!("transfer_match_{}", identify("transfer_out"));
    assert!(
        html.contains(&format!("id=\"{id}\"")),
        "partial missing: {id}"
    );
    assert!(html.contains("transfer-match-pill"), "pending pill missing");
}
