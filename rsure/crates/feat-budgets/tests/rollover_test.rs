//! Port of Sure's `BudgetCategoryRolloverTest` (`test/models/budget_category_test.rb`, the second
//! class).
//!
//! Skipped, not ported (single user: no personal budgets, account owners, shares or other members):
//! - "one member's personal chain does not contaminate another's": personal budgets.
//! - "the household carry is the same whoever triggers the recompute": stubs `Current.user`.
//!
//! Ported in part: "the chain is locked before anything is written, and per chain" covers the
//! household chain's lock-before-write; the second half compares the lock key of a personal chain,
//! which does not exist here.
//! - "one member's rollover choice does not leak into another's budget": personal budgets.
//! - "an account reassigned without a touch recomputes a settled chain": account owners.
//! - "a share permission change keeps a settled chain": account shares.
//! - "a share's include in finances flag recomputes a settled chain": account shares.
mod common;

use chrono::{Months, NaiveDate};
use common::{World, today, txn, world};
use feat_budgets::budget::Budget;
use feat_budgets::budget_category::{BudgetCategory, propagate_rollover_choice_forward};
use feat_budgets::family::FamilyInfo;
use feat_budgets::records::{BudgetAmounts, find_or_bootstrap, update_amounts};
use feat_budgets::rollover::{Recompute, RolloverCache, RolloverCalculator, write_updates};
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `setup`: `families(:empty)`, the "Vacations" category and the depository account.
struct Ctx {
    w: World,
    category: Uuid,
    account: Uuid,
}

fn d(n: i64) -> Decimal {
    Decimal::from(n)
}

fn months_ago(n: u32) -> NaiveDate {
    today().checked_sub_months(Months::new(n)).unwrap()
}

async fn setup() -> Ctx {
    let w = world().await;
    let category = w.category("Vacations", None).await;
    let account = w
        .account("Rollover Checking", "Depository", "USD", 10_000)
        .await;
    Ctx {
        w,
        category,
        account,
    }
}

/// `@family.reload` after a family field changed: the family as of the test's today.
async fn family(c: &Ctx) -> FamilyInfo {
    FamilyInfo::load(&c.w, c.w.family_id, today())
        .await
        .unwrap()
}

async fn budget_at(c: &Ctx, budget: Uuid) -> Budget {
    let family = family(c).await;
    Budget::load(&c.w, &family, budget).await.unwrap()
}

async fn start_of(c: &Ctx, budget: Uuid) -> NaiveDate {
    sqlx::query_scalar("SELECT start_date FROM budgets WHERE id = $1")
        .bind(budget)
        .fetch_one(&*c.w.db)
        .await
        .unwrap()
}

async fn line_of(c: &Ctx, budget: Uuid, category: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM budget_categories WHERE budget_id = $1 AND category_id = $2")
        .bind(budget)
        .bind(category)
        .fetch_one(&*c.w.db)
        .await
        .unwrap()
}

async fn line_row(c: &Ctx, line: Uuid) -> BudgetCategory {
    BudgetCategory::find(&c.w, line)
        .await
        .unwrap()
        .expect("a budget category")
}

/// `initialized_budget(date)`: the month bootstrapped, then `budgeted_spending` 5000 and
/// `expected_income` 7000.
async fn initialized_budget(c: &Ctx, date: NaiveDate, cache: &RolloverCache) -> Uuid {
    let family = family(c).await;
    let budget = find_or_bootstrap(&c.w, &family, date, cache)
        .await
        .unwrap()
        .expect("a valid month");
    update_amounts(
        &c.w,
        budget.row.id,
        &BudgetAmounts {
            budgeted_spending: Some(Some(d(5_000))),
            expected_income: Some(Some(d(7_000))),
        },
    )
    .await
    .unwrap();
    budget.row.id
}

/// `budget_category.update!(budgeted_spending:)`: a plain update, not the parent-rebuilding one.
async fn set_budgeted(c: &Ctx, line: Uuid, amount: i64) {
    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = $2, updated_at = now() WHERE id = $1",
    )
    .bind(line)
    .bind(d(amount))
    .execute(&*c.w.db)
    .await
    .unwrap();
}

