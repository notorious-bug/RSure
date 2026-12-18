//! `GET /transactions`: the list, its search and filters, and pagination.

mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id, location};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::models::TransactionKind;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn date(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

async fn add(app: &SignedIn, name: &str, day: &str, amount: &str, nature: Nature) {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: name.to_string(),
            date: date(day),
            amount: Decimal::from_str(amount).unwrap(),
            nature,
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

/// Adds the two rows most tests use: an outflow (coffee) and an inflow (paycheck).
async fn seed(app: &SignedIn) {
    add(app, "Coffee shop", "2026-03-10", "4.50", Nature::Outflow).await;
    add(app, "Paycheck", "2026-03-09", "1000", Nature::Inflow).await;
}

#[tokio::test]
async fn the_list_shows_the_family_transactions_with_their_account() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let response = app.get("/transactions").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("Coffee shop"), "{html}");
    assert!(html.contains("Paycheck"), "{html}");
    assert!(html.contains("Checking Account"), "{html}");
    assert!(html.contains("$4.50"), "{html}");
}

#[tokio::test]
async fn the_search_box_narrows_the_list_by_name() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(app.get("/transactions?q%5Bsearch%5D=coffee").await).await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(!html.contains("Paycheck"), "{html}");
}

#[tokio::test]
async fn the_income_type_keeps_inflows_only() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(app.get("/transactions?q%5Btypes%5D%5B%5D=income").await).await;

    assert!(html.contains("Paycheck"), "{html}");
    assert!(!html.contains("Coffee shop"), "{html}");
}

#[tokio::test]
async fn the_date_range_keeps_rows_inside_it() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(
        app.get("/transactions?q%5Bstart_date%5D=2026-03-10&q%5Bend_date%5D=2026-03-10")
            .await,
    )
    .await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(!html.contains("Paycheck"), "{html}");
}

#[tokio::test]
async fn disabled_accounts_are_hidden_unless_the_filter_is_turned_off() {
    let app = SignedIn::new().await;
    seed(&app).await;
    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = $1")
        .bind(identify("depository"))
        .execute(&*app.db)
        .await
        .unwrap();

    let hidden = body(app.get("/transactions").await).await;
    let shown = body(
        app.get("/transactions?q%5Bactive_accounts_only%5D=false")
            .await,
    )
    .await;

    assert!(!hidden.contains("Coffee shop"), "{hidden}");
    assert!(shown.contains("Coffee shop"), "{shown}");
}

#[tokio::test]
async fn the_reconcile_filter_keeps_the_chosen_statuses() {
    let app = SignedIn::new().await;
    seed(&app).await;
    sqlx::query("UPDATE entries SET reconciled_status = 'reconciled' WHERE name = 'Coffee shop'")
        .execute(&*app.db)
        .await
        .unwrap();

    let html = body(
        app.get("/transactions?q%5Breconcile_status%5D%5B%5D=reconciled")
            .await,
    )
    .await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(!html.contains("Paycheck"), "{html}");
}

#[tokio::test]
async fn the_reconcile_filter_skips_synced_accounts() {
    let app = SignedIn::new().await;
    seed(&app).await;
    sqlx::query("UPDATE entries SET reconciled_status = 'reconciled' WHERE name = 'Coffee shop'")
        .execute(&*app.db)
        .await
        .unwrap();
    // A bank link makes the account synced, whatever the entries' own status says.
    sqlx::query(
        "INSERT INTO account_providers (id, account_id, created_at, provider_id, provider_type, updated_at) \
         VALUES ($1, $2, now(), $3, 'SimplefinAccount', now())",
    )
    .bind(Uuid::new_v4())
    .bind(identify("depository"))
    .bind(Uuid::new_v4())
    .execute(&*app.db)
    .await
    .unwrap();

    let html = body(
        app.get("/transactions?q%5Breconcile_status%5D%5B%5D=reconciled")
            .await,
    )
    .await;

    assert!(!html.contains("Coffee shop"), "{html}");
}

#[tokio::test]
async fn the_search_also_matches_the_notes() {
    let app = SignedIn::new().await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Amazon".to_string(),
            date: date("2026-03-11"),
            amount: Decimal::from_str("30").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: Some("Birthday gift".to_string()),
            excluded: false,
        },
    )
    .await
    .unwrap();

    let html = body(app.get("/transactions?q%5Bsearch%5D=birthday").await).await;

    assert!(html.contains("Amazon"), "{html}");
}

