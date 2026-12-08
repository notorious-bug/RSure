//! Port of the totals half of Sure's `test/models/income_statement_test.rb`: period totals,
//! category totals, net category totals, bill totals, accounts and tax-advantaged scoping, and
//! investment and transfer classification. Not ported here: the median, average and daily-series
//! tests (the `stats` port) and the Rails.cache tests, see the report.

mod support;
#[path = "support/totals.rs"]
mod totals_support;

use analytics::income_statement::IncomeStatement;
use analytics::scope::FamilyScope;
use chrono::{Datelike, Duration, Months, NaiveDate};
use kernel::period::Period;
use kernel::test_support::capture_sql;
use serde_json::json;
use support::*;
use totals_support::*;

#[tokio::test]
async fn calculates_totals_for_transactions() {
    let s = setup().await;
    let totals = stmt(&s.w)
        .await
        .totals(None, &last_30_days())
        .await
        .unwrap();
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(200 + 300 + 400));
    assert_eq!(totals.transactions_count, 4);
}

#[tokio::test]
async fn calculates_expenses_for_a_period() {
    let s = setup().await;
    let expense = stmt(&s.w)
        .await
        .expense_totals(&last_30_days(), None)
        .await
        .unwrap();

    assert_eq!(expense.total, d(900));
    assert_eq!(category_total(&expense, s.groceries), d(900));
    assert_eq!(category_total(&expense, s.food), d(900));
}

#[tokio::test]
async fn monthly_totals_exclude_scheduled_entries_until_their_date_arrives() {
    let s = setup().await;
    let w = &s.w;
    clear_entries(w).await;
    let as_of = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap();
    w.transaction(txn(s.checking, 100).date(as_of)).await;
    w.transaction(txn(s.checking, 250).date(as_of + Duration::days(1)))
        .await;
    let period = custom(
        NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 3, 31).unwrap(),
    );
    let statement = statement_at(w, as_of).await;
    let march = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();

    let monthly = statement
        .monthly_income_expense_totals(&period)
        .await
        .unwrap();
    assert_eq!(monthly[&march].expense, d(100));
    assert_eq!(
        statement.expense_totals(&period, None).await.unwrap().total,
        monthly[&march].expense
    );
}

#[tokio::test]
async fn monthly_totals_refresh_when_the_family_currency_changes() {
    let s = setup().await;
    let w = &s.w;
    w.exchange_rate(today(), "USD", "EUR", "0.9").await;
    let month = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();

    let before = stmt(w)
        .await
        .monthly_income_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(before[&month].expense, d(900));

    set_family_currency(w, "EUR").await;
    let after = stmt(w)
        .await
        .monthly_income_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(after[&month].expense, d(810));
}

#[tokio::test]
async fn monthly_totals_refresh_when_an_exchange_rate_changes() {
    let s = setup().await;
    let w = &s.w;
    set_family_currency(w, "EUR").await;
    w.exchange_rate(today(), "USD", "EUR", "0.9").await;
    let month = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();

    let before = stmt(w)
        .await
        .monthly_income_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(before[&month].expense, d(810));

    set_exchange_rate_value(w, "USD", "EUR", "0.8").await;
    let after = stmt(w)
        .await
        .monthly_income_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(after[&month].expense, d(720));
}