/// `budget_category.update!(rollover_enabled:)`.
async fn set_rollover_flag(c: &Ctx, line: Uuid, enabled: bool) {
    sqlx::query(
        "UPDATE budget_categories SET rollover_enabled = $2, updated_at = now() WHERE id = $1",
    )
    .bind(line)
    .bind(enabled)
    .execute(&*c.w.db)
    .await
    .unwrap();
}

/// `budget_category.update!(budgeted_spending:, rollover_enabled:)`.
async fn update_line(c: &Ctx, line: Uuid, budgeted: i64, rollover: bool) {
    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = $2, rollover_enabled = $3, updated_at = now() WHERE id = $1",
    )
    .bind(line)
    .bind(d(budgeted))
    .bind(rollover)
    .execute(&*c.w.db)
    .await
    .unwrap();
}

/// `allocate(budget, amount, rollover:)`: the category's line in `budget`, updated. Returns the line.
async fn allocate(c: &Ctx, budget: Uuid, amount: i64, rollover: bool) -> Uuid {
    let line = line_of(c, budget, c.category).await;
    update_line(c, line, amount, rollover).await;
    line
}

/// `create_transaction(account:, date: budget.start_date, amount:, category:)`.
async fn spend_on(c: &Ctx, account: Uuid, budget: Uuid, amount: i64, category: Uuid) -> Uuid {
    let start = start_of(c, budget).await;
    c.w.transaction(txn(account, amount).category(category).date(start))
        .await
}

/// `spend(amount, budget:)`: in `@category` from `@account`.
async fn spend(c: &Ctx, budget: Uuid, amount: i64) -> Uuid {
    spend_on(c, c.account, budget, amount, c.category).await
}

/// `Budget::RolloverCalculator.new(family: @family, user: nil).recompute!`.
async fn recompute(c: &Ctx, cache: &RolloverCache) -> Recompute {
    let family = family(c).await;
    RolloverCalculator::new(&family, cache)
        .recompute(&c.w)
        .await
        .unwrap()
}

/// `budget_category_for(budget)[:rolled_over_amount]`.
async fn stored(c: &Ctx, budget: Uuid) -> Decimal {
    stored_line(c, line_of(c, budget, c.category).await).await
}

async fn stored_line(c: &Ctx, line: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT rolled_over_amount FROM budget_categories WHERE id = $1")
        .bind(line)
        .fetch_one(&*c.w.db)
        .await
        .unwrap()
}

/// `budget_category_for(budget).available_to_spend`.
async fn available(c: &Ctx, budget: Uuid) -> Decimal {
    let budget = budget_at(c, budget).await;
    budget
        .category_view_for(c.category)
        .expect("a line for the category")
        .available_to_spend()
}

/// `settle_chain`: two months at 100 each, recomputed twice so the chain is settled. `first_spend`
/// is what the block spends in the first month, from the given account in `@category`.
async fn settle_chain(
    c: &Ctx,
    cache: &RolloverCache,
    first_spend: Option<(Uuid, i64)>,
) -> (Uuid, Uuid) {
    let first = initialized_budget(c, months_ago(2), cache).await;
    allocate(c, first, 100, true).await;
    if let Some((account, amount)) = first_spend {
        spend_on(c, account, first, amount, c.category).await;
    }
    let second = initialized_budget(c, months_ago(1), cache).await;
    allocate(c, second, 100, true).await;
    recompute(c, cache).await;
    recompute(c, cache).await;
    (first, second)
}

/// `assert_no_recompute`: the settled chain is returned without being read again.
async fn assert_no_recompute(c: &Ctx, cache: &RolloverCache) {
    assert_eq!(recompute(c, cache).await, Recompute::Unchanged);
}

