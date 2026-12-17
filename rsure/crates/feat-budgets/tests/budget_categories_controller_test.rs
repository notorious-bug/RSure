//! Port of Sure's `BudgetCategoriesControllerTest` (`test/controllers/budget_categories_controller_test.rb`).
//!
//! Ported (17 of the 18 tests of the first class): the index privacy markup, the show drawer's
//! localized dates and drill-down, the update and rollover flows, and the move flow's success,
//! refusals and rollover recompute.
//!
//! Ported in part:
//! - "view all transactions lists only what the drill-down counts": the drawer half. The link it
//!   follows goes to `/transactions?q[budget_id]=...`, and `feat_entries` does not implement the
//!   `budget_id` filter of the transactions list, so the list half is not asserted.
//!
//! Skipped, with the reason on each:
//! - "show and update do not leak another member's personal budget category": personal budgets
//!   (`personal_budgets`, `Budget.find_or_bootstrap(..., user:)`) are not ported.
//! - The three `BudgetCategoriesControllerSharingTest` tests: they use `BudgetShare`, which is not
//!   ported.
mod common;
mod web_support;

use chrono::{Datelike, Months, NaiveDate, Utc};
use common::{dec, label};
use feat_budgets::budget::{Budget, date_to_param};
use feat_budgets::budget_category::{
    set_rollover_enabled, uncategorized_id, update_budgeted_spending,
};
use feat_budgets::family::FamilyInfo;
use feat_budgets::records::{BudgetAmounts, find_or_bootstrap, update_amounts};
use feat_budgets::rollover::shared_cache;
use kernel::db::Db;
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use uuid::Uuid;
use web_support::{
    ADMIN, SignedIn, body, budget_category_spending, document, dylan_family, empty_family, form,
    insert_budget, insert_budget_category, select_attr, select_count, select_links, select_texts,
    status,
};

use axum::http::{Method, StatusCode};

/// The `Accept` header Turbo sends with form submissions.
const TURBO: (&str, &str) = ("Accept", "text/vnd.turbo-stream.html");

/// The first day of the current month, the start of `budgets(:one)`.
fn this_month() -> NaiveDate {
    let today = Utc::now().date_naive();
    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap()
}

/// The first day of the month before this one.
fn previous_month() -> NaiveDate {
    this_month().checked_sub_months(Months::new(1)).unwrap()
}

/// `budget_budget_categories_path(budgets(:one))`.
fn wizard_path() -> String {
    format!("/budgets/{}/budget_categories", date_to_param(this_month()))
}

/// `budget_budget_category_path(budgets(:one), line)`.
fn line_path(line: Uuid) -> String {
    format!("{}/{line}", wizard_path())
}

/// The drawer of a line in March 2026, the month the drilldown tests move `budgets(:one)` to.
fn march_line_path(line: Uuid) -> String {
    let march = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    format!("/budgets/{}/budget_categories/{line}", date_to_param(march))
}

/// `budget_move_budget_categories_path(budgets(:one))`.
fn move_path() -> String {
    format!("{}/move", wizard_path())
}

/// `Category.create! name:, parent:, color:, lucide_icon:, family:` (the defaults are Sure's).
async fn category(
    db: &Db,
    family: Uuid,
    name: &str,
    parent: Option<Uuid>,
    color: &str,
    icon: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(name)
    .bind(color)
    .bind(icon)
    .bind(parent)
    .fetch_one(db)
    .await
    .expect("category inserted")
}

/// A transaction of `amount` in `category` on `date`, in `account`.
async fn insert_entry(
    db: &Db,
    account: Uuid,
    category: Uuid,
    date: NaiveDate,
    amount: i64,
    name: &str,
) {
    insert_entry_in(
        db,
        account,
        Some(category),
        date,
        amount,
        name,
        serde_json::json!({}),
    )
    .await;
}

/// `create_transaction(account:, category:, date:, amount:, name:)` with the transaction's `extra`.
async fn insert_entry_in(
    db: &Db,
    account: Uuid,
    category: Option<Uuid>,
    date: NaiveDate,
    amount: i64,
    name: &str,
    extra: serde_json::Value,
) {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, kind, extra, created_at, updated_at) \
         VALUES ($1, 'standard', $2, now(), now()) RETURNING id",
    )
    .bind(category)
    .bind(extra)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', false, 'Transaction', $5, now(), now())",
    )
    .bind(account)
    .bind(name)
    .bind(date)
    .bind(Decimal::from(amount))
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry inserted");
}