#[tokio::test]
async fn monthly_income_expense_totals_match_per_month_period_totals() {
    let s = setup().await;
    let w = &s.w;
    let forty_days_ago = today() - Duration::days(40);
    w.transaction(
        txn(s.checking, -500)
            .category(s.income)
            .date(forty_days_ago),
    )
    .await;
    w.transaction(
        txn(s.checking, 250)
            .category(s.groceries)
            .date(forty_days_ago),
    )
    .await;

    let statement = stmt(w).await;
    let sixty_days_ago = today() - Duration::days(60);
    let start = NaiveDate::from_ymd_opt(sixty_days_ago.year(), sixty_days_ago.month(), 1)
        .expect("first of month");
    let monthly = statement
        .monthly_income_expense_totals(&custom(start, today()))
        .await
        .unwrap();

    let mut month = start;
    while month <= today() {
        let month_end = next_month(month).pred_opt().unwrap().min(today());
        let period = custom(month, month_end);
        let expected_income = statement.income_totals(&period, None).await.unwrap().total;
        let expected_expense = statement.expense_totals(&period, None).await.unwrap().total;
        let (income, expense) = match monthly.get(&month) {
            Some(row) => (row.income, row.expense),
            None => (d(0), d(0)),
        };
        assert_eq!(expected_income, income, "income mismatch for {month}");
        assert_eq!(expected_expense, expense, "expense mismatch for {month}");
        month = next_month(month);
    }
}

fn next_month(date: NaiveDate) -> NaiveDate {
    date.checked_add_months(Months::new(1)).expect("next month")
}

#[tokio::test]
async fn orphaned_categories_still_count_as_root_category_totals() {
    let s = setup().await;
    let w = &s.w;
    let orphan = w.category("Orphaned Category", None).await;
    sqlx::query("UPDATE categories SET parent_id = gen_random_uuid() WHERE id = $1")
        .bind(orphan)
        .execute(&*w.db)
        .await
        .unwrap();
    w.transaction(txn(s.checking, 123).category(orphan)).await;

    let expense = stmt(w)
        .await
        .expense_totals(&last_30_days(), None)
        .await
        .unwrap();

    assert_eq!(expense.total, d(200 + 300 + 400 + 123));
    assert_eq!(category_total(&expense, orphan), d(123));
}

#[tokio::test]
async fn calculates_income_for_a_period() {
    let s = setup().await;
    let income = stmt(&s.w)
        .await
        .income_totals(&last_30_days(), None)
        .await
        .unwrap();

    assert_eq!(income.total, d(1000));
    assert_eq!(category_total(&income, s.income), d(1000));
}

#[tokio::test]
async fn totals_for_scopes_totals_to_a_period_and_optional_account_ids() {
    let s = setup().await;
    let statement = stmt(&s.w).await;
    let period = last_30_days();

    let all = statement.totals_for(&period, None, None).await.unwrap();
    assert_eq!(all.income_money, usd(1000));
    assert_eq!(all.expense_money, usd(900));

    let checking = statement
        .totals_for(&period, Some(&[s.checking]), None)
        .await
        .unwrap();
    assert_eq!(checking.income_money, usd(1000));
    assert_eq!(checking.expense_money, usd(200));
}

#[tokio::test]
async fn totals_for_limits_totals_to_transactions_carrying_any_of_the_tag_ids() {
    let s = setup().await;
    let w = &s.w;
    let travel = w.tag("Travel").await;
    let work = w.tag("Work").await;
    w.transaction(txn(s.checking, 30).category(s.food).tag(travel))
        .await;
    w.transaction(txn(s.checking, 50).category(s.food).tag(work))
        .await;
    w.transaction(txn(s.checking, 20).category(s.food).tag(travel).tag(work))
        .await;
    w.transaction(txn(s.checking, -10).category(s.income).tag(travel))
        .await;

    let totals = stmt(w)
        .await
        .totals_for(&last_30_days(), None, Some(&[travel, work]))
        .await
        .unwrap();

    assert_eq!(totals.income_money, usd(10));
    assert_eq!(totals.expense_money, usd(30 + 50 + 20));
    assert_eq!(totals.transactions_count, 4);
}