/// `assert_recompute`: the chain is read again.
async fn assert_recompute(c: &Ctx, cache: &RolloverCache) {
    assert!(
        matches!(recompute(c, cache).await, Recompute::Chain { .. }),
        "expected the settled chain to be recomputed"
    );
}

/// `investment` accounts: `Investment.new(subtype:)`.
async fn set_subtype(c: &Ctx, account: Uuid, subtype: &str) {
    sqlx::query(
        "UPDATE investments SET subtype = $2 WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(account)
    .bind(subtype)
    .execute(&*c.w.db)
    .await
    .unwrap();
}

async fn count_budget_lines(c: &Ctx) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM budget_categories")
        .fetch_one(&*c.w.db)
        .await
        .unwrap()
}

/// Sure: test/models/budget_category_test.rb: "carries a surplus into the next month"
#[tokio::test]
async fn carries_a_surplus_into_the_next_month() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, first).await, d(0));
    assert_eq!(stored(&c, second).await, d(70));
    assert_eq!(available(&c, second).await, d(170));
}

/// Sure: test/models/budget_category_test.rb: "an overspent month rolls over nothing rather than a negative"
#[tokio::test]
async fn an_overspent_month_rolls_over_nothing_rather_than_a_negative() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 150).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));
    assert_eq!(available(&c, second).await, d(100));
}

/// Sure: test/models/budget_category_test.rb: "a category without the toggle never accumulates a rollover"
#[tokio::test]
async fn a_category_without_the_toggle_never_accumulates_a_rollover() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, false).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));
    assert_eq!(available(&c, second).await, d(100));
}

/// Sure: test/models/budget_category_test.rb: "a subcategory inheriting its parent's budget is excluded"
#[tokio::test]
async fn a_subcategory_inheriting_its_parent_s_budget_is_excluded() {
    let c = setup().await;
    let subcategory = c.w.category("Flights", Some(c.category)).await;

    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    update_line(&c, line_of(&c, first, subcategory).await, 0, true).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, true).await;
    let second_subcategory = line_of(&c, second, subcategory).await;
    update_line(&c, second_subcategory, 0, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored_line(&c, second_subcategory).await, d(0));
    let budget = budget_at(&c, second).await;
    let view = budget
        .category_view_for(subcategory)
        .expect("a line for the subcategory");
    assert_eq!(view.rolled_over_amount(), d(0));
}

/// Sure: test/models/budget_category_test.rb: "a parent's rollover excludes what its ring-fenced subcategories carry themselves"
#[tokio::test]
async fn a_parent_s_rollover_excludes_what_its_ring_fenced_subcategories_carry_themselves() {
    let c = setup().await;
    let subcategory = c.w.category("Hotels", Some(c.category)).await;

    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 300, true).await;
    update_line(&c, line_of(&c, first, subcategory).await, 100, true).await;
    spend_on(&c, c.account, first, 20, subcategory).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 300, true).await;
    let second_subcategory = line_of(&c, second, subcategory).await;
    update_line(&c, second_subcategory, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    // Subcategory keeps its own 100 - 20 = 80; the parent only carries the
    // 300 - 100 = 200 shared pool it never spent from.
    assert_eq!(stored_line(&c, second_subcategory).await, d(80));
    assert_eq!(stored(&c, second).await, d(200));
}

/// Sure: test/models/budget_category_test.rb: "accumulates across three consecutive months"
#[tokio::test]
async fn accumulates_across_three_consecutive_months() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(3), &RolloverCache::default()).await;
    allocate(&c, first, 50, true).await;

    let second = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, second, 50, true).await;

    let third = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, third, 50, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, first).await, d(0));
    assert_eq!(stored(&c, second).await, d(50));
    assert_eq!(stored(&c, third).await, d(100));
    assert_eq!(available(&c, third).await, d(150));
}

