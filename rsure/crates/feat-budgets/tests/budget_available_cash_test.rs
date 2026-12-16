//! Port of Sure's `test/models/budget_available_cash_test.rb` (Lot A3: cash on hand shown beside
//! the plan, never folded into it).
//!
//! Skipped, not ported (goals are out of scope; Goals are not ported to RSure, see BACKLOG):
//! - "subtracts what a goal has earmarked on those accounts": goals are out of scope
//! - "a whole-account link counts for what it really claims": goals are out of scope
//! - "ignores an earmark held on an account the cash figure never counted": goals are out of scope
//! - "a released goal has handed its money back": goals are out of scope
//! - "free cash never reads as negative": goals are out of scope
//! - "a foreign-currency earmark is converted before it is subtracted": goals are out of scope
//!
//! Ported with the goal lines removed: "none of this touches the allocation arithmetic" and
//! "missing rates cannot turn a reserved foreign balance into free cash" (in the latter the
//! earmarked figure is 0 in RSure, where there are no goals to earmark).

mod common;

use common::{World, dec, today, world};
use feat_budgets::budget::Budget;
use feat_budgets::cash::CashPanel;
use feat_budgets::records::{BudgetAmounts, find_or_bootstrap, update_amounts};
use feat_budgets::rollover::RolloverCache;
use uuid::Uuid;

/// `@budget` of `setup`: `families(:empty)`'s budget for the current month, with its amounts.
async fn setup() -> (World, Budget) {
    let w = world().await;
    let family = common::family_info(&w).await;
    let cache = RolloverCache::default();
    let budget = find_or_bootstrap(&w, &family, today(), &cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &w,
        budget.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(dec("3000"))),
            expected_income: Some(Some(dec("5000"))),
        },
    )
    .await
    .unwrap();
    let budget = Budget::load(&w, &family, budget.row.id).await.unwrap();
    (w, budget)
}

async fn cash_panel(w: &World, budget: &Budget) -> CashPanel {
    budget.cash_panel(w).await.unwrap()
}

/// `@family.accounts.create!(accountable: Depository.new, currency: family currency, balance:)`.
async fn depository(w: &World, balance: i64) -> Uuid {
    w.account(
        &format!("Cash {}", Uuid::new_v4()),
        "Depository",
        "USD",
        balance,
    )
    .await
}

async fn investment(w: &World, balance: i64) -> Uuid {
    w.account(
        &format!("Brokerage {}", Uuid::new_v4()),
        "Investment",
        "USD",
        balance,
    )
    .await
}

/// Sure: test/models/budget_available_cash_test.rb: "counts only liquidity"
#[tokio::test]
async fn counts_only_liquidity() {
    let (w, budget) = setup().await;
    depository(&w, 2_000).await;
    investment(&w, 9_000).await;

    assert_eq!(cash_panel(&w, &budget).await.available_cash, dec("2000"));
}

/// Sure: test/models/budget_available_cash_test.rb: "leaves out accounts excluded from reports"
#[tokio::test]
async fn leaves_out_accounts_excluded_from_reports() {
    let (w, budget) = setup().await;
    depository(&w, 2_000).await;
    let excluded = depository(&w, 500).await;
    sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
        .bind(excluded)
        .execute(&*w.db)
        .await
        .unwrap();

    assert_eq!(cash_panel(&w, &budget).await.available_cash, dec("2000"));
}

/// Sure: test/models/budget_available_cash_test.rb: "none of this touches the allocation arithmetic"
/// (the goal line is dropped: goals are out of scope; everything else is kept).
#[tokio::test]
async fn none_of_this_touches_the_allocation_arithmetic() {
    let (w, budget) = setup().await;
    let before_allocated = budget.allocated_spending();
    let before_available = budget.available_to_allocate();
    depository(&w, 6_000).await;

    let reloaded = Budget::load(&w, &budget.family, budget.row.id)
        .await
        .unwrap();

    assert_eq!(before_allocated, reloaded.allocated_spending());
    assert_eq!(before_available, reloaded.available_to_allocate());
    assert_eq!(reloaded.row.budgeted_spending, Some(dec("3000")));
}

/// Sure: test/models/budget_available_cash_test.rb: "a foreign-currency account does not take the page down"
/// (the stubbed `find_or_fetch_rate` is replaced by an exchange rate row dated today).
#[tokio::test]
async fn a_foreign_currency_account_does_not_take_the_page_down() {
    let (w, budget) = setup().await;
    w.account(
        &format!("EUR pot {}", Uuid::new_v4()),
        "Depository",
        "EUR",
        1_000,
    )
    .await;
    w.exchange_rate(today(), "EUR", "USD", "1.2").await;

    assert_eq!(cash_panel(&w, &budget).await.available_cash, dec("1200"));
}

/// Sure: test/models/budget_available_cash_test.rb: "missing rates cannot turn a reserved foreign balance into free cash"
/// (the goal line is dropped: goals are out of scope. No rate row is inserted, so the EUR balance
/// is missing; earmarked is 0 in RSure).
#[tokio::test]
async fn missing_rates_cannot_turn_a_reserved_foreign_balance_into_free_cash() {
    let (w, budget) = setup().await;
    w.account(
        &format!("EUR pot {}", Uuid::new_v4()),
        "Depository",
        "EUR",
        1_000,
    )
    .await;

    let panel = cash_panel(&w, &budget).await;
    assert_eq!(panel.available_cash, dec("0"));
    assert_eq!(panel.earmarked_for_goals, dec("0"));
    assert_eq!(panel.free_cash, dec("0"));
    assert_eq!(panel.missing_cash_currencies, vec!["EUR".to_string()]);
}
