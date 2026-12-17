//! Port of Sure's `test/controllers/budgets_controller_test.rb`, class `BudgetsControllerTest`.
//!
//! Not ported: the Plan-hub breadcrumb test (goals and the Plan hub are out of scope), and the
//! `BudgetsControllerSharingTest` class (personal budgets and budget shares are out of scope). The
//! "renders no Plan links" test keeps its `/budgets` assertion and drops the `plan_path` one.
#![allow(clippy::too_many_lines)]

mod common;
mod web_support;

use axum::http::StatusCode;
use chrono::{Months, NaiveDate};
use feat_budgets::budget::{Budget, beginning_of_month, date_to_param, end_of_month};
use feat_budgets::family::FamilyInfo;
use feat_budgets::records;
use feat_budgets::rollover::shared_cache;
use kernel::db::Db;
use rust_decimal::Decimal;
use scraper::ElementRef;
use uuid::Uuid;
use web_support::{
    ADMIN, SignedIn, body, document, dylan_family, label, location, select_count, status,
};

use common::{dec, today};
use ui::i18n::t;

/// `budget_url(Budget.date_to_param(Date.current))`.
fn current_budget_path() -> String {
    format!("/budgets/{}", date_to_param(today()))
}

/// `budget_budget_category_path(budget, budget_category)`.
fn line_path(month_year: &str, line: Uuid) -> String {
    format!("/budgets/{month_year}/budget_categories/{line}")
}

/// `Category.create!(name:, family:, color:, lucide_icon:, parent:)`; returns the category id.
async fn create_category(
    db: &Db,
    family: Uuid,
    name: &str,
    color: &str,
    lucide_icon: &str,
    parent: Option<Uuid>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(name)
    .bind(color)
    .bind(lucide_icon)
    .bind(parent)
    .fetch_one(db)
    .await
    .expect("category inserted")
}

/// `BudgetCategory.create!(budget:, category:, budgeted_spending:, currency: "USD")`, with the
/// rollover toggle. Returns the line id.
async fn create_line(
    db: &Db,
    budget: Uuid,
    category: Uuid,
    budgeted_spending: Decimal,
    rollover_enabled: bool,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, \
         rollover_enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, now(), now()) RETURNING id",
    )
    .bind(budget)
    .bind(category)
    .bind(budgeted_spending)
    .bind(rollover_enabled)
    .fetch_one(db)
    .await
    .expect("budget category inserted")
}

/// `Transaction.create!(category:)` with its `Entry.create!`; returns the entry id.
async fn create_entry(
    db: &Db,
    account: Uuid,
    category: Option<Uuid>,
    name: &str,
    date: NaiveDate,
    amount: Decimal,
) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, kind, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, 'standard', NULL, '{}', now(), now()) RETURNING id",
    )
    .bind(category)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, \
         created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', false, 'Transaction', $5, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(name)
    .bind(date)
    .bind(amount)
    .bind(transaction_id)
    .fetch_one(db)
    .await
    .expect("entry inserted")
}

/// `create_bill(category:, amount:, name:)` from `EntriesTestHelper`, against the signed-in
/// family's depository account. Returns the recurring bill's id.
async fn create_bill(db: &Db, family: Uuid, category: Uuid, amount: i64, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_transactions (family_id, account_id, name, amount, currency, \
         bill_type, category_id, expected_day_of_month, anchor_date, last_occurrence_date, \
         next_expected_date, status, manual, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', 'bill', $5, 1, $6, $6, $6, 'active', true, now(), now()) \
         RETURNING id",
    )
    .bind(family)
    .bind(label("depository"))
    .bind(name)
    .bind(Decimal::from(amount))
    .bind(category)
    .bind(today())
    .fetch_one(db)
    .await
    .expect("bill inserted")
}

/// `pay_bill(bill, date:)`: a transaction in the bill's category settling one paid occurrence.
async fn pay_bill(db: &Db, family: Uuid, bill: Uuid, category: Uuid, amount: i64, date: NaiveDate) {
    let entry = create_entry(
        db,
        label("depository"),
        Some(category),
        "Gym payment",
        date,
        Decimal::from(amount),
    )
    .await;
    let occurrence: Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences (recurring_transaction_id, family_id, original_due_on, \
         due_on, currency, expected_amount, status, closed_at, closed_source, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', $4, 'paid', now(), 'auto', now(), now()) RETURNING id",
    )
    .bind(bill)
    .bind(family)
    .bind(date)
    .bind(Decimal::from(amount))
    .fetch_one(db)
    .await
    .expect("occurrence inserted");
    sqlx::query(
        "INSERT INTO recurring_allocations (recurring_occurrence_id, entry_id, allocated_amount, \
         currency, source, state, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', 'auto_matched', 'confirmed', now(), now())",
    )
    .bind(occurrence)
    .bind(entry)
    .bind(Decimal::from(amount))
    .execute(db)
    .await
    .expect("allocation inserted");
}

/// `@user.update!(preferences: ... merge("preview_features_enabled" => value))`.
async fn set_preview_features(db: &Db, user: &str, enabled: bool) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || \
         jsonb_build_object('preview_features_enabled', $2::boolean) WHERE id = $1",
    )
    .bind(label(user))
    .bind(enabled)
    .execute(db)
    .await
    .expect("preferences updated");
}