/// Sure: test/models/budget_category_test.rb: "a gap month does not reset the chain"
#[tokio::test]
async fn a_gap_month_does_not_reset_the_chain() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(3), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 20).await;

    // Bootstrapped but never initialized: a month the user skipped, not a
    // month budgeted at zero.
    let family = family(&c).await;
    find_or_bootstrap(&c.w, &family, months_ago(2), &RolloverCache::default())
        .await
        .unwrap();

    let third = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, third, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, third).await, d(80));
}

/// Sure: test/models/budget_category_test.rb: "flipping the toggle off clears the stored amount"
#[tokio::test]
async fn flipping_the_toggle_off_clears_the_stored_amount() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    let second_category = allocate(&c, second, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;
    assert_eq!(stored(&c, second).await, d(70));

    set_rollover_flag(&c, second_category, false).await;
    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));
}

/// Sure: test/models/budget_category_test.rb: "an unchanged chain is not recomputed"
#[tokio::test]
async fn an_unchanged_chain_is_not_recomputed() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;
    recompute(&c, &cache).await;
    recompute(&c, &cache).await;

    assert_no_recompute(&c, &cache).await;
}

/// Sure: test/models/budget_category_test.rb: "new spending recomputes a chain that was already settled"
#[tokio::test]
async fn new_spending_recomputes_a_chain_that_was_already_settled() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;
    recompute(&c, &cache).await;
    recompute(&c, &cache).await;

    spend(&c, first, 30).await;
    recompute(&c, &cache).await;

    assert_eq!(stored(&c, second).await, d(70));
}

/// Sure: test/models/budget_category_test.rb: "an allocation change recomputes a chain that was already settled"
#[tokio::test]
async fn an_allocation_change_recomputes_a_chain_that_was_already_settled() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;
    recompute(&c, &cache).await;
    recompute(&c, &cache).await;

    allocate(&c, first, 40, true).await;
    recompute(&c, &cache).await;

    assert_eq!(stored(&c, second).await, d(40));
}

/// Sure: test/models/budget_category_test.rb: "a sync recomputes a chain that was already settled"
#[tokio::test]
async fn a_sync_recomputes_a_chain_that_was_already_settled() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;
    recompute(&c, &cache).await;
    recompute(&c, &cache).await;

    sqlx::query(
        "UPDATE families SET latest_sync_completed_at = now(), updated_at = now() WHERE id = $1",
    )
    .bind(c.w.family_id)
    .execute(&*c.w.db)
    .await
    .unwrap();
    assert_recompute(&c, &cache).await;
}

/// Sure: test/models/budget_category_test.rb: "an allocation committed behind a later timestamp recomputes a settled chain"
#[tokio::test]
async fn an_allocation_committed_behind_a_later_timestamp_recomputes_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;
    recompute(&c, &cache).await;
    recompute(&c, &cache).await;

    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = 40, updated_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(line_of(&c, first, c.category).await)
    .execute(&*c.w.db)
    .await
    .unwrap();
    recompute(&c, &cache).await;

    assert_eq!(stored(&c, second).await, d(40));
}

/// Sure: test/models/budget_category_test.rb: "a balance update keeps a settled chain"
#[tokio::test]
async fn a_balance_update_keeps_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    settle_chain(&c, &cache, None).await;

    sqlx::query("UPDATE accounts SET balance = $2, updated_at = now() WHERE id = $1")
        .bind(c.account)
        .bind(d(1))
        .execute(&*c.w.db)
        .await
        .unwrap();

    assert_no_recompute(&c, &cache).await;
}

/// Sure: test/models/budget_category_test.rb: "excluding an account from reports recomputes a settled chain"
#[tokio::test]
async fn excluding_an_account_from_reports_recomputes_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let (_, second) = settle_chain(&c, &cache, Some((c.account, 30))).await;
    assert_eq!(stored(&c, second).await, d(70));

    sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
        .bind(c.account)
        .execute(&*c.w.db)
        .await
        .unwrap();
    recompute(&c, &cache).await;

    assert_eq!(stored(&c, second).await, d(100));
}