#[tokio::test]
async fn the_uncategorized_bucket_keeps_budget_transfers_but_not_funds_movement() {
    let app = SignedIn::new().await;
    for (name, kind) in [
        ("Loan installment", TransactionKind::LoanPayment),
        ("Savings move", TransactionKind::FundsMovement),
        ("Card payment", TransactionKind::CcPayment),
    ] {
        create_transaction(
            &app.state,
            family_id(),
            NewTransaction {
                account_id: identify("depository"),
                name: name.to_string(),
                date: date("2026-03-12"),
                amount: Decimal::from_str("20").unwrap(),
                nature: Nature::Outflow,
                currency: "USD".to_string(),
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

    let html = body(
        app.get("/transactions?q%5Bcategories%5D%5B%5D=__uncategorized__")
            .await,
    )
    .await;

    assert!(html.contains("Loan installment"), "{html}");
    assert!(!html.contains("Savings move"), "{html}");
    assert!(!html.contains("Card payment"), "{html}");
}

#[tokio::test]
async fn the_transfer_type_keeps_investment_contributions_and_expense_drops_them() {
    let app = SignedIn::new().await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Brokerage top-up".to_string(),
            date: date("2026-03-13"),
            amount: Decimal::from_str("200").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::InvestmentContribution,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();

    let transfers = body(app.get("/transactions?q%5Btypes%5D%5B%5D=transfer").await).await;
    let expenses = body(app.get("/transactions?q%5Btypes%5D%5B%5D=expense").await).await;

    assert!(transfers.contains("Brokerage top-up"), "{transfers}");
    assert!(!expenses.contains("Brokerage top-up"), "{expenses}");
}

#[tokio::test]
async fn totals_leave_out_entries_dated_after_today() {
    let app = SignedIn::new().await;
    add(&app, "Coffee shop", "2026-03-10", "4.50", Nature::Outflow).await;
    let filters = feat_entries::index::Filters::from_pairs(&[]);
    let today = date("2026-12-08");
    let before = feat_entries::index::totals(&app.state, family_id(), &filters, "USD", today)
        .await
        .unwrap();

    add(&app, "Future bill", "2030-01-01", "100", Nature::Outflow).await;
    let after = feat_entries::index::totals(&app.state, family_id(), &filters, "USD", today)
        .await
        .unwrap();

    assert_eq!(after.expense, before.expense);
}

#[tokio::test]
async fn search_merchant_names_matches_the_merchant_only_when_asked() {
    let app = SignedIn::new().await;
    let merchant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) \
         VALUES ($1, $2, 'Blue Bottle', 'FamilyMerchant', now(), now())",
    )
    .bind(merchant)
    .bind(family_id())
    .execute(&*app.db)
    .await
    .unwrap();
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Morning run".to_string(),
            date: date("2026-03-14"),
            amount: Decimal::from_str("4.50").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: Some(merchant),
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
    let mut filters = feat_entries::index::Filters::from_pairs(&[]);
    filters.search = "blue".to_string();
    let today = date("2026-12-08");

    let by_name = feat_entries::index::totals(&app.state, family_id(), &filters, "USD", today)
        .await
        .unwrap();
    filters.search_merchant_names = true;
    let by_merchant = feat_entries::index::totals(&app.state, family_id(), &filters, "USD", today)
        .await
        .unwrap();

    assert_eq!(by_name.expense, Decimal::ZERO);
    assert_eq!(by_merchant.expense, Decimal::from_str("4.50").unwrap());
}

#[tokio::test]
async fn pagination_moves_the_oldest_rows_to_the_next_page() {
    let app = SignedIn::new().await;
    seed(&app).await;
    // Eleven rows in all: at the default size of 10 the oldest one goes to page 2.
    for day in 1..=9 {
        add(
            &app,
            &format!("Filler {day}"),
            &format!("2026-02-0{day}"),
            "1",
            Nature::Outflow,
        )
        .await;
    }
    add(&app, "Oldest entry", "2026-01-01", "2", Nature::Outflow).await;

    let first = body(app.get("/transactions").await).await;
    let second = body(app.get("/transactions?page=2").await).await;

    assert!(first.contains("Coffee shop"), "{first}");
    assert!(!first.contains("Oldest entry"), "{first}");
    assert!(second.contains("Oldest entry"), "{second}");
    assert!(!second.contains("Coffee shop"), "{second}");
    assert!(
        first.contains("page=2"),
        "the first page links to the next one: {first}"
    );
}

#[tokio::test]
async fn an_unsupported_per_page_falls_back_to_the_default() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(app.get("/transactions?per_page=7").await).await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(html.contains("Paycheck"), "{html}");
}

