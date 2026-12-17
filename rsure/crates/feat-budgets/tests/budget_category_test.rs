//! Port of Sure's `BudgetCategoryTest` (`test/models/budget_category_test.rb`, the first class).
//!
//! Sure stubs `Budget#budget_category_actual_spending` to pin each line's spending. Here the
//! spending is real: the stubbed amounts are entered as transactions in the line's category
//! before the budget is loaded, so the assertions read the same figures the stubs supplied.
mod common;

use chrono::{Days, Months, NaiveDate};
use common::{World, create_bill, dec, label, pay_bill, today, txn, world_of};
use feat_budgets::budget::{Budget, beginning_of_month};
use feat_budgets::budget_category::{
    Bc, BudgetCategory, MoveError, MoveReason, NEAR_LIMIT_PERCENT, move_allocation,
    update_budgeted_spending,
};
use feat_budgets::family::FamilyInfo;
use feat_budgets::rollover::{RolloverCache, RolloverCalculator};
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use std::collections::HashMap;
use uuid::Uuid;

struct Plan {
    w: World,
    budget: Uuid,
    parent: Uuid,
    sub_with: Uuid,
    sub_inh: Uuid,
    parent_line: Uuid,
    sub_with_line: Uuid,
    sub_inh_line: Uuid,
}

fn d(n: i64) -> Decimal {
    Decimal::from(n)
}

fn depository() -> Uuid {
    label("depository")
}

fn unique(name: &str) -> String {
    format!("{name} {}", Uuid::new_v4())
}

fn months_before(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_sub_months(Months::new(months)).unwrap()
}

fn after(date: NaiveDate, days: u64) -> NaiveDate {
    date + Days::new(days)
}

/// `budgets(:one)`'s `Date.current.beginning_of_month`, as stored.
async fn budget_start(w: &World, budget: Uuid) -> NaiveDate {
    sqlx::query_scalar("SELECT start_date FROM budgets WHERE id = $1")
        .bind(budget)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

/// `Category.create! name:, parent:, color:, lucide_icon:, family:`.
async fn category(w: &World, name: &str, parent: Option<Uuid>, color: &str, icon: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(name)
    .bind(color)
    .bind(icon)
    .bind(parent)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// `BudgetCategory.create! budget:, category:, budgeted_spending:, currency:`.
async fn line(w: &World, budget: Uuid, category: Uuid, budgeted: i64, currency: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now()) RETURNING id",
    )
    .bind(budget)
    .bind(category)
    .bind(d(budgeted))
    .bind(currency)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

async fn plan() -> Plan {
    let w = world_of("dylan_family").await;
    let budget = label("one");
    let parent = category(
        &w,
        &unique("Test Food & Groceries"),
        None,
        "#4da568",
        "utensils",
    )
    .await;
    let sub_with = category(
        &w,
        &unique("Test Restaurants"),
        Some(parent),
        "#6172F3",
        "shapes",
    )
    .await;
    let sub_inh = category(
        &w,
        &unique("Test Groceries"),
        Some(parent),
        "#6172F3",
        "shapes",
    )
    .await;
    let parent_line = line(&w, budget, parent, 1000, "USD").await;
    let sub_with_line = line(&w, budget, sub_with, 300, "USD").await;
    let sub_inh_line = line(&w, budget, sub_inh, 0, "USD").await;
    Plan {
        w,
        budget,
        parent,
        sub_with,
        sub_inh,
        parent_line,
        sub_with_line,
        sub_inh_line,
    }
}

/// Another top-level envelope in the fixture budget (`Category.create!` with `#e99537`).
async fn other_line(p: &Plan, name: &str, budgeted: i64) -> Uuid {
    let cat = category(&p.w, &unique(name), None, "#e99537", "shapes").await;
    line(&p.w, p.budget, cat, budgeted, "USD").await
}

async fn load_on(w: &World, budget: Uuid, today: NaiveDate) -> Budget {
    let family = FamilyInfo::load(w, w.family_id, today).await.unwrap();
    Budget::load(w, &family, budget).await.unwrap()
}

async fn load(p: &Plan) -> Budget {
    load_on(&p.w, p.budget, today()).await
}

fn view(budget: &Budget, category: Uuid) -> Bc<'_> {
    budget
        .category_view_for(category)
        .expect("a line for the category")
}

async fn line_row(w: &World, id: Uuid) -> BudgetCategory {
    BudgetCategory::find(w, id)
        .await
        .unwrap()
        .expect("a budget category")
}

/// `create_transaction(category:, amount:)`: an expense on the depository account today.
async fn spend(w: &World, category: Uuid, amount: i64) -> Uuid {
    w.transaction(txn(depository(), amount).category(category))
        .await
}

/// `entry.update!(amount:)`.
async fn set_entry_amount(w: &World, entry: Uuid, amount: i64) {
    sqlx::query("UPDATE entries SET amount = $2, updated_at = now() WHERE id = $1")
        .bind(entry)
        .bind(d(amount))
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `budget_category.update!(budgeted_spending:)`.
async fn set_budgeted(w: &World, line: Uuid, amount: i64) {
    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = $2, updated_at = now() WHERE id = $1",
    )
    .bind(line)
    .bind(d(amount))
    .execute(&*w.db)
    .await
    .unwrap();
}

/// `budget_category.update!(rollover_enabled: enabled)` followed by `update_column(:rolled_over_amount, ...)`.
async fn set_rollover(w: &World, line: Uuid, enabled: bool, rolled_over: i64) {
    sqlx::query(
        "UPDATE budget_categories SET rollover_enabled = $2, rolled_over_amount = $3, updated_at = now() WHERE id = $1",
    )
    .bind(line)
    .bind(enabled)
    .bind(d(rolled_over))
    .execute(&*w.db)
    .await
    .unwrap();
}