/// Sure: test/models/budget_category_test.rb: "a tax-advantaged subtype recomputes a settled chain"
#[tokio::test]
async fn a_tax_advantaged_subtype_recomputes_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let investment = c.w.account("Brokerage", "Investment", "USD", 0).await;
    set_subtype(&c, investment, "brokerage").await;
    let (_, second) = settle_chain(&c, &cache, Some((investment, 30))).await;
    assert_eq!(stored(&c, second).await, d(70));

    set_subtype(&c, investment, "401k").await;
    recompute(&c, &cache).await;

    assert_eq!(stored(&c, second).await, d(100));
}

/// Sure: test/models/budget_category_test.rb: "a rate into another currency keeps a settled chain"
#[tokio::test]
async fn a_rate_into_another_currency_keeps_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    settle_chain(&c, &cache, None).await;

    c.w.exchange_rate(today(), "JPY", "KRW", "9").await;

    assert_no_recompute(&c, &cache).await;
}

/// Sure: test/models/budget_category_test.rb: "a rate into the family currency recomputes a settled chain"
#[tokio::test]
async fn a_rate_into_the_family_currency_recomputes_a_settled_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    settle_chain(&c, &cache, None).await;

    let currency = family(&c).await.currency;
    c.w.exchange_rate(today(), "EUR", &currency, "1.1").await;

    assert_recompute(&c, &cache).await;
}

/// Sure: test/models/budget_category_test.rb: "recompute does not clobber an allocation changed underneath it"
#[tokio::test]
async fn recompute_does_not_clobber_an_allocation_changed_underneath_it() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    let second_line = allocate(&c, second, 100, true).await;

    // Stand in for a concurrent request: the calculator has already read the
    // chain when someone else moves the allocation, so its copy is stale by the
    // time it writes.
    let family = family(&c).await;
    let cache = RolloverCache::default();
    let updates = RolloverCalculator::new(&family, &cache)
        .compute_updates(&c.w, start_of(&c, first).await)
        .await
        .unwrap();
    set_budgeted(&c, second_line, 250).await;
    let mut tx = c.w.begin().await.unwrap();
    write_updates(&mut tx, &updates).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(stored(&c, second).await, d(70));
    assert_eq!(line_row(&c, second_line).await.budgeted_spending, d(250));
}

/// Sure: test/models/budget_category_test.rb: "the carry stops at a currency change rather than crossing it"
#[tokio::test]
async fn the_carry_stops_at_a_currency_change_rather_than_crossing_it() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;

    sqlx::query("UPDATE families SET currency = 'EUR', updated_at = now() WHERE id = $1")
        .bind(c.w.family_id)
        .execute(&*c.w.db)
        .await
        .unwrap();
    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    let currency: String = sqlx::query_scalar("SELECT currency FROM budgets WHERE id = $1")
        .bind(second)
        .fetch_one(&*c.w.db)
        .await
        .unwrap();
    assert_eq!(currency, "EUR");
    allocate(&c, second, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));
}

/// Sure: test/models/budget_category_test.rb: "deleting a category removes it from every month of the chain"
#[tokio::test]
async fn deleting_a_category_removes_it_from_every_month_of_the_chain() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;
    assert_eq!(stored(&c, second).await, d(70));

    // `@category.destroy!`: nullify the transactions, destroy the two budget
    // lines (`dependent: :destroy`), then delete the category row.
    let before = count_budget_lines(&c).await;
    sqlx::query("UPDATE transactions SET category_id = NULL WHERE category_id = $1")
        .bind(c.category)
        .execute(&*c.w.db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM budget_categories WHERE category_id = $1")
        .bind(c.category)
        .execute(&*c.w.db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM categories WHERE id = $1")
        .bind(c.category)
        .execute(&*c.w.db)
        .await
        .unwrap();
    assert_eq!(count_budget_lines(&c).await - before, -2);

    // Nothing to chain any more, and recomputing must not resurrect it.
    recompute(&c, &RolloverCache::default()).await;
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM budget_categories WHERE category_id = $1")
            .bind(c.category)
            .fetch_one(&*c.w.db)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
}

/// Sure: test/models/budget_category_test.rb: "consumption is measured against the allocation plus the carry"
#[tokio::test]
async fn consumption_is_measured_against_the_allocation_plus_the_carry() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 50).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, true).await;
    spend(&c, second, 30).await;

    recompute(&c, &RolloverCache::default()).await;

    // 30 spent out of 100 allocated + 50 carried.
    assert_eq!(stored(&c, second).await, d(50));
    let budget = budget_at(&c, second).await;
    let percent = budget
        .category_view_for(c.category)
        .expect("a line for the category")
        .percent_of_budget_spent();
    assert!(
        (percent - 20.0).abs() <= 0.01,
        "expected 20.0, got {percent}"
    );
}