#[tokio::test]
async fn tax_advantaged_accounts_stay_out_of_the_totals_but_stay_listed() {
    let app = SignedIn::new().await;
    seed(&app).await;
    // An HSA is a tax-advantaged depository, so its money is left out of the totals.
    sqlx::query(
        "UPDATE depositories SET subtype = 'hsa' \
         WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(identify("depository"))
    .execute(&*app.db)
    .await
    .unwrap();

    let html = body(app.get("/transactions?q%5Btypes%5D%5B%5D=expense").await).await;

    assert!(html.contains("Coffee shop"), "{html}");
    assert!(
        html.contains("$0.00"),
        "the expense total excludes the HSA: {html}"
    );
}

#[tokio::test]
async fn the_totals_count_only_the_filtered_money_in_the_family_currency() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(app.get("/transactions?q%5Btypes%5D%5B%5D=expense").await).await;

    assert!(html.contains("$4.50"), "{html}");
    assert!(
        html.contains("$0.00"),
        "the income total is zero for expenses only: {html}"
    );
}

#[tokio::test]
async fn an_active_filter_shows_a_badge_and_a_clear_link() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let html = body(app.get("/transactions?q%5Bsearch%5D=coffee").await).await;

    assert!(html.contains("rounded-full"), "{html}");
    assert!(html.contains("Clear filters"), "{html}");
    let restored = app.get("/transactions").await;
    assert_eq!(restored.status(), StatusCode::FOUND);
    let restored = body(app.get(&location(&restored)).await).await;
    assert!(!restored.contains("Paycheck"), "{restored}");

    let cleared = app
        .send(Method::DELETE, "/transactions/clear_filter", "")
        .await;
    assert_eq!(cleared.status(), StatusCode::SEE_OTHER);
    let unfiltered = body(app.get(&location(&cleared)).await).await;
    assert!(!unfiltered.contains("Clear filters"), "{unfiltered}");
    assert!(unfiltered.contains("Paycheck"), "{unfiltered}");
}

#[tokio::test]
async fn rows_show_their_category_and_merchant() {
    let app = SignedIn::new().await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Groceries run".to_string(),
            date: date("2026-03-10"),
            amount: Decimal::from_str("30").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: Some(identify("food_and_drink")),
            merchant_id: Some(identify("amazon")),
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
    let category: String = sqlx::query_scalar("SELECT name FROM categories WHERE id = $1")
        .bind(identify("food_and_drink"))
        .fetch_one(&*app.db)
        .await
        .unwrap();
    let merchant: String = sqlx::query_scalar("SELECT name FROM merchants WHERE id = $1")
        .bind(identify("amazon"))
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let html = body(app.get("/transactions?q%5Bsearch%5D=groceries").await).await;

    // Askama escapes "&" as "&#38;", so compare the rendered row text directly.
    assert_eq!(category, "Food & Drink");
    assert_eq!(merchant, "Amazon");
    assert!(
        html.contains(
            "2026-03-10 &middot; Checking Account &middot; Food &#38; Drink &middot; Amazon"
        ),
        "{html}"
    );
}

#[tokio::test]
async fn the_account_type_and_date_filters_sit_in_a_popover() {
    let app = SignedIn::new().await;

    let html = body(app.get("/transactions").await).await;

    assert!(html.contains("<details"), "{html}");
    assert!(html.contains("<summary"), "{html}");
    assert!(html.contains("src=\"/transactions/filters"), "{html}");
    assert!(html.contains("loading=\"lazy\""), "{html}");
    assert!(!html.contains("<select name=\"q[accounts][]\""), "{html}");
    let menu = body(app.get("/transactions/filters").await).await;
    assert!(menu.contains("name=\"q[accounts][]\""), "{menu}");
    assert!(menu.contains("name=\"q[types][]\""), "{menu}");
    assert!(menu.contains("name=\"q[start_date]\""), "{menu}");
}