#[tokio::test]
async fn tagged_totals_follow_tag_changes_that_do_not_touch_entries() {
    let s = setup().await;
    let w = &s.w;
    let travel = w.tag("Travel").await;
    let trip = w.tag("Trip").await;
    w.transaction(txn(s.checking, 30).category(s.food).tag(travel))
        .await;
    let toggled = w.transaction(txn(s.checking, 50).category(s.food)).await;
    w.transaction(txn(s.checking, 20).category(s.food).tag(trip))
        .await;
    let expenses = |statement: IncomeStatement| async move {
        statement
            .totals_for(&last_30_days(), None, Some(&[travel]))
            .await
            .unwrap()
            .expense_money
    };

    assert_eq!(expenses(stmt(w).await).await, usd(30));

    toggle_tag(w, toggled, travel).await;
    assert_eq!(expenses(stmt(w).await).await, usd(80));

    replace_and_destroy_tag(w, trip, travel).await;
    assert_eq!(expenses(stmt(w).await).await, usd(100));

    toggle_tag(w, toggled, travel).await;
    assert_eq!(expenses(stmt(w).await).await, usd(50));
}

#[tokio::test]
async fn eligible_accounts_excludes_accounts_not_reflected_in_totals() {
    let s = setup().await;
    let w = &s.w;
    let family = w.family_id;
    let tax_advantaged = add_account(
        w,
        AccountSpec::new(family, "401k", "Investment", 10000).subtype("401k"),
    )
    .await;
    let excluded = add_account(
        w,
        AccountSpec::new(family, "Excluded", "Depository", 0).excluded_from_reports(),
    )
    .await;

    let eligible = stmt(w).await.eligible_accounts().await.unwrap();

    assert!(eligible.contains(&s.checking));
    assert!(!eligible.contains(&tax_advantaged));
    assert!(!eligible.contains(&excluded));
}

#[tokio::test]
async fn excludes_regular_transfers_from_income_statement_calculations() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 500).kind("funds_movement"))
        .await;
    w.transaction(txn(s.credit_card, -500).kind("funds_movement"))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn includes_loan_payments_as_expenses_in_income_statement() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 1000).kind("loan_payment"))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(1900));
}

#[tokio::test]
async fn excludes_one_time_transactions_from_income_statement_calculations() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 250).category(s.groceries).kind("one_time"))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn excludes_payment_transactions_from_income_statement_calculations() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 300).kind("cc_payment")).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn excludes_excluded_transactions_from_income_statement_calculations() {
    let s = setup().await;
    let w = &s.w;
    let entry = w
        .transaction(txn(s.checking, 250).category(s.groceries))
        .await;
    set_excluded(w, entry, true).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

// A flag PostgreSQL cannot cast to boolean used to raise and take the whole statement down.
#[tokio::test]
async fn a_pending_flag_postgresql_cannot_cast_neither_raises_nor_counts() {
    assert_flagged_expense_is_left_out("maybe").await;
}

// Transaction#pending? calls "no" pending; PostgreSQL's ::boolean called it posted and counted it.
#[tokio::test]
async fn a_no_pending_flag_is_pending_as_transaction_pending_says() {
    assert_flagged_expense_is_left_out("no").await;
}

async fn assert_flagged_expense_is_left_out(flag: &str) {
    let s = setup().await;
    let w = &s.w;
    let flagged = w
        .transaction(txn(s.checking, 250).category(s.groceries))
        .await;
    set_pending_flag(w, flagged, json!({ "plaid": { "pending": flag } })).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn handles_transactions_without_categories() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 150)).await;

    let statement = stmt(w).await;
    let totals = statement.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.expense_money, usd(1050));
}

#[tokio::test]
async fn includes_investment_contribution_transactions_as_expenses_in_income_statement() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 1000).kind("investment_contribution"))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(1900));
}

#[tokio::test]
async fn reports_investment_contributions_as_invested_when_the_family_does_not_count_them_as_spending()
 {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 1000).kind("investment_contribution"))
        .await;
    set_investment_contributions_as_spending(w, false).await;

    let statement = stmt(w).await;
    let totals = statement.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
    assert_eq!(
        statement
            .expense_totals(&last_30_days(), None)
            .await
            .unwrap()
            .total,
        d(900)
    );
    assert_eq!(
        statement.invested_total(&last_30_days()).await.unwrap(),
        usd(1000)
    );
}