/// Sure: test/models/budget_category_test.rb: "a category funded only by the carry is not flagged as unbudgeted"
#[tokio::test]
async fn a_category_funded_only_by_the_carry_is_not_flagged_as_unbudgeted() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 50).await;

    // Nothing allocated this month -- the envelope lives entirely off what
    // it carried. The zero-budget guards must look at 0 + 50, not at 0.
    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 0, true).await;
    spend(&c, second, 20).await;

    recompute(&c, &RolloverCache::default()).await;
    let budget = budget_at(&c, second).await;
    let budget_category = budget
        .category_view_for(c.category)
        .expect("a line for the category");

    assert_eq!(stored(&c, second).await, d(50));
    let percent = budget_category.percent_of_budget_spent();
    assert!(
        (percent - 40.0).abs() <= 0.01,
        "expected 40.0, got {percent}"
    );
    assert_eq!(budget_category.available_to_spend(), d(30));

    assert!(budget_category.budgeted());
    assert!(!budget_category.over_budget());
    assert!(!budget_category.unbudgeted_with_spending());
    assert!(!budget_category.any_over_budget());
    assert!(budget_category.on_track());
}

/// Sure: test/models/budget_category_test.rb: "an inheriting subcategory measures itself against its parent's carry"
#[tokio::test]
async fn an_inheriting_subcategory_measures_itself_against_its_parent_s_carry() {
    let c = setup().await;
    let subcategory = c.w.category("Flights", Some(c.category)).await;

    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 200, true).await;
    spend(&c, first, 50).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 200, true).await;
    let second_subcategory = line_of(&c, second, subcategory).await;
    set_budgeted(&c, second_subcategory, 0).await;
    spend_on(&c, c.account, second, 40, subcategory).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(150));
    let budget = budget_at(&c, second).await;
    let view = budget
        .category_view_for(subcategory)
        .expect("a line for the subcategory");
    assert!(view.inherits_parent_budget());

    // 40 spent against the parent's 200 allocated + 150 carried.
    let percent = view.percent_of_budget_spent();
    assert!(
        (percent - 11.43).abs() <= 0.01,
        "expected 11.43, got {percent}"
    );
    assert!(view.budgeted());
}

/// Sure: test/models/budget_category_test.rb: "the carry survives a month the user merely opens"
#[tokio::test]
async fn the_carry_survives_a_month_the_user_merely_opens() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    // The user does nothing but open the next month. Bootstrapping created
    // its rows; without inheritance they'd default the toggle off and drop
    // the carry on the floor.
    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    let second_category = line_of(&c, second, c.category).await;
    assert!(
        line_row(&c, second_category).await.rollover_enabled,
        "a new month inherits the standing rollover choice"
    );

    set_budgeted(&c, second_category, 100).await;
    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(70));
}

/// Sure: test/models/budget_category_test.rb: "turning the toggle off overrides the inherited choice from there on"
#[tokio::test]
async fn turning_the_toggle_off_overrides_the_inherited_choice_from_there_on() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    let second = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, second, 100, false).await;
    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));

    let third = initialized_budget(&c, months_ago(0), &RolloverCache::default()).await;
    assert!(
        !line_row(&c, line_of(&c, third, c.category).await)
            .await
            .rollover_enabled,
        "the later month inherits the off state, not the older on state"
    );
}