/// `family.recurring_transactions.create!` for a bill in `category` with no occurrences yet.
async fn series(
    w: &World,
    category: Uuid,
    name: &str,
    currency: &str,
    amount: i64,
    start: NaiveDate,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_transactions (family_id, account_id, name, amount, currency, bill_type, category_id, \
           expected_day_of_month, anchor_date, last_occurrence_date, next_expected_date, status, manual, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'bill', $6, 3, $7, $7, $7, 'active', true, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(depository())
    .bind(name)
    .bind(d(amount))
    .bind(currency)
    .bind(category)
    .bind(start)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// `bill.recurring_occurrences.create!(...)`: an occurrence still waiting to be paid.
async fn expect_bill(w: &World, series: Uuid, currency: &str, due_on: NaiveDate, amount: i64) {
    sqlx::query(
        "INSERT INTO recurring_occurrences (recurring_transaction_id, family_id, original_due_on, due_on, \
           currency, expected_amount, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, $4, $5, now(), now())",
    )
    .bind(series)
    .bind(w.family_id)
    .bind(due_on)
    .bind(currency)
    .bind(d(amount))
    .execute(&*w.db)
    .await
    .unwrap();
}

/// One part of `split_payment`: `{ amount:, category:, kind: }`.
struct Part {
    amount: i64,
    category: Option<Uuid>,
    kind: &'static str,
}

fn part(amount: i64, category: Uuid) -> Part {
    Part {
        amount,
        category: Some(category),
        kind: "standard",
    }
}

fn transfer_part(amount: i64) -> Part {
    Part {
        amount,
        category: None,
        kind: "funds_movement",
    }
}

/// `entry.split!(...)` with the part kinds set, as `EntriesTestHelper#split_payment` does: the
/// parent is excluded and each part is a child entry on the same account and date.
async fn split_payment(w: &World, entry: Uuid, parts: &[Part]) {
    let (account, date, currency, name): (Uuid, NaiveDate, String, String) =
        sqlx::query_as("SELECT account_id, date, currency, name FROM entries WHERE id = $1")
            .bind(entry)
            .fetch_one(&*w.db)
            .await
            .unwrap();
    sqlx::query("UPDATE entries SET excluded = true, updated_at = now() WHERE id = $1")
        .bind(entry)
        .execute(&*w.db)
        .await
        .unwrap();
    for (i, part) in parts.iter().enumerate() {
        let transaction_id: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (category_id, kind, extra, created_at, updated_at) \
             VALUES ($1, $2, $3, now(), now()) RETURNING id",
        )
        .bind(part.category)
        .bind(part.kind)
        .bind(serde_json::json!({}))
        .fetch_one(&*w.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, \
               parent_entry_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, false, 'Transaction', $6, $7, now(), now())",
        )
        .bind(account)
        .bind(format!("{name} part {}", i + 1))
        .bind(date)
        .bind(d(part.amount))
        .bind(&currency)
        .bind(transaction_id)
        .bind(entry)
        .execute(&*w.db)
        .await
        .unwrap();
    }
}

/// `move_allocation!(from:, to:, amount:)` on the rows as they are now.
async fn mv(w: &World, from: Uuid, to: Uuid, amount: Decimal) -> Result<(), MoveError> {
    let from = line_row(w, from).await;
    let to = line_row(w, to).await;
    move_allocation(w, &from, &to, amount).await
}

// --- Bills reserved and paid ---

/// Sure: test/models/budget_category_test.rb: "bills_reserved counts an obligation it cannot convert"
#[tokio::test]
async fn bills_reserved_counts_an_obligation_it_cannot_convert() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let foreign = series(&p.w, p.parent, "Tokyo storage", "JPY", 50_000, start).await;
    expect_bill(&p.w, foreign, "JPY", start + Days::new(3), 50_000).await;
    let rates: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM exchange_rates WHERE from_currency = 'JPY' AND to_currency = 'USD'",
    )
    .fetch_one(&*p.w.db)
    .await
    .unwrap();
    assert_eq!(
        0, rates,
        "the scenario depends on there being no rate to find"
    );

    let mut budget = load(&p).await;
    budget.load_bills_reserved(&p.w).await.unwrap();
    let parent = view(&budget, p.parent);

    assert_eq!(
        1,
        parent.bills_reserved_unconvertible_count(),
        "the JPY obligation must be reported rather than dropped from the reservation"
    );
}

/// Sure: test/models/budget_category_test.rb: "bills_reserved converts a foreign obligation it has a rate for"
#[tokio::test]
async fn bills_reserved_converts_a_foreign_obligation_it_has_a_rate_for() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    // exchange_to defaults to today's rate, matching how every other bills total converts.
    p.w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let eur = series(&p.w, p.parent, "Berlin storage", "EUR", 100, start).await;
    expect_bill(&p.w, eur, "EUR", start + Days::new(3), 100).await;

    let mut budget = load(&p).await;
    budget.load_bills_reserved(&p.w).await.unwrap();
    let parent = view(&budget, p.parent);

    assert_eq!(d(110), parent.bills_reserved().amount());
    assert_eq!(0, parent.bills_reserved_unconvertible_count());
}

/// Sure: test/models/budget_category_test.rb: "bills_reserved sums obligations in the budget currency"
#[tokio::test]
async fn bills_reserved_sums_obligations_in_the_budget_currency() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let bill = series(&p.w, p.parent, "Groceries plan", "USD", 120, start).await;
    expect_bill(&p.w, bill, "USD", start + Days::new(3), 120).await;

    let mut budget = load(&p).await;
    budget.load_bills_reserved(&p.w).await.unwrap();
    let parent = view(&budget, p.parent);

    assert_eq!(d(120), parent.bills_reserved().amount());
    assert_eq!(0, parent.bills_reserved_unconvertible_count());
}

/// Sure: test/models/budget_category_test.rb: "bills_reserved counts only the spending share of a bill whose charges are split"
#[tokio::test]
async fn bills_reserved_counts_only_the_spending_share_of_a_bill_whose_charges_are_split() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let mortgage = create_bill(&p.w, p.parent, 1_000, "Mortgage", depository()).await;
    let first = pay_bill(&p.w, mortgage, months_before(start, 2)).await;
    split_payment(&p.w, first, &[part(500, p.parent), transfer_part(500)]).await;
    let second = pay_bill(&p.w, mortgage, months_before(start, 1)).await;
    split_payment(&p.w, second, &[part(600, p.parent), transfer_part(400)]).await;
    expect_bill(&p.w, mortgage.id, "USD", start + Days::new(3), 1_000).await;

    let mut budget = load(&p).await;
    budget.load_bills_reserved(&p.w).await.unwrap();
    let parent = view(&budget, p.parent);

    assert_eq!(d(600), parent.bills_reserved().amount());
}

