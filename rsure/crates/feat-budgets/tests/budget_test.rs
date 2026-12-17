//! Port of Sure's `test/models/budget_test.rb`.
//!
//! Where Sure stubs a figure with Mocha (`actual_income`, `available_to_spend`, a line's
//! `budget_category_actual_spending`), the test enters transactions that produce the same figure,
//! and asserts the figure it stood in for so a wrong setup cannot pass silently.
//!
//! Skipped, not ported:
//! - "a household budget bootstrapped for a member reads only the accounts that member can see":
//!   per-user account sharing is dropped (single user).

mod common;

use chrono::{Datelike, Days, Months, NaiveDate};
use common::{
    Bill, World, allocate, create_bill, dec, family_info, label, pay_bill, today, txn, world,
    world_of,
};
use feat_budgets::budget::{
    Budget, beginning_of_month, budget_date_valid, date_to_param, end_of_month,
};
use feat_budgets::budget_category::{
    BudgetCategory, set_rollover_enabled, update_budgeted_spending,
};
use feat_budgets::family::FamilyInfo;
use feat_budgets::records::{
    BudgetAmounts, copy_from, find_or_bootstrap, most_recent_initialized_budget,
    sync_budget_categories, update_amounts,
};
use feat_budgets::rollover::{RolloverCache, RolloverCalculator};
use kernel::money::Money;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `travel_to day`: the family's today is `day`.
fn at(family: &FamilyInfo, day: NaiveDate) -> FamilyInfo {
    FamilyInfo {
        today: day,
        ..family.clone()
    }
}

fn months_ago(months: u32) -> NaiveDate {
    today() - Months::new(months)
}

async fn insert_budget(
    w: &World,
    start: NaiveDate,
    end: NaiveDate,
    budgeted: Option<Decimal>,
    expected: Option<Decimal>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budgets (family_id, start_date, end_date, currency, budgeted_spending, \
           expected_income, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, $5, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(start)
    .bind(end)
    .bind(budgeted)
    .bind(expected)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

/// `budget.budget_categories.create!(category:, budgeted_spending:, currency: "USD")`.
async fn insert_line(w: &World, budget: Uuid, category: Uuid, budgeted: Decimal) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, \
           rollover_enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', false, now(), now()) RETURNING id",
    )
    .bind(budget)
    .bind(category)
    .bind(budgeted)
    .fetch_one(&*w.db)
    .await
    .unwrap()
}