/// Sure: test/models/budget_category_test.rb: "opting out of a month forfeits its surplus even if a later month opts back in"
#[tokio::test]
async fn opting_out_of_a_month_forfeits_its_surplus_even_if_a_later_month_opts_back_in() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(3), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;

    // The user deliberately switches the envelope off for this month.
    let second = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    allocate(&c, second, 100, false).await;

    // ...and switches it back on the month after. The 100 they gave up must
    // not come back: an opted-out month neither receives nor sends.
    let third = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, third, 100, true).await;

    recompute(&c, &RolloverCache::default()).await;

    assert_eq!(stored(&c, second).await, d(0));
    assert_eq!(stored(&c, third).await, d(0));
    assert_eq!(available(&c, third).await, d(100));
}

/// Sure: test/models/budget_category_test.rb: "the chain is locked before anything is written, and per chain"
///
/// The household half: the second half compares the key of a personal chain's lock with the
/// household's, and there is no personal chain.
#[tokio::test]
async fn the_chain_is_locked_before_anything_is_written_and_per_chain() {
    let c = setup().await;
    let cache = RolloverCache::default();
    let first = initialized_budget(&c, months_ago(2), &cache).await;
    allocate(&c, first, 100, true).await;
    spend(&c, first, 30).await;
    let second = initialized_budget(&c, months_ago(1), &cache).await;
    allocate(&c, second, 100, true).await;

    let (result, statements) = capture_sql(recompute(&c, &cache)).await;

    assert_eq!(result, Recompute::Chain { wrote: true });
    let lock = statements
        .iter()
        .position(|sql| sql.contains("pg_advisory_xact_lock"));
    let write = statements
        .iter()
        .position(|sql| sql.contains("UPDATE budget_categories SET rolled_over_amount"));
    assert!(
        lock.is_some(),
        "the chain must be locked before its derived carry is written: {statements:?}"
    );
    assert!(
        write.is_some(),
        "expected this recompute to write: {statements:?}"
    );
    assert!(
        lock < write,
        "the lock has to be taken before the read-then-write, not after: {statements:?}"
    );
    assert_eq!(stored(&c, second).await, d(70));
}

/// Sure: test/models/budget_category_test.rb: "switching rollover on reaches months that were already open"
// Inheritance at row creation only covers months that do not exist yet. A
// month opened BEFORE the user made the choice was created with the flag off
// and had nothing to inherit, so the chain died there.
#[tokio::test]
async fn switching_rollover_on_reaches_months_that_were_already_open() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    let later = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, first, 100, false).await;
    allocate(&c, later, 100, false).await;

    let first_line = line_of(&c, first, c.category).await;
    set_rollover_flag(&c, first_line, true).await;
    propagate_rollover_choice_forward(&c.w, &line_row(&c, first_line).await)
        .await
        .unwrap();

    assert!(
        line_row(&c, line_of(&c, later, c.category).await)
            .await
            .rollover_enabled
    );
}

/// Sure: test/models/budget_category_test.rb: "switching it off reaches them too, and never runs backwards"
#[tokio::test]
async fn switching_it_off_reaches_them_too_and_never_runs_backwards() {
    let c = setup().await;
    let first = initialized_budget(&c, months_ago(2), &RolloverCache::default()).await;
    let middle = initialized_budget(&c, months_ago(1), &RolloverCache::default()).await;
    allocate(&c, first, 100, true).await;
    allocate(&c, middle, 100, true).await;

    let middle_line = line_of(&c, middle, c.category).await;
    set_rollover_flag(&c, middle_line, false).await;
    propagate_rollover_choice_forward(&c.w, &line_row(&c, middle_line).await)
        .await
        .unwrap();

    assert!(!line_row(&c, middle_line).await.rollover_enabled);
    assert!(
        line_row(&c, line_of(&c, first, c.category).await)
            .await
            .rollover_enabled,
        "an earlier month keeps the choice it was given"
    );
}