/// Sure: test/models/budget_category_test.rb: "bills_reserved loads the budget's obligations once for all its categories"
#[tokio::test]
async fn bills_reserved_loads_the_budget_s_obligations_once_for_all_its_categories() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let bill = series(&p.w, p.sub_with, "Groceries plan", "USD", 120, start).await;
    expect_bill(&p.w, bill, "USD", start + Days::new(3), 120).await;

    // Sure reads the first line's reservation, which loads the set, and asserts the other lines
    // need no query. Here `load_bills_reserved` is the one read for every line, and the lines'
    // accessors are plain reads of what it loaded.
    let mut budget = load(&p).await;
    let (loaded, statements) = capture_sql(budget.load_bills_reserved(&p.w)).await;
    loaded.unwrap();
    assert_eq!(
        1,
        statements
            .iter()
            .filter(|sql| sql.contains("o.status = 'scheduled'"))
            .count(),
        "the open obligations are read once for all the lines: {statements:?}"
    );

    let (reserved, statements): (HashMap<Uuid, Decimal>, Vec<String>) = capture_sql(async {
        budget
            .category_views()
            .map(|bc| (bc.category().id.unwrap(), bc.bills_reserved().amount()))
            .collect()
    })
    .await;
    assert!(
        statements.is_empty(),
        "reading the lines' reservations queries nothing: {statements:?}"
    );
    assert_eq!(d(120), reserved[&p.sub_with]);
    assert_eq!(d(0), reserved[&p.parent]);
}

/// Sure: test/models/budget_category_test.rb: "bills_paid sums the period's bill payments, subcategories included"
#[tokio::test]
async fn bills_paid_sums_the_period_s_bill_payments_subcategories_included() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    // travel_to @budget.start_date: tomorrow's entries are scheduled, not spending already paid.
    let rent = create_bill(&p.w, p.parent, 30, "Parent bill", depository()).await;
    let dinner_club = create_bill(&p.w, p.sub_with, 120, "Dinner club", depository()).await;
    pay_bill(&p.w, rent, start).await;
    pay_bill(&p.w, rent, months_before(start, 1)).await;
    pay_bill(&p.w, dinner_club, start).await;
    pay_bill(&p.w, dinner_club, after(start, 1)).await;

    let budget = load_on(&p.w, p.budget, start).await;

    assert_eq!(d(150), view(&budget, p.parent).bills_paid());
    assert_eq!(d(120), view(&budget, p.sub_with).bills_paid());
    assert_eq!(d(0), view(&budget, p.sub_inh).bills_paid());
}

/// Sure: test/models/budget_category_test.rb: "bills_paid loads the budget's payments once for all its categories"
#[tokio::test]
async fn bills_paid_loads_the_budget_s_payments_once_for_all_its_categories() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let bill = create_bill(&p.w, p.sub_with, 120, "Bill", depository()).await;
    pay_bill(&p.w, bill, start).await;

    // Sure reads the first line's payments, which loads the set for the budget, and asserts the
    // other lines answer without a query. Here `Budget::load` reads the payments once for the
    // whole budget, and the lines' accessors are plain reads of what it loaded.
    let (budget, statements) = capture_sql(load(&p)).await;
    assert_eq!(
        1,
        statements
            .iter()
            .filter(|sql| sql.contains("FROM recurring_allocations ra"))
            .count(),
        "the bill payments are read once for the whole budget: {statements:?}"
    );

    let (paid, statements): (Vec<(Uuid, Decimal)>, Vec<String>) = capture_sql(async {
        budget
            .category_views()
            .map(|bc| (bc.category().id.unwrap(), bc.bills_paid()))
            .collect()
    })
    .await;
    assert!(
        statements.is_empty(),
        "reading the lines' payments queries nothing: {statements:?}"
    );
    let paid_by_category: HashMap<Uuid, Decimal> = paid.into_iter().collect();
    assert_eq!(d(120), paid_by_category[&p.sub_with]);
    assert_eq!(d(120), paid_by_category[&p.parent]);
    assert_eq!(d(0), paid_by_category[&p.sub_inh]);
}

// --- near_limit? ---

/// Sure: test/models/budget_category_test.rb: "near_limit? ignores a line filled by bills already paid"
#[tokio::test]
async fn near_limit_ignores_a_line_filled_by_bills_already_paid() {
    let p = plan().await;
    let rent = create_bill(&p.w, p.parent, 950, "Rent", depository()).await;
    pay_bill(&p.w, rent, today()).await;

    let budget = load(&p).await;
    let parent = view(&budget, p.parent);

    assert!(parent.percent_of_budget_spent() >= f64::from(NEAR_LIMIT_PERCENT));
    assert!(!parent.near_limit());
}

/// Sure: test/models/budget_category_test.rb: "near_limit? ignores a line filled by a bill paid with a split charge"
#[tokio::test]
async fn near_limit_ignores_a_line_filled_by_a_bill_paid_with_a_split_charge() {
    let p = plan().await;
    let mortgage = create_bill(&p.w, p.parent, 1_400, "Mortgage", depository()).await;
    let entry = pay_bill(&p.w, mortgage, today()).await;
    split_payment(&p.w, entry, &[part(950, p.parent), transfer_part(450)]).await;

    let budget = load(&p).await;
    let parent = view(&budget, p.parent);

    assert_eq!(d(950), parent.bills_paid());
    assert!(!parent.near_limit());
}