async fn line_id(w: &World, budget: Uuid, category: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM budget_categories WHERE budget_id = $1 AND category_id = $2")
        .bind(budget)
        .bind(category)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

/// `budget_category.update_column(:rolled_over_amount, amount)`.
async fn set_rolled_over(w: &World, line: Uuid, amount: Decimal) {
    sqlx::query("UPDATE budget_categories SET rolled_over_amount = $2 WHERE id = $1")
        .bind(line)
        .bind(amount)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `@family.update!(month_start_day:)`.
async fn set_month_start_day(w: &World, day: i32) {
    sqlx::query("UPDATE families SET month_start_day = $2 WHERE id = $1")
        .bind(w.family_id)
        .bind(day)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `Entry.find_by(...).destroy!`.
async fn delete_entry(w: &World, entry: Uuid) {
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry)
        .execute(&*w.db)
        .await
        .unwrap();
}

/// `pay_bill(bill, date:, category: nil)`: the entry is uncategorized, the bill keeps its category.
async fn pay_bill_uncategorized(w: &World, bill: Bill, date: NaiveDate) -> Uuid {
    let entry = w
        .transaction(txn(bill.account, bill.amount).date(date))
        .await;
    let occurrence: Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences (recurring_transaction_id, family_id, original_due_on, \
           due_on, currency, expected_amount, status, closed_at, closed_source, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', $4, 'paid', now(), 'auto', now(), now()) RETURNING id",
    )
    .bind(bill.id)
    .bind(w.family_id)
    .bind(date)
    .bind(Decimal::from(bill.amount))
    .fetch_one(&*w.db)
    .await
    .unwrap();
    allocate(
        w,
        occurrence,
        entry,
        bill.amount,
        "confirmed",
        "auto_matched",
    )
    .await;
    entry
}

/// The line of `category` in a loaded budget.
fn line(budget: &Budget, category: Uuid) -> &BudgetCategory {
    budget
        .categories
        .iter()
        .find(|bc| bc.category_id == Some(category))
        .expect("the budget has a line for the category")
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? allows going back 2 years even without entries"
#[tokio::test]
async fn budget_date_valid_allows_going_back_2_years_even_without_entries() {
    let w = world().await;
    let family = family_info(&w).await;
    let two_years_ago = beginning_of_month(months_ago(24));
    assert!(budget_date_valid(two_years_ago, &family));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? allows going back to earliest entry date if more than 2 years ago"
#[tokio::test]
async fn budget_date_valid_allows_going_back_to_earliest_entry_date_if_more_than_2_years_ago() {
    let w = world().await;
    let old_account = w.account("Old Account", "Depository", "USD", 1000).await;
    w.transaction(
        txn(old_account, 100)
            .category(label("income"))
            .date(months_ago(36)),
    )
    .await;
    let family = family_info(&w).await;
    assert!(budget_date_valid(
        beginning_of_month(months_ago(36)),
        &family
    ));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? does not allow dates before earliest entry or 2 years ago"
#[tokio::test]
async fn budget_date_valid_does_not_allow_dates_before_earliest_entry_or_2_years_ago() {
    let w = world().await;
    let account = w.account("Test Account", "Depository", "USD", 500).await;
    w.transaction(
        txn(account, 100)
            .category(label("income"))
            .date(months_ago(12)),
    )
    .await;
    let family = family_info(&w).await;
    assert!(!budget_date_valid(
        beginning_of_month(months_ago(36)),
        &family
    ));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? allows future dates up to 2 years ahead"
#[tokio::test]
async fn budget_date_valid_allows_future_dates_up_to_2_years_ahead() {
    let w = world().await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    assert!(budget_date_valid(bom + Months::new(1), &family));
    assert!(budget_date_valid(bom + Months::new(24), &family));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? does not allow future dates beyond 2 years ahead"
#[tokio::test]
async fn budget_date_valid_does_not_allow_future_dates_beyond_2_years_ahead() {
    let w = world().await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    assert!(!budget_date_valid(
        bom + Months::new(24) + Months::new(1),
        &family
    ));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? for custom month start allows dates up to 2 years ahead"
#[tokio::test]
async fn budget_date_valid_for_custom_month_start_allows_dates_up_to_2_years_ahead() {
    let w = world().await;
    set_month_start_day(&w, 15).await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let cap_start = family.current_custom_month_period().start_date() + Months::new(24);
    assert!(budget_date_valid(cap_start, &family));
}

/// Sure: test/models/budget_test.rb: "budget_date_valid? for custom month start does not allow dates beyond 2 years ahead"
#[tokio::test]
async fn budget_date_valid_for_custom_month_start_does_not_allow_dates_beyond_2_years_ahead() {
    let w = world().await;
    set_month_start_day(&w, 15).await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let beyond_cap =
        family.current_custom_month_period().start_date() + Months::new(24) + Months::new(1);
    assert!(!budget_date_valid(beyond_cap, &family));
}

/// Sure: test/models/budget_test.rb: "previous_budget_param returns nil when date is too old"
#[tokio::test]
async fn previous_budget_param_returns_nil_when_date_is_too_old() {
    let w = world().await;
    let family = family_info(&w).await;
    let two_years_ago = beginning_of_month(months_ago(24));
    let id = insert_budget(&w, two_years_ago, end_of_month(two_years_ago), None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();
    assert_eq!(budget.previous_budget_param(), None);
}

/// Sure: test/models/budget_test.rb: "next_budget_param returns next month when current month budget is selected"
#[tokio::test]
async fn next_budget_param_returns_next_month_when_current_month_budget_is_selected() {
    let w = world().await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let id = insert_budget(&w, bom, end_of_month(bom), None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();
    assert_eq!(
        budget.next_budget_param(),
        Some(date_to_param(bom + Months::new(1)))
    );
}

/// Sure: test/models/budget_test.rb: "next_budget_param returns nil at future cap"
#[tokio::test]
async fn next_budget_param_returns_nil_at_future_cap() {
    let w = world().await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let cap_start = bom + Months::new(24);
    let id = insert_budget(&w, cap_start, end_of_month(cap_start), None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();
    assert_eq!(budget.next_budget_param(), None);
}

/// Sure: test/models/budget_test.rb: "next_budget_param returns nil at future cap for custom month start"
#[tokio::test]
async fn next_budget_param_returns_nil_at_future_cap_for_custom_month_start() {
    let w = world().await;
    set_month_start_day(&w, 15).await;
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let cap_start = family.current_custom_month_period().start_date() + Months::new(24);
    let end = cap_start + Months::new(1) - Days::new(1);
    let id = insert_budget(&w, cap_start, end, None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();
    assert_eq!(budget.next_budget_param(), None);
}

/// Sure: test/models/budget_test.rb: "actual_spending nets refunds against expenses in same category"
#[tokio::test]
async fn actual_spending_nets_refunds_against_expenses_in_same_category() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let bom = beginning_of_month(today());
    let budget = find_or_bootstrap(&w, &family, bom, &cache)
        .await
        .unwrap()
        .expect("a valid month");

    let healthcare = w.category("Healthcare", None).await;
    sync_budget_categories(&w, &family, budget.row.id)
        .await
        .unwrap();
    let healthcare_line = line_id(&w, budget.row.id, healthcare).await;
    update_budgeted_spending(&w, healthcare_line, dec("200"))
        .await
        .unwrap();

    let account = label("depository");
    // A $500 expense.
    w.transaction(txn(account, 500).category(healthcare)).await;
    // A $200 refund (negative amount = income classification in the SQL).
    w.transaction(txn(account, -200).category(healthcare)).await;

    // Budget category should show net spending: $500 - $200 = $300
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    assert_eq!(
        budget.budget_category_actual_spending(line(&budget, healthcare)),
        dec("300")
    );
}

/// Sure: test/models/budget_test.rb: "budget_category_actual_spending does not go below zero"
#[tokio::test]
async fn budget_category_actual_spending_does_not_go_below_zero() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let bom = beginning_of_month(today());
    let budget = find_or_bootstrap(&w, &family, bom, &cache)
        .await
        .unwrap()
        .expect("a valid month");

    let category = w.category("Returns Only", None).await;
    sync_budget_categories(&w, &family, budget.row.id)
        .await
        .unwrap();
    let category_line = line_id(&w, budget.row.id, category).await;
    update_budgeted_spending(&w, category_line, dec("100"))
        .await
        .unwrap();

    // Only a refund, no expense
    w.transaction(txn(label("depository"), -50).category(category))
        .await;

    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    assert_eq!(
        budget.budget_category_actual_spending(line(&budget, category)),
        dec("0")
    );
}

/// Sure: test/models/budget_test.rb: "near_limit? counts only spending outside bills"
#[tokio::test]
async fn near_limit_counts_only_spending_outside_bills() {
    let w = world().await;
    // Three months back keeps the fixture entries out.
    let day = months_ago(3).with_day(15).unwrap();
    let category = w.category("Near limit budget", None).await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let budget_id = insert_budget(
        &w,
        beginning_of_month(day),
        end_of_month(day),
        Some(dec("1000")),
        Some(dec("2000")),
    )
    .await;
    insert_line(&w, budget_id, category, dec("1000")).await;
    let family = at(&family_info(&w).await, day);

    let bill = create_bill(&w, category, 950, "Rent", account).await;
    pay_bill(&w, bill, day.with_day(3).unwrap()).await;
    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    assert!(budget.percent_of_budget_spent() >= 90.0);
    assert!(!budget.near_limit());

    w.transaction(
        txn(account, 45)
            .category(category)
            .date(day.with_day(4).unwrap()),
    )
    .await;
    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    assert!(budget.near_limit());
}

/// Sure: test/models/budget_test.rb: "near_limit? counts no more bills than a line's spending after refunds"
#[tokio::test]
async fn near_limit_counts_no_more_bills_than_a_line_s_spending_after_refunds() {
    let w = world().await;
    // A refund in the bill's category brings that line's spending to 50, so only
    // 50 of the budget's spending is bills; the 860 elsewhere fills what is left.
    let day = months_ago(3).with_day(15).unwrap();
    let home = w.category("Refund Home", None).await;
    let food = w.category("Refund Food", None).await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let budget_id = insert_budget(
        &w,
        beginning_of_month(day),
        end_of_month(day),
        Some(dec("1000")),
        Some(dec("2000")),
    )
    .await;
    insert_line(&w, budget_id, home, dec("500")).await;
    insert_line(&w, budget_id, food, dec("500")).await;
    let family = at(&family_info(&w).await, day);

    let bill = create_bill(&w, home, 950, "Insurance", account).await;
    pay_bill(&w, bill, day.with_day(3).unwrap()).await;
    w.transaction(
        txn(account, -900)
            .category(home)
            .date(day.with_day(4).unwrap()),
    )
    .await;
    w.transaction(
        txn(account, 860)
            .category(food)
            .date(day.with_day(5).unwrap()),
    )
    .await;

    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    assert!(budget.near_limit());
}

/// Sure: test/models/budget_test.rb: "near_limit? counts uncategorized bill payments as bills"
#[tokio::test]
async fn near_limit_counts_uncategorized_bill_payments_as_bills() {
    let w = world().await;
    // Uncategorized spending is part of actual_spending, so a bill paid from
    // an uncategorized entry is part of the bills too.
    let day = months_ago(3).with_day(15).unwrap();
    let category = w.category("Uncategorized bill", None).await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let budget_id = insert_budget(
        &w,
        beginning_of_month(day),
        end_of_month(day),
        Some(dec("1000")),
        Some(dec("2000")),
    )
    .await;
    let family = at(&family_info(&w).await, day);

    let bill = create_bill(&w, category, 950, "Rent", account).await;
    pay_bill_uncategorized(&w, bill, day.with_day(3).unwrap()).await;

    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    assert!(budget.percent_of_budget_spent() >= 90.0);
    assert!(!budget.near_limit());
}

/// Sure: test/models/budget_test.rb: "uncategorized budget category actual spending reflects uncategorized transactions"
#[tokio::test]
async fn uncategorized_budget_category_actual_spending_reflects_uncategorized_transactions() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let bom = beginning_of_month(today());
    let budget = find_or_bootstrap(&w, &family, bom, &cache)
        .await
        .unwrap()
        .expect("a valid month");

    w.transaction(txn(label("depository"), 75)).await;

    sync_budget_categories(&w, &family, budget.row.id)
        .await
        .unwrap();
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();

    let spending = budget.budget_category_actual_spending(&budget.uncategorized);
    assert!(
        spending >= dec("75"),
        "Uncategorized actual spending should include the $75 transaction, got {spending}"
    );
}

/// Sure: test/models/budget_test.rb: "to_donut_segments_json only includes top-level budget categories"
///
/// Sure stubs `allocations_valid?`, `available_to_spend` (200) and the two top-level lines'
/// spending (63.11 and 25). Here the budget is 288.11 and those two amounts are real expenses, so
/// what is left to spend is the stubbed 200.
#[tokio::test]
async fn to_donut_segments_json_only_includes_top_level_budget_categories() {
    let w = world().await;
    let family = family_info(&w).await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let parent = w.category("Transport", None).await;
    let child = w.category("Petrol", Some(parent)).await;
    let standalone = w.category("Shopping", None).await;

    let bom = beginning_of_month(today());
    let budget_id = insert_budget(&w, bom, end_of_month(bom), Some(dec("288.11")), None).await;
    let parent_line = insert_line(&w, budget_id, parent, dec("150")).await;
    let child_line = insert_line(&w, budget_id, child, dec("50")).await;
    let standalone_line = insert_line(&w, budget_id, standalone, dec("100")).await;
    w.transaction(txn(account, 0).amount("63.11").category(parent))
        .await;
    w.transaction(txn(account, 25).category(standalone)).await;

    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    assert!(budget.allocations_valid());
    assert_eq!(budget.available_to_spend(), dec("200"));
    assert_eq!(budget.uncategorized_view().actual_spending(), dec("0"));

    let segments = budget.to_donut_segments();
    let segment_ids: Vec<&str> = segments.iter().map(|segment| segment.id.as_str()).collect();

    assert_eq!(segments.len(), 3);
    assert!(segment_ids.contains(&parent_line.to_string().as_str()));
    assert!(segment_ids.contains(&standalone_line.to_string().as_str()));
    assert!(segment_ids.contains(&"unused"));
    assert!(!segment_ids.contains(&child_line.to_string().as_str()));

    let amount_of = |id: &str| {
        segments
            .iter()
            .find(|segment| segment.id == id)
            .unwrap_or_else(|| panic!("a segment {id}"))
            .amount
    };
    assert_eq!(amount_of(&parent_line.to_string()), dec("63.11"));
    assert_eq!(amount_of(&standalone_line.to_string()), dec("25"));
    assert_eq!(amount_of("unused"), dec("200"));
}

/// Sure: test/models/budget_test.rb: "to_donut_segments_json includes uncategorized spending"
#[tokio::test]
async fn to_donut_segments_json_includes_uncategorized_spending() {
    let w = world().await;
    let family = family_info(&w).await;
    let account = w.account("Checking", "Depository", "USD", 0).await;
    let category = w.category("Groceries", None).await;

    let bom = beginning_of_month(today());
    let budget_id = insert_budget(&w, bom, end_of_month(bom), Some(dec("100")), None).await;
    insert_line(&w, budget_id, category, dec("100")).await;

    w.transaction(txn(account, 125)).await;

    let budget = Budget::load(&w, &family, budget_id).await.unwrap();
    let uncategorized = budget.uncategorized_view();
    let segments = budget.to_donut_segments();
    let uncategorized_segment = segments
        .iter()
        .find(|segment| segment.id == uncategorized.id.to_string());

    assert_eq!(budget.actual_spending(), dec("125"));
    assert_eq!(uncategorized.actual_spending(), dec("125"));
    assert!(uncategorized_segment.is_some());
    assert_eq!(uncategorized_segment.unwrap().amount, dec("125"));
}

/// Sure: test/models/budget_test.rb: "actual_spending subtracts uncategorized refunds"
#[tokio::test]
async fn actual_spending_subtracts_uncategorized_refunds() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let bom = beginning_of_month(today());
    let budget = find_or_bootstrap(&w, &family, bom, &cache)
        .await
        .unwrap()
        .expect("a valid month");
    let account = label("depository");

    // An uncategorized expense
    w.transaction(txn(account, 400)).await;
    // An uncategorized refund
    let refund = w.transaction(txn(account, -150)).await;

    sync_budget_categories(&w, &family, budget.row.id)
        .await
        .unwrap();
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    let spending_with_refund = budget.actual_spending();

    // Remove the refund and check spending increases
    delete_entry(&w, refund).await;
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    let spending_without_refund = budget.actual_spending();

    assert_eq!(spending_without_refund - spending_with_refund, dec("150"));
}

/// Sure: test/models/budget_test.rb: "actual_spending excludes scheduled (future-dated) entries"
#[tokio::test]
async fn actual_spending_excludes_scheduled_future_dated_entries() {
    let w = world_of("dylan_family").await;
    let cache = RolloverCache::default();
    let bom = beginning_of_month(today());
    let family = at(&family_info(&w).await, bom);
    let budget = find_or_bootstrap(&w, &family, bom, &cache)
        .await
        .unwrap()
        .expect("a valid month");
    let account = label("depository");

    let healthcare = w.category("Healthcare", None).await;
    sync_budget_categories(&w, &family, budget.row.id)
        .await
        .unwrap();
    let healthcare_line = line_id(&w, budget.row.id, healthcare).await;
    update_budgeted_spending(&w, healthcare_line, dec("200"))
        .await
        .unwrap();

    // A bill scheduled for later this month -- hasn't happened yet
    w.transaction(
        txn(account, 150)
            .category(healthcare)
            .date(bom + Days::new(10)),
    )
    .await;

    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    assert_eq!(
        budget.budget_category_actual_spending(line(&budget, healthcare)),
        dec("0")
    );
}

/// Sure: test/models/budget_test.rb: "most_recent_initialized_budget returns latest initialized budget before this one"
#[tokio::test]
async fn most_recent_initialized_budget_returns_latest_initialized_budget_before_this_one() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();

    // Create an older initialized budget (2 months ago)
    let older_id = insert_budget(
        &w,
        beginning_of_month(months_ago(2)),
        end_of_month(months_ago(2)),
        Some(dec("3000")),
        Some(dec("5000")),
    )
    .await;

    // Create a middle uninitialized budget (1 month ago)
    insert_budget(
        &w,
        beginning_of_month(months_ago(1)),
        end_of_month(months_ago(1)),
        None,
        None,
    )
    .await;

    let current = find_or_bootstrap(&w, &family, today(), &cache)
        .await
        .unwrap()
        .expect("a valid month");

    let previous = most_recent_initialized_budget(&w, &current.row)
        .await
        .unwrap();
    assert_eq!(previous.map(|budget| budget.id), Some(older_id));
}

/// Sure: test/models/budget_test.rb: "most_recent_initialized_budget returns nil when none exist"
#[tokio::test]
async fn most_recent_initialized_budget_returns_nil_when_none_exist() {
    let w = world().await;
    let family = family_info(&w).await;
    let bom = beginning_of_month(today());
    let id = insert_budget(&w, bom, end_of_month(bom), None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();

    let previous = most_recent_initialized_budget(&w, &budget.row)
        .await
        .unwrap();
    assert!(previous.is_none());
}

/// Sure: test/models/budget_test.rb: "copy_from copies budgeted_spending expected_income and matching category budgets"
#[tokio::test]
async fn copy_from_copies_budgeted_spending_expected_income_and_matching_category_budgets() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let food = label("food_and_drink");

    // Use past months to avoid fixture conflict (fixture :one is at Date.current for dylan_family)
    let source = find_or_bootstrap(&w, &family, months_ago(2), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        source.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("4000"))),
            expected_income: Some(Some(dec("6000"))),
        },
    )
    .await
    .unwrap();
    update_budgeted_spending(&w, line_id(&w, source.row.id, food).await, dec("500"))
        .await
        .unwrap();

    let target = find_or_bootstrap(&w, &family, months_ago(1), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    assert!(target.row.budgeted_spending.is_none());

    copy_from(&w, &family, &cache, target.row.id, source.row.id)
        .await
        .unwrap();
    let target = Budget::load(&w, &family, target.row.id).await.unwrap();

    assert_eq!(target.row.budgeted_spending, Some(dec("4000")));
    assert_eq!(target.row.expected_income, Some(dec("6000")));
    assert_eq!(line(&target, food).budgeted_spending, dec("500"));
}

/// Sure: test/models/budget_test.rb: "copy_from copies the rollover toggle but not the rolled over amount"
#[tokio::test]
async fn copy_from_copies_the_rollover_toggle_but_not_the_rolled_over_amount() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let food = label("food_and_drink");

    let source = find_or_bootstrap(&w, &family, months_ago(2), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        source.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("4000"))),
            expected_income: Some(Some(dec("6000"))),
        },
    )
    .await
    .unwrap();
    let source_line = line_id(&w, source.row.id, food).await;
    update_budgeted_spending(&w, source_line, dec("500"))
        .await
        .unwrap();
    set_rollover_enabled(&w, source_line, true).await.unwrap();
    set_rolled_over(&w, source_line, dec("250")).await;

    let target = find_or_bootstrap(&w, &family, months_ago(1), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    copy_from(&w, &family, &cache, target.row.id, source.row.id)
        .await
        .unwrap();

    let target_line = BudgetCategory::find(&w, line_id(&w, target.row.id, food).await)
        .await
        .unwrap()
        .expect("the target line");

    assert!(target_line.rollover_enabled);
    assert_ne!(
        target_line.rolled_over_amount_stored,
        dec("250"),
        "the carry is derived from the chain, never copied from the source"
    );

    // copy_from! changes what the chain should hold, so it must leave it
    // recomputed: running the calculator again has nothing left to do.
    let derived = target_line.rolled_over_amount_stored;
    RolloverCalculator::new(&family, &cache)
        .recompute(&w)
        .await
        .unwrap();
    let after = BudgetCategory::find(&w, target_line.id)
        .await
        .unwrap()
        .expect("the target line");
    assert_eq!(derived, after.rolled_over_amount_stored);
}

/// Sure: test/models/budget_test.rb: "rollover leaves allocated_spending and available_to_allocate alone"
#[tokio::test]
async fn rollover_leaves_allocated_spending_and_available_to_allocate_alone() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let food = label("food_and_drink");

    let budget = find_or_bootstrap(&w, &family, months_ago(1), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        budget.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("4000"))),
            expected_income: Some(Some(dec("6000"))),
        },
    )
    .await
    .unwrap();
    let food_line = line_id(&w, budget.row.id, food).await;
    update_budgeted_spending(&w, food_line, dec("500"))
        .await
        .unwrap();
    set_rollover_enabled(&w, food_line, true).await.unwrap();

    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    let allocated_before = budget.allocated_spending();
    let available_before = budget.available_to_allocate();

    set_rolled_over(&w, food_line, dec("120")).await;
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();

    assert_eq!(allocated_before, budget.allocated_spending());
    assert_eq!(available_before, budget.available_to_allocate());
    assert_eq!(budget.total_rolled_over(), dec("120"));
}