#[tokio::test]
async fn the_amount_filter_keeps_rows_whose_absolute_amount_matches() {
    let app = SignedIn::new().await;
    seed(&app).await;

    let equal = body(
        app.get("/transactions?q%5Bamount%5D=4.50&q%5Bamount_operator%5D=equal")
            .await,
    )
    .await;
    let greater = body(
        app.get("/transactions?q%5Bamount%5D=100&q%5Bamount_operator%5D=greater")
            .await,
    )
    .await;

    assert!(equal.contains("Coffee shop"), "{equal}");
    assert!(!greater.contains("Coffee shop"), "{greater}");
}

#[tokio::test]
async fn the_category_filter_matches_a_named_category_or_the_uncategorized_bucket() {
    let app = SignedIn::new().await;
    seed(&app).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Dinner out".to_string(),
            date: date("2026-03-11"),
            amount: Decimal::from_str("20").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: Some(identify("food_and_drink")),
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();

    let named = body(
        app.get("/transactions?q%5Bcategories%5D%5B%5D=Food%20%26%20Drink")
            .await,
    )
    .await;
    let uncategorized = body(
        app.get("/transactions?q%5Bcategories%5D%5B%5D=__uncategorized__")
            .await,
    )
    .await;

    assert!(named.contains("Dinner out"), "{named}");
    assert!(!named.contains("Coffee shop"), "{named}");
    assert!(uncategorized.contains("Coffee shop"), "{uncategorized}");
    assert!(!uncategorized.contains("Dinner out"), "{uncategorized}");
}

#[tokio::test]
async fn the_merchant_filter_matches_a_named_merchant_or_no_merchant() {
    let app = SignedIn::new().await;
    seed(&app).await;
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Online order".to_string(),
            date: date("2026-03-12"),
            amount: Decimal::from_str("15").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: Some(identify("amazon")),
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();

    let named = body(app.get("/transactions?q%5Bmerchants%5D%5B%5D=Amazon").await).await;
    let none = body(
        app.get("/transactions?q%5Bmerchants%5D%5B%5D=__no_merchant__")
            .await,
    )
    .await;

    assert!(named.contains("Online order"), "{named}");
    assert!(!named.contains("Coffee shop"), "{named}");
    assert!(none.contains("Coffee shop"), "{none}");
    assert!(!none.contains("Online order"), "{none}");

    let picker = body(
        app.get("/transactions/merchant_filter?merchants%5B%5D=Amazon")
            .await,
    )
    .await;
    assert!(picker.contains("id=\"merchant_filter_options\""));
    assert!(picker.contains("value=\"Amazon\" checked"));
    assert!(picker.contains("value=\"__no_merchant__\""));
}

#[tokio::test]
async fn multiple_matching_tags_count_each_transaction_once() {
    let app = SignedIn::new().await;
    seed(&app).await;
    sqlx::query(
        "WITH added AS (
             INSERT INTO tags (family_id, name, color, created_at, updated_at)
             VALUES ($1, 'Morning', '#000000', now(), now()),
                    ($1, 'Drinks', '#000000', now(), now())
             RETURNING id
         )
         INSERT INTO taggings (tag_id, taggable_id, taggable_type, created_at, updated_at)
         SELECT added.id, e.entryable_id, 'Transaction', now(), now()
         FROM added CROSS JOIN entries e WHERE e.name = 'Coffee shop'",
    )
    .bind(family_id())
    .execute(&*app.db)
    .await
    .unwrap();

    let tagged = body(
        app.get("/transactions?q%5Btags%5D%5B%5D=Morning&q%5Btags%5D%5B%5D=Drinks")
            .await,
    )
    .await;
    assert!(tagged.contains("Coffee shop"));
    assert!(!tagged.contains("Paycheck"));
    assert!(tagged.contains("$4.50"));
    assert!(!tagged.contains("$9.00"));

    let untagged = body(
        app.get("/transactions?q%5Btags%5D%5B%5D=__untagged__")
            .await,
    )
    .await;
    assert!(untagged.contains("Paycheck"));
    assert!(!untagged.contains("Coffee shop"));
}

#[tokio::test]
async fn the_list_needs_a_signed_in_user() {
    let app = SignedIn::new().await;

    let response = app.get_anonymously("/transactions").await;

    assert_ne!(response.status(), StatusCode::OK);
}