/// Sure: test/models/budget_category_test.rb: "near_limit? warns when spending outside bills uses up what bills leave"
#[tokio::test]
async fn near_limit_warns_when_spending_outside_bills_uses_up_what_bills_leave() {
    let p = plan().await;
    let rent = create_bill(&p.w, p.parent, 950, "Rent", depository()).await;
    pay_bill(&p.w, rent, today()).await;
    spend(&p.w, p.parent, 45).await;

    let budget = load(&p).await;

    assert!(view(&budget, p.parent).near_limit());
}

/// Sure: test/models/budget_category_test.rb: "near_limit? warns about a line near its limit when it has no bills"
#[tokio::test]
async fn near_limit_warns_about_a_line_near_its_limit_when_it_has_no_bills() {
    let p = plan().await;
    spend(&p.w, p.parent, 950).await;

    let budget = load(&p).await;

    assert!(view(&budget, p.parent).near_limit());
}

// --- Inheritance, parents and subcategories ---

/// Sure: test/models/budget_category_test.rb: "subcategory with zero budget inherits from parent"
#[tokio::test]
async fn subcategory_with_zero_budget_inherits_from_parent() {
    let p = plan().await;

    let budget = load(&p).await;

    assert!(view(&budget, p.sub_inh).inherits_parent_budget());
    assert!(!view(&budget, p.sub_with).inherits_parent_budget());
    assert!(!view(&budget, p.parent).inherits_parent_budget());
}

/// Sure: test/models/budget_category_test.rb: "parent_budget_category returns parent for subcategories"
#[tokio::test]
async fn parent_budget_category_returns_parent_for_subcategories() {
    let p = plan().await;

    let budget = load(&p).await;

    assert_eq!(
        Some(p.parent_line),
        view(&budget, p.sub_inh)
            .parent_budget_category()
            .map(|bc| bc.id)
    );
    assert_eq!(
        Some(p.parent_line),
        view(&budget, p.sub_with)
            .parent_budget_category()
            .map(|bc| bc.id)
    );
    assert!(view(&budget, p.parent).parent_budget_category().is_none());
}

/// Sure: test/models/budget_category_test.rb: "display_budgeted_spending shows parent budget for inheriting subcategories"
#[tokio::test]
async fn display_budgeted_spending_shows_parent_budget_for_inheriting_subcategories() {
    let p = plan().await;

    let budget = load(&p).await;

    assert_eq!(
        d(1000),
        view(&budget, p.sub_inh).display_budgeted_spending()
    );
    assert_eq!(
        d(300),
        view(&budget, p.sub_with).display_budgeted_spending()
    );
    assert_eq!(d(1000), view(&budget, p.parent).display_budgeted_spending());
}

/// Sure: test/models/budget_category_test.rb: "parent available_to_spend reflects its displayed budget and total spending"
#[tokio::test]
async fn parent_available_to_spend_reflects_its_displayed_budget_and_total_spending() {
    let p = plan().await;
    // The parent's spending from the income statement includes all its children's.
    spend(&p.w, p.sub_with, 100).await;
    spend(&p.w, p.sub_inh, 50).await;

    let budget = load(&p).await;

    // The figures Sure stubs.
    assert_eq!(d(150), view(&budget, p.parent).actual_spending());
    assert_eq!(d(100), view(&budget, p.sub_with).actual_spending());
    assert_eq!(d(50), view(&budget, p.sub_inh).actual_spending());

    assert_eq!(d(850), view(&budget, p.parent).available_to_spend());
    assert_eq!(d(650), view(&budget, p.sub_inh).available_to_spend());
    assert_eq!(d(200), view(&budget, p.sub_with).available_to_spend());
}

/// Sure: test/models/budget_category_test.rb: "inheriting subcategory does not copy parent overspending"
#[tokio::test]
async fn inheriting_subcategory_does_not_copy_parent_overspending() {
    let p = plan().await;
    spend(&p.w, p.parent, 750).await;
    spend(&p.w, p.sub_with, 300).await;

    let budget = load(&p).await;

    // The figures Sure stubs.
    assert_eq!(d(1050), view(&budget, p.parent).actual_spending());
    assert_eq!(d(300), view(&budget, p.sub_with).actual_spending());
    assert_eq!(d(0), view(&budget, p.sub_inh).actual_spending());

    assert_eq!(d(-50), view(&budget, p.parent).available_to_spend());
    assert_eq!(d(0), view(&budget, p.sub_inh).available_to_spend());
    assert!(view(&budget, p.parent).over_budget());
    assert!(!view(&budget, p.sub_inh).over_budget());
}

/// Sure: test/models/budget_category_test.rb: "parent availability includes rollover carried by ring-fenced children"
#[tokio::test]
async fn parent_availability_includes_rollover_carried_by_ring_fenced_children() {
    let p = plan().await;
    set_line_budget_and_rollover(&p).await;
    spend(&p.w, p.sub_with, 150).await;

    let budget = load(&p).await;
    let parent = view(&budget, p.parent);

    // The figures Sure stubs.
    assert_eq!(d(150), parent.actual_spending());
    assert_eq!(d(150), view(&budget, p.sub_with).actual_spending());

    assert_eq!(d(30), parent.available_to_spend());
    assert_eq!(d(30), view(&budget, p.sub_with).available_to_spend());
    assert_eq!(d(0), view(&budget, p.sub_inh).available_to_spend());
    assert_eq!(d(80), parent.display_rolled_over_amount());
    assert!(parent.rolled_over());
    assert!((parent.percent_of_budget_spent() - 83.33).abs() <= 0.01);
    assert!(!parent.over_budget());
    assert!(!parent.near_limit());
}

async fn set_line_budget_and_rollover(p: &Plan) {
    set_budgeted(&p.w, p.parent_line, 100).await;
    set_budgeted(&p.w, p.sub_with_line, 100).await;
    set_rollover(&p.w, p.sub_with_line, true, 80).await;
}