/// Sure: test/models/budget_test.rb: "copy_from skips categories that dont exist in target"
#[tokio::test]
async fn copy_from_skips_categories_that_dont_exist_in_target() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();

    let source = find_or_bootstrap(&w, &family, months_ago(2), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        source.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("4000"))),
            expected_income: Some(Some(dec("6000"))),
        },
    )
    .await
    .unwrap();

    // Create a category only in the source budget
    let temp = w.category("Temp", None).await;
    insert_line(&w, source.row.id, temp, dec("100")).await;

    let target = find_or_bootstrap(&w, &family, months_ago(1), &cache)
        .await
        .unwrap()
        .expect("a valid month");

    // Should not raise even though target doesn't have the temp category
    let copied = copy_from(&w, &family, &cache, target.row.id, source.row.id).await;
    assert!(copied.is_ok(), "copy_from should not raise: {copied:?}");
    let target = Budget::load(&w, &family, target.row.id).await.unwrap();
    assert_eq!(target.row.budgeted_spending, Some(dec("4000")));
}

/// Sure: test/models/budget_test.rb: "copy_from leaves new categories at zero"
#[tokio::test]
async fn copy_from_leaves_new_categories_at_zero() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();

    let source = find_or_bootstrap(&w, &family, months_ago(2), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        source.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("4000"))),
            expected_income: Some(Some(dec("6000"))),
        },
    )
    .await
    .unwrap();

    let target = find_or_bootstrap(&w, &family, months_ago(1), &cache)
        .await
        .unwrap()
        .expect("a valid month");

    // Add a new category only to the target
    let new_category = w.category("New", None).await;
    insert_line(&w, target.row.id, new_category, dec("0")).await;

    copy_from(&w, &family, &cache, target.row.id, source.row.id)
        .await
        .unwrap();

    let target = Budget::load(&w, &family, target.row.id).await.unwrap();
    assert_eq!(line(&target, new_category).budgeted_spending, dec("0"));
}