/// `@family.auto_match_transfers!` followed by `Transfer.pending.find_each(&:confirm!)`.
async fn match_and_confirm_transfers(db: &Db, family: Uuid) {
    feat_transfers::auto_match::auto_match_transfers(
        db,
        family,
        None,
        feat_transfers::candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto matching runs");
    let pending: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM transfers WHERE status = 'pending'")
            .fetch_all(db)
            .await
            .expect("pending transfers");
    for id in pending {
        let mut conn = db.acquire().await.expect("a connection");
        feat_transfers::model::confirm(&mut conn, id)
            .await
            .expect("transfer confirmed");
    }
}

/// `@budget.reload.allocated_spending`.
async fn allocated_spending(db: &Db, family: Uuid, budget: Uuid) -> Decimal {
    let family = FamilyInfo::load(db, family, Utc::now().date_naive())
        .await
        .expect("family info");
    Budget::load(db, &family, budget)
        .await
        .expect("budget loaded")
        .allocated_spending()
}

/// The rollover choice and the rolled-over amount of a line (`COALESCE` reads NULL as zero).
async fn rollover_of(db: &Db, line: Uuid) -> (bool, Decimal) {
    sqlx::query_as(
        "SELECT rollover_enabled, COALESCE(rolled_over_amount, 0) FROM budget_categories WHERE id = $1",
    )
    .bind(line)
    .fetch_one(db)
    .await
    .expect("line found")
}

/// Sets the `budget_category_move` form for a move of `amount` from `from` to `to`.
fn move_form(from: Uuid, to: Uuid, amount: &str) -> String {
    form(&[
        ("from_id", &from.to_string()),
        ("to_id", &to.to_string()),
        ("budget_category_move[amount]", amount),
    ])
}

/// The fixture state every test starts from: Dylan's current budget with a parent category and
/// two subcategories allocated 500, 100 and 50.
struct Setup {
    browser: SignedIn,
    family: Uuid,
    budget: Uuid,
    parent: Uuid,
    parent_line: Uuid,
    electric_line: Uuid,
    water_line: Uuid,
}

async fn setup() -> Setup {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let family = dylan_family();
    let budget = label("one");
    let parent = category(
        db,
        family,
        "Bills controller test",
        None,
        "#4da568",
        "house",
    )
    .await;
    let electric = category(
        db,
        family,
        "Electric controller test",
        Some(parent),
        "#6172F3",
        "shapes",
    )
    .await;
    let water = category(
        db,
        family,
        "Water controller test",
        Some(parent),
        "#6172F3",
        "shapes",
    )
    .await;
    let parent_line = insert_budget_category(db, budget, parent, dec("500")).await;
    let electric_line = insert_budget_category(db, budget, electric, dec("100")).await;
    let water_line = insert_budget_category(db, budget, water, dec("50")).await;
    Setup {
        browser,
        family,
        budget,
        parent,
        parent_line,
        electric_line,
        water_line,
    }
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "index marks budget form values as privacy-sensitive"
#[tokio::test]
async fn index_marks_budget_form_values_as_privacy_sensitive() {
    let s = setup().await;
    let response = s.browser.get(&wizard_path()).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let doc = document(&html);
    let parent_form = format!("#form_budget_category_{}", s.parent_line);
    let uncategorized_form = format!("#uncategorized_budget_category_form_budget_{}", s.budget);

    assert!(
        select_count(
            &doc,
            &format!(
                "{parent_form} .privacy-sensitive.privacy-sensitive-interactive input#budgeted_spending_budget_category_{}",
                s.parent_line
            ),
        ) > 0
    );
    assert!(
        select_texts(
            &doc,
            &format!("{parent_form} p.text-secondary.privacy-sensitive")
        )
        .iter()
        .any(|text| text.contains("/m avg"))
    );
    assert!(
        select_count(
            &doc,
            &format!("{uncategorized_form} .privacy-sensitive input[name='uncategorized']")
        ) > 0
    );
    assert!(
        select_texts(
            &doc,
            &format!("{uncategorized_form} p.text-secondary.privacy-sensitive")
        )
        .iter()
        .any(|text| text.contains("/m avg"))
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "show localizes the abbreviated budget month and recent transaction dates"
#[tokio::test]
async fn show_localizes_the_abbreviated_budget_month_and_recent_transaction_dates() {
    let s = setup().await;
    let db = &*s.browser.db;
    sqlx::query("UPDATE users SET locale = 'de' WHERE id = $1")
        .bind(label(ADMIN))
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE budgets SET start_date = $1, end_date = $2 WHERE id = $3")
        .bind(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap())
        .bind(NaiveDate::from_ymd_opt(2026, 3, 31).unwrap())
        .bind(s.budget)
        .execute(db)
        .await
        .unwrap();
    let account = label("depository");
    insert_entry(
        db,
        account,
        s.parent,
        NaiveDate::from_ymd_opt(2026, 3, 7).unwrap(),
        42,
        "Synthetic March expense",
    )
    .await;

    // The test router does not mount kernel's `localize` middleware, so the request's locale is
    // set here, as that middleware would set it.
    let response = kernel::i18n::scope("de", s.browser.get(&march_line_path(s.parent_line))).await;
    assert_eq!(status(&response), StatusCode::OK);
    let doc = document(&body(response).await);
    let dts = select_texts(&doc, "dt");
    assert!(
        dts.iter().any(|text| text == "Ausgaben Mär 2026"),
        "{dts:?}"
    );
    let dates = select_texts(&doc, "p.text-secondary.text-xs.uppercase");
    assert!(dates.iter().any(|text| text == "7. Mär"), "{dates:?}");
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "show preserves the abbreviated English budget month"
#[tokio::test]
async fn show_preserves_the_abbreviated_english_budget_month() {
    let s = setup().await;
    let db = &*s.browser.db;
    sqlx::query("UPDATE users SET locale = 'en' WHERE id = $1")
        .bind(label(ADMIN))
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE budgets SET start_date = $1, end_date = $2 WHERE id = $3")
        .bind(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap())
        .bind(NaiveDate::from_ymd_opt(2026, 3, 31).unwrap())
        .bind(s.budget)
        .execute(db)
        .await
        .unwrap();

    let response = s.browser.get(&march_line_path(s.parent_line)).await;
    assert_eq!(status(&response), StatusCode::OK);
    let dts = select_texts(&document(&body(response).await), "dt");
    assert!(
        dts.iter().any(|text| text == "Mar 2026 spending"),
        "{dts:?}"
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "updating a subcategory adjusts the parent budget by the same delta"
#[tokio::test]
async fn updating_a_subcategory_adjusts_the_parent_budget_by_the_same_delta() {
    let s = setup().await;
    let db = &*s.browser.db;
    let before = budget_category_spending(db, s.parent_line).await;
    assert_eq!(before, dec("500"));

    let response = s
        .browser
        .send_with(
            Method::PATCH,
            &line_path(s.electric_line),
            &form(&[("budget_category[budgeted_spending]", "150")]),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("550")
    );
    let html = body(response).await;
    assert!(html.contains(&format!("form_budget_category_{}", s.parent_line)));
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "manual parent budget remains on top of subcategory changes"
#[tokio::test]
async fn manual_parent_budget_remains_on_top_of_subcategory_changes() {
    let s = setup().await;
    let db = &*s.browser.db;
    sqlx::query("UPDATE budget_categories SET budgeted_spending = 900 WHERE id = $1")
        .bind(s.parent_line)
        .execute(db)
        .await
        .unwrap();

    s.browser
        .send_with(
            Method::PATCH,
            &line_path(s.water_line),
            &form(&[("budget_category[budgeted_spending]", "125")]),
            &[TURBO],
        )
        .await;

    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("975")
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "sibling subcategory budget form rerenders without a max allocation cap"
#[tokio::test]
async fn sibling_subcategory_budget_form_rerenders_without_a_max_allocation_cap() {
    let s = setup().await;
    let response = s
        .browser
        .send_with(
            Method::PATCH,
            &line_path(s.electric_line),
            &form(&[("budget_category[budgeted_spending]", "125")]),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let doc = document(&body(response).await);
    let input = format!("input#budgeted_spending_budget_category_{}", s.water_line);
    assert_eq!(select_count(&doc, &input), 1);
    assert_eq!(select_attr(&doc, &input, "max"), None);
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "clearing a subcategory budget switches it back to shared and lowers the parent"
#[tokio::test]
async fn clearing_a_subcategory_budget_switches_it_back_to_shared_and_lowers_the_parent() {
    let s = setup().await;
    let db = &*s.browser.db;

    s.browser
        .send_with(
            Method::PATCH,
            &line_path(s.electric_line),
            &form(&[("budget_category[budgeted_spending]", "")]),
            &[TURBO],
        )
        .await;

    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("400")
    );
    assert_eq!(
        budget_category_spending(db, s.electric_line).await,
        Decimal::ZERO
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "toggling rollover persists and recomputes the chain"
#[tokio::test]
async fn toggling_rollover_persists_and_recomputes_the_chain() {
    let s = setup().await;
    let db = &*s.browser.db;

    let family = FamilyInfo::load(db, s.family, Utc::now().date_naive())
        .await
        .unwrap();
    let previous = find_or_bootstrap(db, &family, previous_month(), shared_cache())
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        db,
        previous.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("5000"))),
            expected_income: Some(Some(dec("7000"))),
        },
    )
    .await
    .unwrap();
    let previous_line: Uuid = sqlx::query_scalar(
        "SELECT id FROM budget_categories WHERE budget_id = $1 AND category_id = $2",
    )
    .bind(previous.row.id)
    .bind(s.parent)
    .fetch_one(db)
    .await
    .unwrap();
    update_budgeted_spending(db, previous_line, dec("400"))
        .await
        .unwrap();
    set_rollover_enabled(db, previous_line, true).await.unwrap();
    insert_entry(
        db,
        label("depository"),
        s.parent,
        previous.row.start_date,
        150,
        "Synthetic prior bill",
    )
    .await;

    let response = s
        .browser
        .send_with(
            Method::PATCH,
            &line_path(s.parent_line),
            &form(&[
                ("budget_category[budgeted_spending]", "500"),
                ("budget_category[rollover_enabled]", "1"),
            ]),
            &[TURBO],
        )
        .await;
    assert_eq!(status(&response), StatusCode::OK);
    let (enabled, rolled) = rollover_of(db, s.parent_line).await;
    assert!(enabled);
    assert_eq!(rolled, dec("250"));

    let response = s
        .browser
        .send_with(
            Method::PATCH,
            &line_path(s.parent_line),
            &form(&[
                ("budget_category[budgeted_spending]", "500"),
                ("budget_category[rollover_enabled]", "0"),
            ]),
            &[TURBO],
        )
        .await;
    assert_eq!(status(&response), StatusCode::OK);
    let (enabled, rolled) = rollover_of(db, s.parent_line).await;
    assert!(!enabled);
    assert_eq!(rolled, Decimal::ZERO);
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "updating an allocation without the toggle leaves rollover off"
#[tokio::test]
async fn updating_an_allocation_without_the_toggle_leaves_rollover_off() {
    let s = setup().await;
    let db = &*s.browser.db;

    let response = s
        .browser
        .send_with(
            Method::PATCH,
            &line_path(s.parent_line),
            &form(&[("budget_category[budgeted_spending]", "600")]),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let (enabled, _) = rollover_of(db, s.parent_line).await;
    assert!(!enabled);
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("600")
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "move shifts allocation between two envelopes and leaves the total alone"
#[tokio::test]
async fn move_shifts_allocation_between_two_envelopes_and_leaves_the_total_alone() {
    let s = setup().await;
    let db = &*s.browser.db;
    let transport = category(
        db,
        s.family,
        "Transport controller test",
        None,
        "#e99537",
        "shapes",
    )
    .await;
    let destination = insert_budget_category(db, s.budget, transport, dec("100")).await;
    update_budgeted_spending(db, s.parent_line, dec("400"))
        .await
        .unwrap();
    let before_total = allocated_spending(db, s.family, s.budget).await;

    let response = s
        .browser
        .send_with(
            Method::POST,
            &move_path(),
            &move_form(s.parent_line, destination, "150"),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("250")
    );
    assert_eq!(budget_category_spending(db, destination).await, dec("250"));
    assert_eq!(
        allocated_spending(db, s.family, s.budget).await,
        before_total
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "move refuses an amount the source does not have and says why"
#[tokio::test]
async fn move_refuses_an_amount_the_source_does_not_have_and_says_why() {
    let s = setup().await;
    let db = &*s.browser.db;
    let transport = category(
        db,
        s.family,
        "Transport controller test",
        None,
        "#e99537",
        "shapes",
    )
    .await;
    let destination = insert_budget_category(db, s.budget, transport, Decimal::ZERO).await;
    update_budgeted_spending(db, s.parent_line, dec("100"))
        .await
        .unwrap();

    let response = s
        .browser
        .send_with(
            Method::POST,
            &move_path(),
            &move_form(s.parent_line, destination, "500"),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("100")
    );
    assert_eq!(
        budget_category_spending(db, destination).await,
        Decimal::ZERO
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "move refuses a parent to subcategory transfer"
#[tokio::test]
async fn move_refuses_a_parent_to_subcategory_transfer() {
    let s = setup().await;
    let db = &*s.browser.db;
    update_budgeted_spending(db, s.electric_line, dec("50"))
        .await
        .unwrap();
    let before_parent = budget_category_spending(db, s.parent_line).await;

    let response = s
        .browser
        .send_with(
            Method::POST,
            &move_path(),
            &move_form(s.parent_line, s.electric_line, "10"),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        before_parent
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "a category from another budget cannot be reached through move"
#[tokio::test]
async fn a_category_from_another_budget_cannot_be_reached_through_move() {
    let s = setup().await;
    let db = &*s.browser.db;
    update_budgeted_spending(db, s.parent_line, dec("300"))
        .await
        .unwrap();

    let other_family = empty_family();
    let other_budget = insert_budget(db, other_family, this_month()).await;
    let foreign_category = category(db, other_family, "Foreign", None, "#e99537", "shapes").await;
    let foreign = insert_budget_category(db, other_budget, foreign_category, Decimal::ZERO).await;

    let response = s
        .browser
        .send_with(
            Method::POST,
            &move_path(),
            &move_form(s.parent_line, foreign, "10"),
            &[TURBO],
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(budget_category_spending(db, foreign).await, Decimal::ZERO);
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "show drilldown excludes BUDGET_EXCLUDED_KINDS transfers from recent transactions"
///
/// Issue #1059: a matched depository <-> credit card pair becomes a cc_payment outflow and a
/// funds_movement inflow, both budget-excluded kinds, so the drill-down leaves them out as the
/// budget's total does. Controls beyond Sure's: the drill-down lists the outflow while the pair is
/// unmatched (it shows only the newest three, so one leg is enough to show the page lists them),
/// and the confirmed transfer really gave the legs the excluded kinds.
#[tokio::test]
async fn show_drilldown_excludes_budget_excluded_kinds_transfers_from_recent_transactions() {
    let s = setup().await;
    let db = &*s.browser.db;
    let start = this_month();
    insert_entry_in(
        db,
        label("depository"),
        None,
        start,
        500,
        "BUG_1059_REPRO_OUTFLOW",
        serde_json::json!({}),
    )
    .await;
    insert_entry_in(
        db,
        label("credit_card"),
        None,
        start,
        -500,
        "BUG_1059_REPRO_INFLOW",
        serde_json::json!({}),
    )
    .await;
    let path = line_path(uncategorized_id());

    let before = body(s.browser.get(&path).await).await;
    assert!(before.contains("BUG_1059_REPRO_OUTFLOW"), "{before}");

    match_and_confirm_transfers(db, s.family).await;
    let kinds: Vec<(String, String)> = sqlx::query_as(
        "SELECT e.name, t.kind FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.name LIKE 'BUG_1059_REPRO_%' ORDER BY e.name",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(
        kinds,
        vec![
            (
                "BUG_1059_REPRO_INFLOW".to_string(),
                "funds_movement".to_string()
            ),
            (
                "BUG_1059_REPRO_OUTFLOW".to_string(),
                "cc_payment".to_string()
            ),
        ]
    );

    let response = s.browser.get(&path).await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        !html.contains("BUG_1059_REPRO_OUTFLOW"),
        "matched cc_payment outflow must not appear in Uncategorized drilldown"
    );
    assert!(
        !html.contains("BUG_1059_REPRO_INFLOW"),
        "matched funds_movement inflow must not appear in Uncategorized drilldown"
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "show drilldown still lists loan_payment transfers (intentionally budget-tracked)"
#[tokio::test]
async fn show_drilldown_still_lists_loan_payment_transfers_intentionally_budget_tracked() {
    let s = setup().await;
    let db = &*s.browser.db;
    let start = this_month();
    insert_entry_in(
        db,
        label("depository"),
        None,
        start,
        500,
        "MORTGAGE_REPRO_OUTFLOW",
        serde_json::json!({}),
    )
    .await;
    insert_entry_in(
        db,
        label("loan"),
        None,
        start,
        -500,
        "MORTGAGE_REPRO_INFLOW",
        serde_json::json!({}),
    )
    .await;
    match_and_confirm_transfers(db, s.family).await;
    let kind: String = sqlx::query_scalar(
        "SELECT t.kind FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.name = 'MORTGAGE_REPRO_OUTFLOW'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(kind, "loan_payment");

    let response = s.browser.get(&line_path(uncategorized_id())).await;

    assert_eq!(status(&response), StatusCode::OK);
    assert!(
        body(response).await.contains("MORTGAGE_REPRO_OUTFLOW"),
        "loan_payment outflow remains visible (kind is not BUDGET_EXCLUDED)"
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "view all transactions lists only what the drill-down counts"
///
/// The drawer half: the posted payment is listed, the pending one is not, and the drawer links to
/// the transactions of the category. The full list the link opens is the transactions page's, which
/// does not read `q[budget_id]` yet.
#[tokio::test]
async fn view_all_transactions_lists_only_what_the_drill_down_counts() {
    let s = setup().await;
    let db = &*s.browser.db;
    let month = previous_month();
    sqlx::query("UPDATE budgets SET start_date = $1, end_date = $2 WHERE id = $3")
        .bind(month)
        .bind(this_month() - chrono::Days::new(1))
        .bind(s.budget)
        .execute(db)
        .await
        .unwrap();
    insert_entry(
        db,
        label("depository"),
        s.parent,
        month,
        40,
        "Synthetic posted bill",
    )
    .await;
    insert_entry_in(
        db,
        label("depository"),
        Some(s.parent),
        month,
        60,
        "Synthetic pending bill",
        serde_json::json!({ "plaid": { "pending": true } }),
    )
    .await;

    let response = s
        .browser
        .get(&format!(
            "/budgets/{}/budget_categories/{}",
            date_to_param(month),
            s.parent_line
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains("Synthetic posted bill"),
        "drawer lists the posted payment"
    );
    assert!(
        !html.contains("Synthetic pending bill"),
        "drawer leaves out the pending payment"
    );
    let page = document(&html);
    let links: Vec<(String, String)> = select_links(&page);
    let view_all = links
        .iter()
        .find(|(text, _)| text == "View all category transactions")
        .expect("drawer has a view all transactions link");
    assert!(view_all.1.starts_with("/transactions?"), "{}", view_all.1);
    assert!(
        view_all
            .1
            .contains(&format!("q%5Bbudget_id%5D={}", s.budget)),
        "{}",
        view_all.1
    );
}

/// Sure: test/controllers/budget_categories_controller_test.rb: "move recomputes the rollover chain, once of its own accord"
///
/// A move changes what each envelope has left, so it changes what the next month inherits: the
/// chain is rebuilt, as an allocation edit does. Twice, not once: resolving the budget goes through
/// `find_or_bootstrap`, which recomputes on every request to this controller, and the action then
/// recomputes after the move commits. The action itself calls it exactly once; three would mean a
/// second call crept into the move. With rollover off everywhere, each recompute reads one
/// statement (the cheap guard) and stops, so the guard's count is the number of recomputes.
#[tokio::test]
async fn move_recomputes_the_rollover_chain_once_of_its_own_accord() {
    let s = setup().await;
    let db = &*s.browser.db;
    let transport = category(
        db,
        s.family,
        "Transport controller test",
        None,
        "#e99537",
        "shapes",
    )
    .await;
    let destination = insert_budget_category(db, s.budget, transport, Decimal::ZERO).await;
    update_budgeted_spending(db, s.parent_line, dec("300"))
        .await
        .unwrap();

    let (response, statements) = capture_sql(s.browser.send_with(
        Method::POST,
        &move_path(),
        &move_form(s.parent_line, destination, "100"),
        &[TURBO],
    ))
    .await;

    assert_eq!(status(&response), StatusCode::OK);
    let recomputes = statements
        .iter()
        .filter(|sql| sql.contains("SELECT MIN(b.start_date) FROM budgets b"))
        .count();
    assert_eq!(2, recomputes, "{statements:?}");
    assert_eq!(
        budget_category_spending(db, s.parent_line).await,
        dec("200")
    );
    assert_eq!(budget_category_spending(db, destination).await, dec("100"));
}