/// Sure: test/models/budget_category_test.rb: "inheriting subcategory excludes ring-fenced sibling funds"
#[tokio::test]
async fn inheriting_subcategory_excludes_ring_fenced_sibling_funds() {
    let p = plan().await;
    set_budgeted(&p.w, p.parent_line, 100).await;
    set_budgeted(&p.w, p.sub_with_line, 80).await;
    spend(&p.w, p.sub_inh, 10).await;

    let budget = load(&p).await;

    // The figures Sure stubs.
    assert_eq!(d(10), view(&budget, p.parent).actual_spending());
    assert_eq!(d(0), view(&budget, p.sub_with).actual_spending());
    assert_eq!(d(10), view(&budget, p.sub_inh).actual_spending());

    assert_eq!(d(90), view(&budget, p.parent).available_to_spend());
    assert_eq!(d(10), view(&budget, p.sub_inh).available_to_spend());
    assert_eq!(50.0, view(&budget, p.sub_inh).percent_of_budget_spent());
}

/// Sure: test/models/budget_category_test.rb: "percent_of_budget_spent for inheriting subcategory uses shared parent budget"
#[tokio::test]
async fn percent_of_budget_spent_for_inheriting_subcategory_uses_shared_parent_budget() {
    let p = plan().await;
    spend(&p.w, p.sub_inh, 100).await;

    let budget = load(&p).await;

    assert_eq!(d(100), view(&budget, p.sub_inh).actual_spending());
    // 100 / 700 (parent budget less the $300 ring-fenced sibling) = 14.29%
    assert!((view(&budget, p.sub_inh).percent_of_budget_spent() - 14.29).abs() <= 0.01);
}

/// Sure: test/models/budget_category_test.rb: "parent with no subcategories works as before"
#[tokio::test]
async fn parent_with_no_subcategories_works_as_before() {
    let p = plan().await;
    // A standalone parent category without subcategories.
    let standalone = category(
        &p.w,
        &unique("Test Entertainment"),
        None,
        "#a855f7",
        "drama",
    )
    .await;
    line(&p.w, p.budget, standalone, 500, "USD").await;
    spend(&p.w, standalone, 200).await;

    let budget = load(&p).await;
    let standalone_bc = view(&budget, standalone);

    assert_eq!(d(200), standalone_bc.actual_spending());
    assert_eq!(d(300), standalone_bc.available_to_spend());
    assert_eq!(40.0, standalone_bc.percent_of_budget_spent());
}

/// Sure: test/models/budget_category_test.rb: "uncategorized budget category returns no subcategories"
#[tokio::test]
async fn uncategorized_budget_category_returns_no_subcategories() {
    let p = plan().await;
    let budget = load(&p).await;
    let uncategorized = BudgetCategory::uncategorized(p.budget, "USD");
    let uncategorized_bc = Bc {
        budget: &budget,
        bc: &uncategorized,
    };

    // Before the fix, this would return all top-level categories because the nil category id
    // matched every root.
    assert!(uncategorized_bc.subcategories().is_empty());
}

/// Sure: test/models/budget_category_test.rb: "subcategories issues no additional queries when budget_categories are already loaded"
#[tokio::test]
async fn subcategories_issues_no_additional_queries_when_budget_categories_are_already_loaded() {
    let p = plan().await;
    let budget = load(&p).await;

    let parent_bc = view(&budget, p.parent);
    let (result, statements) = capture_sql(async { parent_bc.subcategories() }).await;

    assert!(
        statements.is_empty(),
        "subcategories reads the loaded lines: {statements:?}"
    );
    assert_eq!(2, result.len());
}

/// Sure: test/models/budget_category_test.rb: "parent with only inheriting subcategories shares entire budget"
#[tokio::test]
async fn parent_with_only_inheriting_subcategories_shares_entire_budget() {
    let p = plan().await;
    // Set subcategory_with_limit to also inherit.
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    spend(&p.w, p.sub_with, 100).await;
    spend(&p.w, p.sub_inh, 100).await;

    let budget = load(&p).await;

    // The figures Sure stubs.
    assert_eq!(d(200), view(&budget, p.parent).actual_spending());
    assert_eq!(d(100), view(&budget, p.sub_with).actual_spending());
    assert_eq!(d(100), view(&budget, p.sub_inh).actual_spending());

    assert_eq!(d(800), view(&budget, p.parent).available_to_spend());
    assert_eq!(d(800), view(&budget, p.sub_with).available_to_spend());
    assert_eq!(d(800), view(&budget, p.sub_inh).available_to_spend());
}

// --- update_budgeted_spending! ---

/// Sure: test/models/budget_category_test.rb: "update_budgeted_spending! preserves positive parent reserve when subcategory becomes individual"
#[tokio::test]
async fn update_budgeted_spending_preserves_positive_parent_reserve_when_subcategory_becomes_individual()
 {
    let p = plan().await;

    update_budgeted_spending(&p.w, p.sub_inh_line, d(200))
        .await
        .unwrap();

    assert_eq!(
        d(1200),
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
    assert_eq!(
        d(200),
        line_row(&p.w, p.sub_inh_line).await.budgeted_spending
    );
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_inh).inherits_parent_budget());
}