/// Sure: test/models/budget_test.rb: "previous_budget_param returns param when date is valid"
#[tokio::test]
async fn previous_budget_param_returns_param_when_date_is_valid() {
    let w = world().await;
    let family = family_info(&w).await;
    let bom = beginning_of_month(today());
    let id = insert_budget(&w, bom, end_of_month(bom), None, None).await;
    let budget = Budget::load(&w, &family, id).await.unwrap();
    assert!(budget.previous_budget_param().is_some());
}

/// Sure: test/models/budget_test.rb: "days_remaining counts today through the end of the period"
#[tokio::test]
async fn days_remaining_counts_today_through_the_end_of_the_period() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let stored = Budget::load(&w, &family, label("one")).await.unwrap();
    let (start, end) = (stored.row.start_date, stored.row.end_date);

    let on_start = Budget::load(&w, &at(&family, start), label("one"))
        .await
        .unwrap();
    assert_eq!((end - start).num_days() + 1, on_start.days_remaining());

    let on_end = Budget::load(&w, &at(&family, end), label("one"))
        .await
        .unwrap();
    assert_eq!(on_end.days_remaining(), 1);

    let after_end = Budget::load(&w, &at(&family, end + Days::new(1)), label("one"))
        .await
        .unwrap();
    assert_eq!(after_end.days_remaining(), 0);
}