#[tokio::test]
async fn invested_total_is_zero_while_investing_counts_as_spending() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 1000).kind("investment_contribution"))
        .await;

    let statement = stmt(w).await;

    assert_eq!(
        statement.invested_total(&last_30_days()).await.unwrap(),
        usd(0)
    );
    assert_eq!(
        statement
            .expense_totals(&last_30_days(), None)
            .await
            .unwrap()
            .total,
        d(1900)
    );
}

#[tokio::test]
async fn loan_payments_still_count_as_spending_when_investing_does_not() {
    let s = setup().await;
    let w = &s.w;
    w.transaction(txn(s.checking, 300).kind("loan_payment"))
        .await;
    set_investment_contributions_as_spending(w, false).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.expense_money, usd(1200));
}

#[tokio::test]
async fn includes_provider_imported_investment_contribution_inflows_as_expenses() {
    let s = setup().await;
    let w = &s.w;
    let investment = add_account(
        w,
        AccountSpec::new(w.family_id, "401k", "Investment", 10000),
    )
    .await;
    // Negative is an inflow to the investment account; the kind still makes it an expense.
    w.transaction(txn(investment, -500).kind("investment_contribution"))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(1400));
}

#[tokio::test]
async fn excludes_transactions_from_tax_advantaged_roth_ira_accounts() {
    let s = setup().await;
    let w = &s.w;
    let roth = add_account(
        w,
        AccountSpec::new(w.family_id, "Roth IRA", "Investment", 50000).subtype("roth_ira"),
    )
    .await;
    w.transaction(txn(roth, -200).category(s.income)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn excludes_transactions_from_tax_deferred_401k_accounts() {
    let s = setup().await;
    let w = &s.w;
    let account = add_account(
        w,
        AccountSpec::new(w.family_id, "Company 401k", "Investment", 100000).subtype("401k"),
    )
    .await;
    w.transaction(txn(account, -500).category(s.income)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn includes_transactions_from_taxable_brokerage_accounts() {
    let s = setup().await;
    let w = &s.w;
    let brokerage = add_account(
        w,
        AccountSpec::new(w.family_id, "Brokerage", "Investment", 25000).subtype("brokerage"),
    )
    .await;
    w.transaction(txn(brokerage, -300).category(s.income)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.income_money, usd(1300));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn includes_transactions_from_default_taxable_crypto_accounts() {
    let s = setup().await;
    let w = &s.w;
    let crypto = add_account(w, AccountSpec::new(w.family_id, "Coinbase", "Crypto", 5000)).await;
    w.transaction(txn(crypto, 100).category(s.groceries)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.expense_money, usd(1000));
}

#[tokio::test]
async fn excludes_transactions_from_tax_deferred_crypto_accounts() {
    let s = setup().await;
    let w = &s.w;
    let crypto = add_account(
        w,
        AccountSpec::new(w.family_id, "Crypto IRA", "Crypto", 10000).tax_treatment("tax_deferred"),
    )
    .await;
    w.transaction(txn(crypto, 250).category(s.groceries)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn family_tax_advantaged_account_ids_returns_correct_accounts() {
    let s = setup().await;
    let w = &s.w;
    let family = w.family_id;
    let roth = add_account(
        w,
        AccountSpec::new(family, "Roth IRA", "Investment", 50000).subtype("roth_ira"),
    )
    .await;
    let traditional = add_account(
        w,
        AccountSpec::new(family, "Traditional IRA", "Investment", 30000).subtype("ira"),
    )
    .await;
    let brokerage = add_account(
        w,
        AccountSpec::new(family, "Brokerage", "Investment", 25000).subtype("brokerage"),
    )
    .await;
    let crypto_taxable = add_account(
        w,
        AccountSpec::new(family, "Crypto Taxable", "Crypto", 5000),
    )
    .await;
    let crypto_deferred = add_account(
        w,
        AccountSpec::new(family, "Crypto IRA", "Crypto", 10000).tax_treatment("tax_deferred"),
    )
    .await;

    let ids = FamilyScope::load(&pool(w), family, today())
        .await
        .unwrap()
        .tax_advantaged_account_ids;

    assert!(ids.contains(&roth));
    assert!(ids.contains(&traditional));
    assert!(ids.contains(&crypto_deferred));
    assert!(!ids.contains(&brokerage));
    assert!(!ids.contains(&crypto_taxable));
    assert!(!ids.contains(&s.checking));
    assert!(!ids.contains(&s.credit_card));
}

#[tokio::test]
async fn family_tax_advantaged_account_ids_includes_hsa_depository_accounts_and_excludes_other_depositories()
 {
    let s = setup().await;
    let w = &s.w;
    let family = w.family_id;
    let hsa = add_account(
        w,
        AccountSpec::new(family, "Fidelity HSA Cash", "Depository", 3000).subtype("hsa"),
    )
    .await;
    let savings = add_account(
        w,
        AccountSpec::new(family, "Emergency Savings", "Depository", 8000).subtype("savings"),
    )
    .await;

    let ids = FamilyScope::load(&pool(w), family, today())
        .await
        .unwrap()
        .tax_advantaged_account_ids;

    assert!(ids.contains(&hsa));
    assert!(!ids.contains(&savings));
    assert!(!ids.contains(&s.checking));
}

#[tokio::test]
async fn excludes_transactions_from_accounts_with_exclude_from_reports_set() {
    let s = setup().await;
    let w = &s.w;
    let excluded = add_account(
        w,
        AccountSpec::new(w.family_id, "Excluded Checking", "Depository", 3000)
            .excluded_from_reports(),
    )
    .await;
    w.transaction(txn(excluded, 500).category(s.groceries))
        .await;
    w.transaction(txn(excluded, -300).category(s.income)).await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 4);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(900));
}

#[tokio::test]
async fn includes_transactions_from_accounts_without_exclude_from_reports() {
    let s = setup().await;
    let w = &s.w;
    let included = add_account(
        w,
        AccountSpec::new(w.family_id, "Included Checking", "Depository", 3000),
    )
    .await;
    w.transaction(txn(included, 100).category(s.groceries))
        .await;

    let totals = stmt(w).await.totals(None, &last_30_days()).await.unwrap();

    assert_eq!(totals.transactions_count, 5);
    assert_eq!(totals.income_money, usd(1000));
    assert_eq!(totals.expense_money, usd(1000));
}

#[tokio::test]
async fn net_category_totals_nets_expense_and_refund_in_the_same_category() {
    let s = setup().await;
    let w = &s.w;
    clear_entries(w).await;
    w.transaction(txn(s.checking, 200).category(s.food)).await;
    w.transaction(txn(s.checking, -50).category(s.food)).await;

    let net = stmt(w)
        .await
        .net_category_totals(&last_30_days())
        .await
        .unwrap();

    assert_eq!(net.total_net_expense, d(150));
    assert_eq!(net.total_net_income, d(0));
    let food = net
        .net_expense_categories
        .iter()
        .find(|ct| ct.category.id == Some(s.food))
        .expect("food on the expense side");
    assert_eq!(food.total, d(150));
    assert!((food.weight - 100.0).abs() < 0.1);
}

#[tokio::test]
async fn net_category_totals_places_category_on_income_side_when_refunds_exceed_expenses() {
    let s = setup().await;
    let w = &s.w;
    clear_entries(w).await;
    w.transaction(txn(s.checking, 100).category(s.food)).await;
    w.transaction(txn(s.checking, -250).category(s.food)).await;

    let net = stmt(w)
        .await
        .net_category_totals(&last_30_days())
        .await
        .unwrap();

    assert_eq!(net.total_net_expense, d(0));
    assert_eq!(net.total_net_income, d(150));
    let food = net
        .net_income_categories
        .iter()
        .find(|ct| ct.category.id == Some(s.food))
        .expect("food on the income side");
    assert_eq!(food.total, d(150));
    assert!(
        net.net_expense_categories
            .iter()
            .all(|ct| ct.category.id != Some(s.food))
    );
}

#[tokio::test]
async fn returns_zero_totals_when_family_has_only_tax_advantaged_accounts() {
    let w = world().await;
    let family = new_family(&w, "Retirement Only Family").await;
    let retirement = add_account(
        &w,
        AccountSpec::new(family, "401k", "Investment", 100000).subtype("401k"),
    )
    .await;
    let roth = add_account(
        &w,
        AccountSpec::new(family, "Roth IRA", "Investment", 50000).subtype("roth_ira"),
    )
    .await;
    w.transaction(txn(retirement, 500).date(today() - Duration::days(5)))
        .await;
    w.transaction(txn(roth, 200).date(today() - Duration::days(3)))
        .await;

    let scope = FamilyScope::load(&pool(&w), family, today()).await.unwrap();
    assert_eq!(scope.tax_advantaged_account_ids.len(), 2);
    assert!(scope.tax_advantaged_account_ids.contains(&retirement));
    assert!(scope.tax_advantaged_account_ids.contains(&roth));

    let totals = IncomeStatement::new(pool(&w), scope, None)
        .totals(None, &last_30_days())
        .await
        .unwrap();

    assert_eq!(totals.transactions_count, 0);
    assert_eq!(totals.income_money, usd(0));
    assert_eq!(totals.expense_money, usd(0));
}

#[tokio::test]
async fn reuses_the_totals_query_for_income_and_expense_in_the_same_period() {
    let s = setup().await;
    let statement = stmt(&s.w).await;
    let period = last_30_days();

    let (_, statements) = capture_sql(async {
        statement.income_totals(&period, None).await.unwrap();
        statement.expense_totals(&period, None).await.unwrap();
    })
    .await;

    let totals_queries = statements
        .iter()
        .filter(|sql| sql.contains("UNION ALL"))
        .count();
    assert_eq!(totals_queries, 1);
}

#[tokio::test]
async fn bill_expense_totals_counts_only_the_spending_that_paid_bills_rolled_into_parents() {
    let s = setup().await;
    let w = &s.w;
    let bill = create_bill(w, s.groceries, 50, "Veg box", s.checking).await;
    pay_bill(w, bill, today()).await;

    let totals = stmt(w)
        .await
        .bill_expense_totals(&current_month())
        .await
        .unwrap();

    assert_eq!(category_total(&totals, s.groceries), d(50));
    assert_eq!(category_total(&totals, s.food), d(50));
    let expense = stmt(w)
        .await
        .expense_totals(&current_month(), None)
        .await
        .unwrap();
    assert_eq!(category_total(&expense, s.food), d(900 + 50));
}

#[tokio::test]
async fn bill_expense_totals_counts_a_payment_once_however_many_occurrences_it_settles() {
    let s = setup().await;
    let w = &s.w;
    let bill = create_bill(w, s.groceries, 50, "Veg box", s.checking).await;
    let entry = pay_bill(w, bill, today()).await;
    let occurrence: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences (recurring_transaction_id, family_id, original_due_on, \
           due_on, currency, expected_amount, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', 10, 'scheduled', now(), now()) RETURNING id",
    )
    .bind(bill.id)
    .bind(w.family_id)
    .bind(today() + Duration::days(1))
    .fetch_one(&*w.db)
    .await
    .unwrap();
    allocate(w, occurrence, entry, 10, "confirmed", "auto_matched").await;

    let totals = stmt(w)
        .await
        .bill_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(category_total(&totals, s.food), d(50));
}

// Totals are read live, so linking and unlinking a payment is visible at once.
#[tokio::test]
async fn bill_expense_totals_follows_payments_linked_and_unlinked_the_same_day() {
    let s = setup().await;
    let w = &s.w;
    let bill = create_bill(w, s.groceries, 50, "Veg box", s.checking).await;
    let entry = pay_bill(w, bill, today()).await;
    let food_bills = |statement: IncomeStatement| async move {
        category_total(
            &statement
                .bill_expense_totals(&current_month())
                .await
                .unwrap(),
            s.food,
        )
    };
    assert_eq!(food_bills(stmt(w).await).await, d(50));

    let allocation = allocation_of_entry(w, entry).await;
    let occurrence = occurrence_of_allocation(w, allocation).await;
    delete_allocation(w, allocation).await;
    assert_eq!(food_bills(stmt(w).await).await, d(0));

    let relinked = allocate(w, occurrence, entry, 50, "suggested", "auto_matched").await;
    assert_eq!(food_bills(stmt(w).await).await, d(0));

    update_allocation(w, relinked, "confirmed", "user_confirmed").await;
    assert_eq!(food_bills(stmt(w).await).await, d(50));
}

// A bill that ended keeps its tombstone; its payments must not count.
#[tokio::test]
async fn bill_expense_totals_ignores_payments_of_ended_bills() {
    let s = setup().await;
    let w = &s.w;
    let bill = create_bill(w, s.groceries, 50, "Veg box", s.checking).await;
    pay_bill(w, bill, today()).await;
    set_bill_status(w, bill, "ended").await;

    let totals = stmt(w)
        .await
        .bill_expense_totals(&current_month())
        .await
        .unwrap();
    assert_eq!(category_total(&totals, s.food), d(0));
}

// A split payment is excluded and its children count in its place: the expense parts in their
// own categories, the transfer part not at all.
#[tokio::test]
async fn bill_expense_totals_counts_the_spending_parts_of_a_split_payment() {
    let s = setup().await;
    let w = &s.w;
    let fees = w.category("Fees", None).await;
    let bill = create_bill(w, s.groceries, 50, "Veg box", s.checking).await;
    let entry = pay_bill(w, bill, today()).await;
    split_payment(
        w,
        entry,
        &[
            (30, Some(s.groceries), None),
            (15, Some(fees), None),
            (5, None, Some("funds_movement")),
        ],
    )
    .await;

    let totals = stmt(w)
        .await
        .bill_expense_totals(&current_month())
        .await
        .unwrap();

    assert_eq!(category_total(&totals, s.groceries), d(30));
    assert_eq!(category_total(&totals, s.food), d(30));
    assert_eq!(category_total(&totals, fees), d(15));
    assert_eq!(totals.total, d(45));
}

// The future-dated payment still falls inside the period, mid-month.
#[tokio::test]
async fn bill_expense_totals_leaves_out_what_expense_totals_leaves_out() {
    let s = setup().await;
    let w = &s.w;
    let as_of = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap();
    let paid = pay_bill(
        w,
        create_bill(w, s.groceries, 50, "Veg box", s.checking).await,
        as_of,
    )
    .await;
    set_excluded(w, paid, true).await;
    let future = create_bill(w, s.groceries, 60, "Future", s.checking).await;
    pay_bill(w, future, as_of + Duration::days(1)).await;
    let hidden = add_account(
        w,
        AccountSpec::new(w.family_id, "Hidden", "Depository", 0).excluded_from_reports(),
    )
    .await;
    let hidden_bill = create_bill(w, s.groceries, 70, "Hidden", hidden).await;
    pay_bill(w, hidden_bill, as_of).await;

    let totals = statement_at(w, as_of)
        .await
        .bill_expense_totals(&Period::current_month_for(1, as_of))
        .await
        .unwrap();

    assert_eq!(category_total(&totals, s.food), d(0));
}