/// Sure: test/models/budget_category_test.rb: "update_budgeted_spending! lowers parent when subcategory returns to shared"
#[tokio::test]
async fn update_budgeted_spending_lowers_parent_when_subcategory_returns_to_shared() {
    let p = plan().await;

    update_budgeted_spending(&p.w, p.sub_with_line, d(0))
        .await
        .unwrap();

    assert_eq!(
        d(700),
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
    let budget = load(&p).await;
    assert!(view(&budget, p.sub_with).inherits_parent_budget());
}

/// Sure: test/models/budget_category_test.rb: "update_budgeted_spending! does not preserve a negative parent reserve"
#[tokio::test]
async fn update_budgeted_spending_does_not_preserve_a_negative_parent_reserve() {
    let p = plan().await;
    // An artificial inconsistent parent total, to verify recovery behavior.
    set_budgeted(&p.w, p.parent_line, 50).await;
    set_budgeted(&p.w, p.sub_inh_line, 50).await;

    update_budgeted_spending(&p.w, p.sub_with_line, d(20))
        .await
        .unwrap();

    assert_eq!(d(70), line_row(&p.w, p.parent_line).await.budgeted_spending);
    assert_eq!(
        d(20),
        line_row(&p.w, p.sub_with_line).await.budgeted_spending
    );
    assert_eq!(
        d(50),
        line_row(&p.w, p.sub_inh_line).await.budgeted_spending
    );
}

// --- Predicates ---

/// Sure: test/models/budget_category_test.rb: "budgeted? returns true only when display_budgeted_spending > 0"
///
/// Sure stubs `display_budgeted_spending` to 100, 0 and nil. The lines below are set up so that it
/// really is 100 and 0 (a decimal is never nil), and each case asserts it.
#[tokio::test]
async fn budgeted_returns_true_only_when_display_budgeted_spending_is_positive() {
    let p = plan().await;
    set_budgeted(&p.w, p.sub_with_line, 100).await;
    let budget = load(&p).await;
    assert_eq!(
        d(100),
        view(&budget, p.sub_with).display_budgeted_spending()
    );
    assert!(view(&budget, p.sub_with).budgeted());

    // Neither the line nor its parent has an allocation: nothing is displayed.
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    set_budgeted(&p.w, p.parent_line, 0).await;
    let budget = load(&p).await;
    assert_eq!(d(0), view(&budget, p.sub_with).display_budgeted_spending());
    assert!(!view(&budget, p.sub_with).budgeted());
}

/// Sure: test/models/budget_category_test.rb: "unbudgeted_with_spending? is true only when not budgeted and has spending"
///
/// Sure stubs `budgeted?` and `actual_spending`; here an inheriting subcategory whose parent has
/// no allocation is the unbudgeted line, and its spending is a real expense.
#[tokio::test]
async fn unbudgeted_with_spending_is_true_only_when_not_budgeted_and_has_spending() {
    let p = plan().await;
    set_budgeted(&p.w, p.parent_line, 0).await;
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    let entry = spend(&p.w, p.sub_with, 10).await;

    // Not budgeted, with spending.
    let budget = load(&p).await;
    let line = view(&budget, p.sub_with);
    assert!(!line.budgeted());
    assert_eq!(d(10), line.actual_spending());
    assert!(line.unbudgeted_with_spending());

    // Budgeted, with spending.
    set_budgeted(&p.w, p.sub_with_line, 300).await;
    let budget = load(&p).await;
    let line = view(&budget, p.sub_with);
    assert!(line.budgeted());
    assert_eq!(d(10), line.actual_spending());
    assert!(!line.unbudgeted_with_spending());

    // Not budgeted, without spending.
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    set_entry_amount(&p.w, entry, 0).await;
    let budget = load(&p).await;
    let line = view(&budget, p.sub_with);
    assert!(!line.budgeted());
    assert_eq!(d(0), line.actual_spending());
    assert!(!line.unbudgeted_with_spending());
}

/// Sure: test/models/budget_category_test.rb: "over_budget_with_budget? requires both budgeted and over_budget"
#[tokio::test]
async fn over_budget_with_budget_requires_both_budgeted_and_over_budget() {
    let p = plan().await;
    let entry = spend(&p.w, p.sub_with, 350).await;

    let budget = load(&p).await;
    assert!(view(&budget, p.sub_with).over_budget_with_budget());

    set_entry_amount(&p.w, entry, 100).await;
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_with).over_budget_with_budget());

    // Not budgeted and over: an inheriting subcategory is never over, so the parent's line, with
    // no budget and spending of its own, carries this state.
    set_budgeted(&p.w, p.parent_line, 0).await;
    spend(&p.w, p.parent, 10).await;
    let budget = load(&p).await;
    assert!(!view(&budget, p.parent).over_budget_with_budget());
}

/// Sure: test/models/budget_category_test.rb: "on_track? is true only when budgeted and not over_budget"
#[tokio::test]
async fn on_track_is_true_only_when_budgeted_and_not_over_budget() {
    let p = plan().await;
    let entry = spend(&p.w, p.sub_with, 0).await;

    let budget = load(&p).await;
    assert!(view(&budget, p.sub_with).on_track());

    set_entry_amount(&p.w, entry, 350).await;
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_with).on_track());

    // Not budgeted and not over: an inheriting subcategory whose parent has no budget.
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    set_budgeted(&p.w, p.parent_line, 0).await;
    set_entry_amount(&p.w, entry, 0).await;
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_with).on_track());
}

/// Sure: test/models/budget_category_test.rb: "any_over_budget? is true if either condition is true"
#[tokio::test]
async fn any_over_budget_is_true_if_either_condition_is_true() {
    let p = plan().await;
    // Not budgeted, with spending: an inheriting subcategory whose parent has no budget.
    set_budgeted(&p.w, p.parent_line, 0).await;
    set_budgeted(&p.w, p.sub_with_line, 0).await;
    let entry = spend(&p.w, p.sub_with, 10).await;
    let budget = load(&p).await;
    assert!(view(&budget, p.sub_with).any_over_budget());

    // Budgeted and over.
    set_budgeted(&p.w, p.sub_with_line, 300).await;
    set_entry_amount(&p.w, entry, 350).await;
    let budget = load(&p).await;
    assert!(view(&budget, p.sub_with).any_over_budget());

    // Budgeted and not over.
    set_entry_amount(&p.w, entry, 0).await;
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_with).any_over_budget());
}

/// Sure: test/models/budget_category_test.rb: "visible_on_track? behavior for different category types"
#[tokio::test]
async fn visible_on_track_behavior_for_different_category_types() {
    let p = plan().await;
    spend(&p.w, p.sub_with, 350).await;

    // 1. not on_track => always false
    let budget = load(&p).await;
    assert!(!view(&budget, p.sub_with).on_track());
    assert!(!view(&budget, p.sub_with).visible_on_track());

    // 2. normal category (not subcategory) => true if on_track
    assert!(view(&budget, p.parent).on_track());
    assert!(view(&budget, p.parent).visible_on_track());

    // 3. subcategory inheriting, no spending => hidden (though on track)
    assert!(view(&budget, p.sub_inh).inherits_parent_budget());
    assert!(view(&budget, p.sub_inh).on_track());
    assert_eq!(d(0), view(&budget, p.sub_inh).actual_spending());
    assert!(!view(&budget, p.sub_inh).visible_on_track());

    // 4. subcategory inheriting, has spending => visible
    spend(&p.w, p.sub_inh, 10).await;
    let budget = load(&p).await;
    assert!(view(&budget, p.sub_inh).on_track());
    assert_eq!(d(10), view(&budget, p.sub_inh).actual_spending());
    assert!(view(&budget, p.sub_inh).visible_on_track());
}