/// An initialized budget for this month in the empty family, with the given expected income and
/// an income of `earned` (a negative entry) already in the month.
async fn income_budget(w: &World, expected: Option<Decimal>, earned: i64) -> Budget {
    let family = family_info(w).await;
    let bom = beginning_of_month(today());
    let id = insert_budget(w, bom, end_of_month(bom), Some(dec("1000")), expected).await;
    if earned != 0 {
        let account = w.account("Checking", "Depository", "USD", 0).await;
        w.transaction(txn(account, -earned)).await;
    }
    Budget::load(w, &family, id).await.unwrap()
}

/// Sure: test/models/budget_test.rb: "income methods treat a nil expected_income as zero"
///
/// Sure stubs `actual_income` to 1200; here 1200 of income is entered.
#[tokio::test]
async fn income_methods_treat_a_nil_expected_income_as_zero() {
    let w = world().await;
    let budget = income_budget(&w, None, 1200).await;

    assert_eq!(budget.actual_income(), dec("1200"));
    assert!(budget.initialized());
    assert_eq!(budget.expected_income_money(), Money::new(dec("0"), "USD"));
    assert_eq!(budget.actual_income_percent(), 0.0);
    assert_eq!(budget.remaining_expected_income(), dec("-1200"));
    assert_eq!(
        budget.remaining_expected_income_money(),
        Money::new(dec("-1200"), "USD")
    );
    assert_eq!(budget.surplus_percent(), 100.0);
}

/// Sure: test/models/budget_test.rb: "surplus_percent is 100 when nothing was expected and income came in"
#[tokio::test]
async fn surplus_percent_is_100_when_nothing_was_expected_and_income_came_in() {
    let w = world().await;
    let budget = income_budget(&w, Some(dec("0")), 50).await;

    assert_eq!(budget.actual_income(), dec("50"));
    assert_eq!(budget.surplus_percent(), 100.0);
}

/// Sure: test/models/budget_test.rb: "income methods with no expected_income and no income show nothing earned"
#[tokio::test]
async fn income_methods_with_no_expected_income_and_no_income_show_nothing_earned() {
    let w = world().await;
    let budget = income_budget(&w, None, 0).await;

    assert_eq!(budget.actual_income(), dec("0"));
    assert_eq!(budget.actual_income_percent(), 0.0);
    assert_eq!(budget.remaining_expected_income(), dec("0"));
    assert_eq!(budget.surplus_percent(), 0.0);
}