/// Sure's `gym_line`: a 100 line whose 90 bill was paid today, so 90% is spent and none of it
/// outside bills. Returns the line id and its category id.
async fn gym_line(db: &Db, family: Uuid) -> (Uuid, Uuid) {
    let category = create_category(db, family, "Gym line presentation", "#4da568", "", None).await;
    let bill = create_bill(db, family, category, 90, "Gym").await;
    pay_bill(db, family, bill, category, 90, today()).await;
    let line = create_line(db, label("one"), category, dec("100"), false).await;
    (line, category)
}

/// The text of an element, with its whitespace collapsed.
fn collapsed(element: ElementRef<'_>) -> String {
    element
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The anchors whose `href` is `href`.
fn anchors<'a>(document: &'a scraper::Html, href: &str) -> Vec<ElementRef<'a>> {
    let selector = scraper::Selector::parse(&format!("a[href=\"{href}\"]")).expect("selector");
    document.select(&selector).collect()
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "index redirects to the current month budget"
async fn index_redirects_to_the_current_month_budget() {
    let browser = SignedIn::admin().await;

    let response = browser.get("/budgets").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), current_budget_path());
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show renders the budget page"
async fn show_renders_the_budget_page() {
    let browser = SignedIn::admin().await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show renders when the budget has spending but no expected income"
async fn show_renders_when_the_budget_has_spending_but_no_expected_income() {
    let browser = SignedIn::admin().await;
    sqlx::query(
        "UPDATE budgets SET budgeted_spending = 4000, expected_income = NULL WHERE id = $1",
    )
    .bind(label("one"))
    .execute(&*browser.db)
    .await
    .expect("budget updated");

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show reconciles parent overage without marking shared children over budget"
async fn show_reconciles_parent_overage_without_marking_shared_children_over_budget() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let budget = label("one");
    let family = dylan_family();
    let account = label("depository");
    let parent_category = create_category(
        db,
        family,
        "Vehicle budget presentation",
        "#4da568",
        "car",
        None,
    )
    .await;
    let limited_category = create_category(
        db,
        family,
        "Vehicle payment presentation",
        "#6172F3",
        "",
        Some(parent_category),
    )
    .await;
    let shared_category = create_category(
        db,
        family,
        "Vehicle fuel presentation",
        "#6172F3",
        "",
        Some(parent_category),
    )
    .await;
    let parent_budget_category = create_line(db, budget, parent_category, dec("100"), false).await;
    create_line(db, budget, limited_category, dec("80"), false).await;
    let shared_budget_category = create_line(db, budget, shared_category, dec("0"), false).await;

    create_entry(
        db,
        account,
        Some(limited_category),
        "Vehicle payment expense",
        today(),
        dec("1"),
    )
    .await;
    create_entry(
        db,
        account,
        Some(parent_category),
        "Vehicle parent expense",
        today(),
        dec("190.90"),
    )
    .await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let parent_path = line_path(&date_to_param(today()), parent_budget_category);
    let parent_links = anchors(&page, &parent_path);
    assert!(
        parent_links
            .iter()
            .any(|link| { collapsed(*link).contains("Over by: $91.90") }),
        "Over by:\\s*\\$91\\.90 in the parent card"
    );
    let shared_path = line_path(&date_to_param(today()), shared_budget_category);
    assert_eq!(
        select_count(&page, &format!("a[href=\"{shared_path}\"]")),
        0,
        "the shared child has no card"
    );
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show keeps a line filled by bills out of the near-limit state"
async fn show_keeps_a_line_filled_by_bills_out_of_the_near_limit_state() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let family = dylan_family();
    let (line, _category) = gym_line(db, family).await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let path = line_path(&date_to_param(today()), line);
    let links = anchors(&page, &path);
    assert!(!links.is_empty(), "the line's card links to the line");
    for link in links {
        let all = scraper::Selector::parse("*").expect("selector");
        assert!(
            link.select(&all)
                .any(|element| collapsed(element) == t("reports.budget_performance.status.good")),
            "the card says On Track"
        );
        let warning = scraper::Selector::parse(".bg-warning, .text-yellow-500").expect("selector");
        assert_eq!(link.select(&warning).count(), 0);
    }
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show marks a line near its limit by spending outside bills"
async fn show_marks_a_line_near_its_limit_by_spending_outside_bills() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let family = dylan_family();
    let (line, category) = gym_line(db, family).await;
    create_entry(
        db,
        label("depository"),
        Some(category),
        "Transaction",
        today(),
        dec("9"),
    )
    .await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let path = line_path(&date_to_param(today()), line);
    let links = anchors(&page, &path);
    assert!(!links.is_empty(), "the line's card links to the line");
    for link in links {
        let all = scraper::Selector::parse("*").expect("selector");
        assert!(
            link.select(&all)
                .any(|element| collapsed(element) == t("reports.budget_performance.status.warning")),
            "the card says Near Limit"
        );
        let warning = scraper::Selector::parse(".bg-warning").expect("selector");
        assert_eq!(link.select(&warning).count(), 1);
        let yellow = scraper::Selector::parse(".text-yellow-500").expect("selector");
        assert_eq!(link.select(&yellow).count(), 1);
    }
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "show displays ring-fenced child carry on the parent card"
async fn show_displays_ring_fenced_child_carry_on_the_parent_card() {
    let browser = SignedIn::admin().await;
    let db = &*browser.db;
    let family = dylan_family();
    let budget = label("one");
    let parent_category =
        create_category(db, family, "Parent rollover card", "#4da568", "", None).await;
    let child_category = create_category(
        db,
        family,
        "Child rollover card",
        "#6172F3",
        "",
        Some(parent_category),
    )
    .await;
    let six_months_ago = today()
        .checked_sub_months(Months::new(6))
        .expect("six months back");
    let previous_start = beginning_of_month(six_months_ago);
    let previous_end = end_of_month(six_months_ago);
    let previous_budget: Uuid = sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, budgeted_spending, expected_income, currency, \
         created_at, updated_at) \
         VALUES ($1, $2, $3, 20, 100, 'USD', now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(previous_start)
    .bind(previous_end)
    .fetch_one(db)
    .await
    .expect("previous budget inserted");
    create_line(db, previous_budget, parent_category, dec("20"), false).await;
    create_line(db, previous_budget, child_category, dec("20"), true).await;
    let parent_line = create_line(db, budget, parent_category, dec("100"), false).await;
    create_line(db, budget, child_category, dec("100"), true).await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let path = line_path(&date_to_param(today()), parent_line);
    let links = anchors(&page, &path);
    assert!(
        links
            .iter()
            .any(|link| collapsed(*link).contains("+$20.00 rolled over")),
        "+$20.00 rolled over on the parent card"
    );
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "renders no Plan links without preview features"
///
/// Deviation: the `a[href=plan_path]` count-0 assertion is dropped, since the Plan hub is not ported.
async fn renders_no_plan_links_without_preview_features() {
    let browser = SignedIn::admin().await;

    let response = browser.get(&current_budget_path()).await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    assert!(
        select_count(&page, "a[href=\"/budgets\"]") >= 1,
        "a[href=/budgets] at least once"
    );
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "the cash panel is hidden without preview access"
async fn the_cash_panel_is_hidden_without_preview_access() {
    let browser = SignedIn::admin().await;
    set_preview_features(&browser.db, ADMIN, false).await;

    let response = browser
        .get(&format!(
            "/budgets/{}",
            date_to_param(beginning_of_month(today()))
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert!(
        !body(response)
            .await
            .contains(&t("budgets.available_cash.heading")),
        "no cash panel heading"
    );
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "the cash panel shows what goals have already claimed"
async fn the_cash_panel_shows_what_goals_have_already_claimed() {
    let browser = SignedIn::admin().await;
    set_preview_features(&browser.db, ADMIN, true).await;

    let response = browser
        .get(&format!(
            "/budgets/{}",
            date_to_param(beginning_of_month(today()))
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(&t("budgets.available_cash.heading")),
        "the cash panel heading"
    );
    assert!(
        html.contains(&t("budgets.available_cash.free")),
        "the free figure's label"
    );
}

#[tokio::test]
/// Sure: test/controllers/budgets_controller_test.rb: "the free figure is the cash panel's one hero figure"
async fn the_free_figure_is_the_cash_panels_one_hero_figure() {
    let browser = SignedIn::admin().await;
    set_preview_features(&browser.db, ADMIN, true).await;
    let start_date = beginning_of_month(today());
    let family = FamilyInfo::load(&browser.db, dylan_family(), today())
        .await
        .expect("family info");
    let budget: Budget =
        records::find_or_bootstrap(&browser.db, &family, start_date, shared_cache())
            .await
            .expect("budget bootstrapped")
            .expect("a valid budget month");
    let free_cash = budget
        .cash_panel(&browser.db)
        .await
        .expect("cash panel")
        .free_cash;
    let expected = budget.money(free_cash).format();

    let response = browser
        .get(&format!("/budgets/{}", date_to_param(start_date)))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let page = document(&body(response).await);
    let dt_selector = scraper::Selector::parse("dt").expect("selector");
    let free_dt = page
        .select(&dt_selector)
        .find(|dt| collapsed(*dt) == t("budgets.available_cash.free"))
        .expect("a dt reading the free label");
    let row = ElementRef::wrap(free_dt.parent().expect("parent")).expect("element parent");
    let list = ElementRef::wrap(row.parent().expect("parent")).expect("element parent");
    let privacy = scraper::Selector::parse("dd.privacy-sensitive").expect("selector");
    let hero = scraper::Selector::parse("dd.text-2xl").expect("selector");
    let amount_text: String = row
        .select(&privacy)
        .map(|dd| dd.text().collect::<String>())
        .collect();
    assert!(
        amount_text.contains(&expected),
        "the free row shows {expected}"
    );
    assert_eq!(
        list.select(&hero).count(),
        1,
        "one hero figure in the panel"
    );
    assert_eq!(row.select(&hero).count(), 1, "the free row is the hero");
}