// --- suggested_daily_spending ---

/// Sure: test/models/budget_category_test.rb: "suggested_daily_spending uses budget.end_date for custom month periods"
#[tokio::test]
async fn suggested_daily_spending_uses_budget_end_date_for_custom_month_periods() {
    let p = plan().await;
    sqlx::query("UPDATE families SET month_start_day = $2 WHERE id = $1")
        .bind(p.w.family_id)
        .bind(15_i32)
        .execute(&*p.w.db)
        .await
        .unwrap();
    // Sure travels to June 1st: today is in the calendar month after the period starts (May 15).
    // Here today is the first of the current month, and the period runs from the 15th of the
    // month before to the 14th of this one.
    let today = beginning_of_month(today());
    sqlx::query("UPDATE budgets SET start_date = $2, end_date = $3 WHERE id = $1")
        .bind(p.budget)
        .bind(months_before(today, 1) + Days::new(14))
        .bind(today + Days::new(13))
        .execute(&*p.w.db)
        .await
        .unwrap();

    let budget = load_on(&p.w, p.budget, today).await;
    assert!(budget.current());
    let line = view(&budget, p.parent);
    assert_eq!(d(0), line.actual_spending());
    let suggestion = line.suggested_daily_spending();

    assert!(
        suggestion.is_some(),
        "expected suggested_daily_spending when current period spans calendar months"
    );
    let (amount, days_remaining) = suggestion.unwrap();
    assert_eq!(14, days_remaining);
    assert_eq!(d(1000) / d(14), amount.amount());
}

// --- move_allocation! ---

/// Sure: test/models/budget_category_test.rb: "moving money between two top-level envelopes conserves the total"
#[tokio::test]
async fn moving_money_between_two_top_level_envelopes_conserves_the_total() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 200).await;
    let before = load(&p).await.allocated_spending();

    mv(&p.w, p.parent_line, destination, d(50)).await.unwrap();

    assert_eq!(
        d(950),
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
    assert_eq!(d(250), line_row(&p.w, destination).await.budgeted_spending);
    assert_eq!(
        before,
        load(&p).await.allocated_spending(),
        "allocated_spending must be invariant"
    );
}

/// Sure: test/models/budget_category_test.rb: "moving the whole allocation is allowed, moving one cent more is not"
#[tokio::test]
async fn moving_the_whole_allocation_is_allowed_moving_one_cent_more_is_not() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;
    let whole = line_row(&p.w, p.sub_with_line).await.budgeted_spending;

    let refused = mv(&p.w, p.sub_with_line, destination, whole + dec("0.01")).await;
    assert!(
        matches!(refused, Err(MoveError::Invalid { .. })),
        "one cent more than the allocation must be refused"
    );

    mv(&p.w, p.sub_with_line, destination, whole).await.unwrap();
    assert_eq!(
        d(0),
        line_row(&p.w, p.sub_with_line).await.budgeted_spending
    );
    assert_eq!(whole, line_row(&p.w, destination).await.budgeted_spending);
}

/// Sure: test/models/budget_category_test.rb: "an amount larger than the source allocation is refused"
#[tokio::test]
async fn an_amount_larger_than_the_source_allocation_is_refused() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;

    let result = mv(&p.w, p.parent_line, destination, d(1001)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();

    assert_eq!(Some(MoveReason::InsufficientFunds), error.reason());
    assert_eq!(
        d(1000),
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
}

/// Sure: test/models/budget_category_test.rb: "a zero or negative amount is refused"
#[tokio::test]
async fn a_zero_or_negative_amount_is_refused() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;

    for amount in [0, -50] {
        let result = mv(&p.w, p.parent_line, destination, d(amount)).await;
        assert!(
            matches!(result, Err(MoveError::Invalid { .. })),
            "the move must be refused"
        );
        let error = result.unwrap_err();
        assert_eq!(Some(MoveReason::NonPositiveAmount), error.reason());
    }
}

/// Sure: test/models/budget_category_test.rb: "categories from two different budgets cannot exchange money"
#[tokio::test]
async fn categories_from_two_different_budgets_cannot_exchange_money() {
    let p = plan().await;
    let start = budget_start(&p.w, p.budget).await;
    let other_budget: Uuid = sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', now(), now()) RETURNING id",
    )
    .bind(p.w.family_id)
    .bind(months_before(start, 1))
    .bind(start - Days::new(1))
    .fetch_one(&*p.w.db)
    .await
    .unwrap();
    let foreign_category = category(&p.w, &unique("Test Foreign"), None, "#e99537", "shapes").await;
    let foreign = line(&p.w, other_budget, foreign_category, 100, "USD").await;

    let result = mv(&p.w, p.parent_line, foreign, d(10)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();

    assert_eq!(Some(MoveReason::DifferentBudgets), error.reason());
}

/// Sure: test/models/budget_category_test.rb: "a category cannot move money to itself"
#[tokio::test]
async fn a_category_cannot_move_money_to_itself() {
    let p = plan().await;

    let result = mv(&p.w, p.parent_line, p.parent_line, d(10)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();

    assert_eq!(Some(MoveReason::SameCategory), error.reason());
}

/// Sure: test/models/budget_category_test.rb: "money cannot move between a parent and its own subcategory, in either direction"
#[tokio::test]
async fn money_cannot_move_between_a_parent_and_its_own_subcategory_in_either_direction() {
    let p = plan().await;

    for (from, to) in [
        (p.parent_line, p.sub_with_line),
        (p.sub_with_line, p.parent_line),
    ] {
        let result = mv(&p.w, from, to, d(50)).await;
        assert!(
            matches!(result, Err(MoveError::Invalid { .. })),
            "the move must be refused"
        );
        let error = result.unwrap_err();
        assert_eq!(Some(MoveReason::ParentChild), error.reason());
    }
}

/// Sure: test/models/budget_category_test.rb: "Uncategorized can neither give nor receive"
#[tokio::test]
async fn uncategorized_can_neither_give_nor_receive() {
    let p = plan().await;
    let uncategorized = BudgetCategory::uncategorized(p.budget, "USD");
    let parent = line_row(&p.w, p.parent_line).await;

    let result = move_allocation(&p.w, &uncategorized, &parent, d(10)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();
    assert_eq!(Some(MoveReason::Uncategorized), error.reason());

    let result = move_allocation(&p.w, &parent, &uncategorized, d(10)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();
    assert_eq!(Some(MoveReason::Uncategorized), error.reason());
}

/// Sure: test/models/budget_category_test.rb: "a move out of a subcategory keeps its parent consistent"
#[tokio::test]
async fn a_move_out_of_a_subcategory_keeps_its_parent_consistent() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;
    let before = load(&p).await.allocated_spending();

    mv(&p.w, p.sub_with_line, destination, d(100))
        .await
        .unwrap();

    assert_eq!(
        d(200),
        line_row(&p.w, p.sub_with_line).await.budgeted_spending
    );
    assert_eq!(d(100), line_row(&p.w, destination).await.budgeted_spending);
    assert_eq!(
        d(900),
        line_row(&p.w, p.parent_line).await.budgeted_spending,
        "the parent must absorb its subcategory's decrease"
    );
    assert_eq!(
        before,
        load(&p).await.allocated_spending(),
        "allocated_spending must be invariant"
    );
}

/// Sure: test/models/budget_category_test.rb: "a parent can only send away its own reserve, not its children's money"
#[tokio::test]
async fn a_parent_can_only_send_away_its_own_reserve_not_its_children_s_money() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;
    let parent_gross = line_row(&p.w, p.parent_line).await.budgeted_spending;
    let ring_fenced = line_row(&p.w, p.sub_with_line).await.budgeted_spending;
    let reserve = parent_gross - ring_fenced;

    assert!(
        ring_fenced > d(0),
        "fixture should ring-fence part of the parent"
    );

    let result = mv(&p.w, p.parent_line, destination, reserve + d(1)).await;
    assert!(
        matches!(result, Err(MoveError::Invalid { .. })),
        "the move must be refused"
    );
    let error = result.unwrap_err();
    assert_eq!(Some(MoveReason::InsufficientFunds), error.reason());

    assert_eq!(
        parent_gross,
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
}

/// Sure: test/models/budget_category_test.rb: "a parent may still send away every penny of its own reserve"
#[tokio::test]
async fn a_parent_may_still_send_away_every_penny_of_its_own_reserve() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;
    let reserve = line_row(&p.w, p.parent_line).await.budgeted_spending
        - line_row(&p.w, p.sub_with_line).await.budgeted_spending;
    let before_total = load(&p).await.allocated_spending();

    mv(&p.w, p.parent_line, destination, reserve).await.unwrap();

    assert_eq!(reserve, line_row(&p.w, destination).await.budgeted_spending);
    assert_eq!(
        before_total,
        load(&p).await.allocated_spending(),
        "allocated_spending must be invariant"
    );
}

/// Sure: test/models/budget_category_test.rb: "a move between two subcategories of the same parent leaves the parent alone"
#[tokio::test]
async fn a_move_between_two_subcategories_of_the_same_parent_leaves_the_parent_alone() {
    let p = plan().await;
    let before_parent = line_row(&p.w, p.parent_line).await.budgeted_spending;
    let before_total = load(&p).await.allocated_spending();
    update_budgeted_spending(&p.w, p.sub_inh_line, d(100))
        .await
        .unwrap();

    mv(&p.w, p.sub_with_line, p.sub_inh_line, d(50))
        .await
        .unwrap();

    assert_eq!(
        d(250),
        line_row(&p.w, p.sub_with_line).await.budgeted_spending
    );
    assert_eq!(
        d(150),
        line_row(&p.w, p.sub_inh_line).await.budgeted_spending
    );
    assert_eq!(
        before_parent + d(100),
        line_row(&p.w, p.parent_line).await.budgeted_spending
    );
    assert_eq!(before_total + d(100), load(&p).await.allocated_spending());
}

/// Sure: test/models/budget_category_test.rb: "move_allocation! does not recompute the rollover chain itself"
///
/// Sure mocks `Budget::RolloverCalculator#recompute!` to be never called. Two things show it here:
/// the move takes no advisory lock (the calculator's lock, taken under the move's row locks, is
/// what would deadlock two concurrent moves), and the parent's stale carry is left as it is. The
/// carry is stale because no earlier month carries anything in, so a recompute would rewrite it to
/// zero; the last assertion proves that.
#[tokio::test]
async fn move_allocation_does_not_recompute_the_rollover_chain_itself() {
    let p = plan().await;
    let destination = other_line(&p, "Test Transport", 0).await;
    set_rollover(&p.w, p.parent_line, true, 77).await;

    let (moved, statements) = capture_sql(mv(&p.w, p.parent_line, destination, d(10))).await;
    moved.unwrap();

    assert!(
        statements
            .iter()
            .all(|sql| !sql.contains("pg_advisory_xact_lock")),
        "a move never takes the chain's lock: {statements:?}"
    );
    assert_eq!(
        d(77),
        line_row(&p.w, p.parent_line)
            .await
            .rolled_over_amount_stored
    );

    let family = FamilyInfo::load(&p.w, p.w.family_id, today())
        .await
        .unwrap();
    RolloverCalculator::new(&family, &RolloverCache::default())
        .recompute(&p.w)
        .await
        .unwrap();
    assert_eq!(
        d(0),
        line_row(&p.w, p.parent_line)
            .await
            .rolled_over_amount_stored,
        "a recompute would have rewritten the carry"
    );
}
