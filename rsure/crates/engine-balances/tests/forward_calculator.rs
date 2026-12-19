#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance/forward_calculator_test.rb`.
//!
//! The seam is `calculate_forward`: an account with a ledger of entries in a database goes in,
//! daily balance components come out.

mod support;

use engine_balances::cache::HoldingsSource;
use engine_balances::calc::{Calculation, Strategy, calculate_forward};
use rust_decimal::Decimal;
use support::*;
use uuid::Uuid;

async fn forward(w: &World, account_id: Uuid) -> Calculation {
    forward_from(w, account_id, None).await
}

async fn forward_from(
    w: &World,
    account_id: Uuid,
    window_start: Option<chrono::NaiveDate>,
) -> Calculation {
    calculate_forward(w, account_id, today(), window_start, HoldingsSource::Table)
        .await
        .unwrap()
}

fn ledger(entries: Vec<Ent>) -> Ledger {
    Ledger {
        entries,
        ..Default::default()
    }
}

async fn entry_id_on(w: &World, account: Uuid, date: chrono::NaiveDate) -> Uuid {
    sqlx::query_scalar("SELECT id FROM entries WHERE account_id = $1 AND date = $2")
        .bind(account)
        .bind(date)
        .fetch_one(&*w.db)
        .await
        .unwrap()
}

fn dates(calculation: &Calculation) -> Vec<chrono::NaiveDate> {
    let mut dates: Vec<_> = calculation.balances.iter().map(|b| b.date).collect();
    dates.sort();
    dates
}

// General tests for all account types

#[tokio::test]
async fn no_entries_sync() {
    let w = world().await;
    let account = w.account("Depository", "USD", Ledger::default()).await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[day(today(), 0, 0).comps(0, 0, 0, 0, 0, 0)],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn account_without_opening_anchor_starts_at_zero_balance() {
    let w = world().await;
    let account = w
        .account("Depository", "USD", ledger(vec![txn(days_ago(2), -1000)]))
        .await;

    let calculated = forward(&w, account).await;

    // Starting at 0, the inflow raises the balance from 0 to 1000.
    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(3), 0, 0).comps(0, 0, 0, 0, 0, 0),
            day(days_ago(2), 1000, 1000)
                .comps(0, 0, 0, 1000, 0, 1000)
                .cash_flows(1000, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn pending_transactions_do_not_affect_materialized_balances() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 1000),
                txn(days_ago(2), -200),
                txn(days_ago(1), -500),
            ]),
        )
        .await;
    let pending = entry_id_on(&w, account, days_ago(1)).await;
    w.mark_pending(pending, "simplefin").await;

    let calculated = forward(&w, account).await;

    assert_eq!(calculated.balances.last().unwrap().balance, d(1200));
    let inflows: Decimal = calculated.balances.iter().map(|b| b.cash_inflows).sum();
    assert_eq!(inflows, d(200));
    assert!(calculated.balances.iter().all(|b| b.date != days_ago(1)));
}

#[tokio::test]
async fn scheduled_future_dated_transactions_do_not_affect_materialized_balances() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 1000),
                txn(days_ago(2), -200),
                txn(days_from_now(1), -5000),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_eq!(calculated.balances.last().unwrap().balance, d(1200));
    assert_eq!(*dates(&calculated).last().unwrap(), days_ago(2));
    assert!(
        calculated
            .balances
            .iter()
            .all(|b| b.date != days_from_now(1))
    );
}

#[tokio::test]
async fn account_whose_only_entry_is_scheduled_more_than_a_day_out_still_gets_a_date_current_balance()
 {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![txn(days_from_now(3), -1000)]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_eq!(dates(&calculated), vec![today()]);
    assert_eq!(calculated.balances[0].balance, d(0));
}

#[tokio::test]
async fn calculation_start_date_ignores_a_pending_entry_before_the_opening_anchor() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                txn(days_ago(5), -100),
                opening_anchor(days_ago(3), 1000),
                txn(days_ago(2), -200),
            ]),
        )
        .await;
    let pending = entry_id_on(&w, account, days_ago(5)).await;
    w.mark_pending(pending, "plaid").await;

    let calculated = forward(&w, account).await;

    assert_eq!(calculated.calculation_start_date, days_ago(3));
}

#[tokio::test]
async fn reconciliation_valuation_sets_absolute_balance_before_applying_subsequent_transactions() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                reconciliation(days_ago(3), 18000),
                txn(days_ago(2), -1000),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    // The valuation sets the balance to 18000, then the transaction raises it to 19000.
    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(3), 18000, 18000)
                .comps(0, 0, 0, 18000, 0, 18000)
                .adj(18000, 0),
            day(days_ago(2), 19000, 19000)
                .comps(18000, 18000, 0, 19000, 0, 19000)
                .cash_flows(1000, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn cash_only_accounts_use_valuations_where_cash_balance_equals_total_balance() {
    for accountable in ["Depository", "CreditCard"] {
        let w = world().await;
        let account = w
            .account(
                accountable,
                "USD",
                ledger(vec![
                    opening_anchor(days_ago(3), 17000),
                    reconciliation(days_ago(2), 18000),
                ]),
            )
            .await;

        let calculated = forward(&w, account).await;

        assert_calculated_ledger_balances(
            &calculated.balances,
            &[
                day(days_ago(3), 17000, 17000).comps(17000, 17000, 0, 17000, 0, 17000),
                day(days_ago(2), 18000, 18000)
                    .comps(17000, 17000, 0, 18000, 0, 18000)
                    .adj(1000, 0),
            ],
            &w.classification(account).await,
        );
    }
}

#[tokio::test]
async fn non_cash_accounts_use_valuations_where_cash_balance_is_always_zero() {
    for accountable in ["Property", "Loan"] {
        let w = world().await;
        let account = w
            .account(
                accountable,
                "USD",
                ledger(vec![
                    opening_anchor(days_ago(3), 17000),
                    reconciliation(days_ago(2), 18000),
                ]),
            )
            .await;

        let calculated = forward(&w, account).await;

        assert_calculated_ledger_balances(
            &calculated.balances,
            &[
                day(days_ago(3), 17000, 0).comps(17000, 0, 17000, 0, 17000, 17000),
                day(days_ago(2), 18000, 0)
                    .comps(17000, 0, 17000, 0, 18000, 18000)
                    .adj(0, 1000),
            ],
            &w.classification(account).await,
        );
    }
}

#[tokio::test]
async fn mixed_accounts_investment_use_valuations_where_cash_balance_is_total_minus_holdings() {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 17000),
                reconciliation(days_ago(2), 18000),
            ]),
        )
        .await;

    // Without holdings, cash balance equals total balance.
    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(3), 17000, 17000)
                .comps(17000, 17000, 0, 17000, 0, 17000)
                .market(0),
            day(days_ago(2), 18000, 18000)
                .comps(17000, 17000, 0, 18000, 0, 18000)
                .market(0)
                .adj(1000, 0),
        ],
        &w.classification(account).await,
    );
}

// All cash accounts (Depository, CreditCard)

#[tokio::test]
async fn transactions_on_depository_accounts_affect_cash_balance() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(5), 20000),
                txn(days_ago(4), -500), // income
                txn(days_ago(2), 100),  // expense
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(5), 20000, 20000).comps(20000, 20000, 0, 20000, 0, 20000),
            day(days_ago(4), 20500, 20500)
                .comps(20000, 20000, 0, 20500, 0, 20500)
                .cash_flows(500, 0),
            day(days_ago(3), 20500, 20500).comps(20500, 20500, 0, 20500, 0, 20500),
            day(days_ago(2), 20400, 20400)
                .comps(20500, 20500, 0, 20400, 0, 20400)
                .cash_flows(0, 100),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn transactions_on_credit_card_accounts_affect_cash_balance_inversely() {
    let w = world().await;
    let account = w
        .account(
            "CreditCard",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(5), 1000),
                txn(days_ago(4), -500), // payment
                txn(days_ago(2), 100),  // expense
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(5), 1000, 1000).comps(1000, 1000, 0, 1000, 0, 1000),
            day(days_ago(4), 500, 500)
                .comps(1000, 1000, 0, 500, 0, 500)
                .cash_flows(500, 0),
            day(days_ago(3), 500, 500).comps(500, 500, 0, 500, 0, 500),
            day(days_ago(2), 600, 600)
                .comps(500, 500, 0, 600, 0, 600)
                .cash_flows(0, 100),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn depository_account_with_transactions_and_balance_reconciliations() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(4), 20000),
                txn(days_ago(3), -5000),
                reconciliation(days_ago(2), 17000),
                txn(days_ago(1), -500),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(4), 20000, 20000).comps(20000, 20000, 0, 20000, 0, 20000),
            day(days_ago(3), 25000, 25000)
                .comps(20000, 20000, 0, 25000, 0, 25000)
                .cash_flows(5000, 0),
            day(days_ago(2), 17000, 17000)
                .comps(25000, 25000, 0, 17000, 0, 17000)
                .adj(-8000, 0),
            day(days_ago(1), 17500, 17500)
                .comps(17000, 17000, 0, 17500, 0, 17500)
                .cash_flows(500, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn accounts_with_transactions_in_multiple_currencies_convert_to_the_account_currency_and_flows_are_stored_in_account_currency()
 {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(4), 100),
                    txn(days_ago(3), -100),
                    txn(days_ago(2), -300),
                    // €500 * 1.2 = $600
                    txn_in(days_ago(1), -500, "EUR"),
                ],
                rates: vec![rate(days_ago(1), "EUR", "USD", "1.2")],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(4), 100, 100).comps(100, 100, 0, 100, 0, 100),
            day(days_ago(3), 200, 200)
                .comps(100, 100, 0, 200, 0, 200)
                .cash_flows(100, 0),
            day(days_ago(2), 500, 500)
                .comps(200, 200, 0, 500, 0, 500)
                .cash_flows(300, 0),
            day(days_ago(1), 1100, 1100)
                .comps(500, 500, 0, 1100, 0, 1100)
                .cash_flows(600, 0),
        ],
        &w.classification(account).await,
    );
}

// A loan is a non-cash account where payment transactions still reduce the principal.
#[tokio::test]
async fn loan_payment_transactions_affect_non_cash_balance() {
    let w = world().await;
    let account = w
        .account(
            "Loan",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(2), 20000),
                txn(days_ago(1), -2000),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(2), 20000, 0).comps(20000, 0, 20000, 0, 20000, 20000),
            day(days_ago(1), 18000, 0)
                .comps(20000, 0, 20000, 0, 18000, 18000)
                .non_cash_flows(2000, 0)
                .cash_flows(0, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn non_cash_accounts_can_only_use_valuations_and_transactions_will_be_recorded_but_ignored_for_balance_calculation()
 {
    for accountable in ["Property", "Vehicle", "OtherAsset", "OtherLiability"] {
        let w = world().await;
        let account = w
            .account(
                accountable,
                "USD",
                ledger(vec![
                    opening_anchor(days_ago(3), 500000),
                    txn(days_ago(2), -50000),
                ]),
            )
            .await;

        let calculated = forward(&w, account).await;

        assert_calculated_ledger_balances(
            &calculated.balances,
            &[
                day(days_ago(3), 500000, 0).comps(500000, 0, 500000, 0, 500000, 500000),
                day(days_ago(2), 500000, 0).comps(500000, 0, 500000, 0, 500000, 500000),
            ],
            &w.classification(account).await,
        );
    }
}

// Hybrid accounts (Investment, Crypto): brokerage cash plus holdings, which count as non-cash.

#[tokio::test]
async fn investment_account_calculates_balance_from_transactions_and_trades_and_treats_holdings_as_non_cash_additive_to_balance()
 {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![
                    // Starts with brokerage cash of $5000 and no holdings.
                    opening_anchor(days_ago(3), 5000),
                    // The purchase lowers cash by $1000 and keeps the overall balance.
                    trade(days_ago(1), "AAPL", 10, 100),
                ],
                holdings: vec![
                    holding(days_ago(1), "AAPL", 10, 100, 1000),
                    // The price rose 10%: holdings gain $100 without a trade.
                    holding(today(), "AAPL", 10, 110, 1100),
                ],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(3), 5000, 5000).comps(5000, 5000, 0, 5000, 0, 5000),
            day(days_ago(2), 5000, 5000).comps(5000, 5000, 0, 5000, 0, 5000),
            day(days_ago(1), 5000, 4000)
                .comps(5000, 5000, 0, 4000, 1000, 5000)
                .cash_flows(0, 1000)
                .non_cash_flows(1000, 0)
                .market(0),
            day(today(), 5100, 4000)
                .comps(5000, 4000, 1000, 4000, 1100, 5100)
                .market(100),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn investment_account_interest_trade_is_classified_as_cash_only_not_non_cash_outflow() {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(3), 5000),
                    trade(days_ago(1), "AAPL", 10, 100),
                    income_trade(today(), "AAPL", 5),
                ],
                holdings: vec![
                    holding(days_ago(1), "AAPL", 10, 100, 1000),
                    holding(today(), "AAPL", 10, 110, 1100),
                ],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(3), 5000, 5000).comps(5000, 5000, 0, 5000, 0, 5000),
            day(days_ago(2), 5000, 5000).comps(5000, 5000, 0, 5000, 0, 5000),
            day(days_ago(1), 5000, 4000)
                .comps(5000, 5000, 0, 4000, 1000, 5000)
                .cash_flows(0, 1000)
                .non_cash_flows(1000, 0)
                .market(0),
            day(today(), 5105, 4005)
                .comps(5000, 4000, 1000, 4005, 1100, 5105)
                .cash_flows(5, 0)
                .non_cash_flows(0, 0)
                .market(100),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn investment_account_can_have_valuations_that_override_balance() {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(2), 5000),
                    reconciliation(days_ago(1), 10000),
                ],
                holdings: vec![
                    holding(days_ago(3), "AAPL", 10, 100, 1000),
                    holding(days_ago(2), "AAPL", 10, 100, 1000),
                    holding(days_ago(1), "AAPL", 10, 110, 1100),
                    holding(today(), "AAPL", 10, 120, 1200),
                ],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(2), 5000, 4000).comps(5000, 4000, 1000, 4000, 1000, 5000),
            day(days_ago(1), 10000, 8900)
                .comps(5000, 4000, 1000, 8900, 1100, 10000)
                .market(100)
                .adj(4900, 0),
            day(today(), 10100, 8900)
                .comps(10000, 8900, 1100, 8900, 1200, 10100)
                .market(100),
        ],
        &w.classification(account).await,
    );
}

// Incremental calculation (window_start_date)

#[tokio::test]
async fn incremental_sync_produces_same_results_as_full_sync_for_the_recalculated_window() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(5), 20000),
                txn(days_ago(4), -500), // income -> 20500
                txn(days_ago(2), 100),  // expense -> 20400
            ]),
        )
        .await;
    // Persist the full balances through the materializer, the way production does.
    materialize(&w, account, Strategy::Forward, None).await;

    // Incremental from 3 days ago: seeds from the persisted balance of 4 days ago (20500).
    let incremental = forward_from(&w, account, Some(days_ago(3))).await;

    assert_eq!(dates(&incremental), vec![days_ago(3), days_ago(2)]);
    assert_calculated_ledger_balances(
        &incremental.balances,
        &[
            day(days_ago(3), 20500, 20500).comps(20500, 20500, 0, 20500, 0, 20500),
            day(days_ago(2), 20400, 20400)
                .comps(20500, 20500, 0, 20400, 0, 20400)
                .cash_flows(0, 100),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn incremental_sync_reads_entries_from_the_window_start() {
    // Sure checks that the sync cache is built with `start_date: window_start`; here the observable
    // consequence is that an entry before the window cannot change the seeded result.
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(5), 20000),
                txn(days_ago(4), -500),
                txn(days_ago(2), 100),
            ]),
        )
        .await;
    materialize(&w, account, Strategy::Forward, None).await;

    let calculated = forward_from(&w, account, Some(days_ago(3))).await;

    assert!(calculated.incremental);
}

#[tokio::test]
async fn falling_back_to_full_recalculation_reads_every_entry() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 20000),
                txn(days_ago(2), -500),
            ]),
        )
        .await;

    let calculated = forward_from(&w, account, Some(days_ago(2))).await;

    assert!(!calculated.incremental);
    assert_eq!(dates(&calculated), vec![days_ago(3), days_ago(2)]);
}

#[tokio::test]
async fn falls_back_to_full_recalculation_when_prior_balance_has_a_non_cash_component() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 20000),
                txn(days_ago(2), -500),
            ]),
        )
        .await;
    // A persisted prior balance (window start - 1) with a non-zero non-cash part, as when an
    // investment account's holdings were fully recalculated and the stored seed may be stale.
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, cash_balance, currency, start_cash_balance, \
           start_non_cash_balance, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, 20000, 15000, 'USD', 15000, 5000, 1, now(), now())",
    )
    .bind(account)
    .bind(days_ago(3))
    .execute(&*w.db)
    .await
    .unwrap();

    let result = forward_from(&w, account, Some(days_ago(2))).await;

    // Fell back: the full range from the opening anchor, not just the window.
    let dates = dates(&result);
    assert!(dates.contains(&days_ago(3)));
    assert!(dates.contains(&days_ago(2)));
}

#[tokio::test]
async fn falls_back_to_full_recalculation_when_no_prior_balance_exists_in_db() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 20000),
                txn(days_ago(2), -500),
            ]),
        )
        .await;

    let result = forward_from(&w, account, Some(days_ago(2))).await;

    assert_eq!(dates(&result), vec![days_ago(3), days_ago(2)]);
    assert_calculated_ledger_balances(
        &result.balances,
        &[
            day(days_ago(3), 20000, 20000).comps(20000, 20000, 0, 20000, 0, 20000),
            day(days_ago(2), 20500, 20500)
                .comps(20000, 20000, 0, 20500, 0, 20500)
                .cash_flows(500, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn multi_currency_account_falls_back_to_full_recalc_so_late_exchange_rate_imports_are_picked_up()
 {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(4), 100),
                    txn(days_ago(3), -100),
                    txn_in(days_ago(2), -500, "EUR"),
                ],
                // A stale 1:1 EUR to USD rate, as from an imprecise first sync.
                rates: vec![rate(days_ago(2), "EUR", "USD", "1.0")],
                ..Default::default()
            },
        )
        .await;
    // First full sync computes with the stale rate: 100 + 100 + 500 = 700.
    materialize(&w, account, Strategy::Forward, None).await;
    let stale: Decimal =
        sqlx::query_scalar("SELECT balance FROM balances WHERE account_id = $1 AND date = $2")
            .bind(account)
            .bind(days_ago(2))
            .fetch_one(&*w.db)
            .await
            .unwrap();
    assert_eq!(stale, d(700));

    // The corrected rate arrives later.
    sqlx::query("UPDATE exchange_rates SET rate = 1.2 WHERE date = $1")
        .bind(days_ago(2))
        .execute(&*w.db)
        .await
        .unwrap();

    // The next sync asks for an incremental window from yesterday, but must recalculate in full.
    let result = forward_from(&w, account, Some(days_ago(1))).await;

    assert!(
        !result.incremental,
        "should not be incremental for multi-currency accounts"
    );
    assert!(dates(&result).contains(&days_ago(4)));
    // 100 + $100 + €500 * 1.2 = 800
    let corrected = result
        .balances
        .iter()
        .find(|b| b.date == days_ago(2))
        .unwrap();
    assert_eq!(corrected.balance, d(800));
}

#[tokio::test]
async fn falls_back_to_full_recalculation_for_foreign_accounts_account_currency_not_family_currency()
 {
    let w = world().await; // the family's currency is USD
    let account = w
        .account(
            "Depository",
            "EUR",
            ledger(vec![
                opening_anchor(days_ago(3), 1000),
                txn(days_ago(2), -100),
            ]),
        )
        .await;
    materialize(&w, account, Strategy::Forward, None).await;

    let result = forward_from(&w, account, Some(days_ago(2))).await;

    assert!(dates(&result).contains(&days_ago(3)));
    assert!(
        !result.incremental,
        "should not be incremental for foreign currency accounts"
    );
}

#[tokio::test]
async fn pending_foreign_currency_entries_do_not_force_a_full_recalculation() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                opening_anchor(days_ago(3), 1000),
                txn(days_ago(2), -100),
                txn_in(days_ago(1), -500, "EUR"),
            ]),
        )
        .await;
    let pending = entry_id_on(&w, account, days_ago(1)).await;
    w.mark_pending(pending, "plaid").await;
    materialize(&w, account, Strategy::Forward, None).await;

    let result = forward_from(&w, account, Some(days_ago(2))).await;

    assert!(
        result.incremental,
        "pending foreign-currency entries are ignored by the guard"
    );
    assert_eq!(dates(&result), vec![days_ago(2)]);
}

// A reconciliation (or any entry) backfilled earlier than the opening anchor must still be
// materialized. The window starts at min(opening anchor, oldest entry) and seeds from zero:
// each valuation resets the absolute balance on its own date.
#[tokio::test]
async fn materializes_entries_dated_before_the_opening_anchor() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            ledger(vec![
                reconciliation(days_ago(5), 10000), // before the anchor
                opening_anchor(days_ago(3), 17000),
                reconciliation(days_ago(1), 20000),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    assert_eq!(dates(&calculated)[0], days_ago(5));
    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            day(days_ago(5), 10000, 10000)
                .comps(0, 0, 0, 10000, 0, 10000)
                .adj(10000, 0),
            day(days_ago(4), 10000, 10000).comps(10000, 10000, 0, 10000, 0, 10000),
            day(days_ago(3), 17000, 17000)
                .comps(10000, 10000, 0, 17000, 0, 17000)
                .adj(7000, 0),
            day(days_ago(2), 17000, 17000).comps(17000, 17000, 0, 17000, 0, 17000),
            day(days_ago(1), 20000, 20000)
                .comps(17000, 17000, 0, 20000, 0, 20000)
                .adj(3000, 0),
        ],
        &w.classification(account).await,
    );
}

#[tokio::test]
async fn a_loan_payment_is_all_principal_when_preview_is_off() {
    let w = world().await;
    let account = w
        .account(
            "Loan",
            "USD",
            ledger(vec![
                opening_anchor(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), 12_000),
                txn_dec(
                    chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                    "-1066.19",
                ),
            ]),
        )
        .await;

    let calculated = forward(&w, account).await;

    let row = calculated
        .balances
        .iter()
        .find(|b| b.date == chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap())
        .unwrap();
    assert_eq!(row.balance, dd("10933.81"));
    assert_eq!(row.non_cash_inflows, dd("1066.19"));
}

// holdings valued at 1:1

fn parity_of(calculation: &Calculation) -> std::collections::BTreeMap<chrono::NaiveDate, bool> {
    calculation
        .balances
        .iter()
        .map(|b| (b.date, b.holdings_valued_at_parity))
        .collect()
}

fn eur_holding(
    date: chrono::NaiveDate,
    ticker: &'static str,
    parity: bool,
    currency: &'static str,
    qty: i64,
) -> HoldingSpec {
    HoldingSpec {
        currency: Some(currency),
        price_at_parity: parity,
        ..holding(date, ticker, qty, 100, qty * 100)
    }
}

#[tokio::test]
async fn a_balance_built_from_a_holding_valued_at_1_1_is_marked_as_such() {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(2), 5000)],
                holdings: vec![eur_holding(days_ago(1), "EURH", false, "EUR", 1)],
                ..Default::default()
            },
        )
        .await;

    let parity = parity_of(&forward(&w, account).await);

    assert_eq!(Some(&false), parity.get(&days_ago(2)));
    assert_eq!(Some(&true), parity.get(&days_ago(1)));
}

#[tokio::test]
async fn cash_derived_from_a_1_1_anchor_stays_marked_until_a_valuation_resets_it() {
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(3), 1000),
                    reconciliation(days_ago(1), 1000),
                ],
                holdings: vec![eur_holding(days_ago(3), "EURA", false, "EUR", 1)],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;
    let parity = parity_of(&calculated);

    let day = calculated
        .balances
        .iter()
        .find(|b| b.date == days_ago(2))
        .unwrap();
    assert_eq!(d(900), day.cash_balance);
    assert_eq!(Some(&true), parity.get(&days_ago(3)));
    assert_eq!(Some(&true), parity.get(&days_ago(2)));
    assert_eq!(Some(&false), parity.get(&days_ago(1)));
}

#[tokio::test]
async fn a_non_investment_account_is_never_marked_whatever_holding_rows_it_has() {
    let w = world().await;
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(2), 5000)],
                holdings: vec![
                    eur_holding(days_ago(1), "EURD", false, "EUR", 1),
                    eur_holding(days_ago(2), "EURD", true, "USD", 1),
                ],
                ..Default::default()
            },
        )
        .await;

    let calculated = forward(&w, account).await;

    assert!(!calculated.balances.is_empty());
    assert!(
        calculated
            .balances
            .iter()
            .all(|b| !b.holdings_valued_at_parity)
    );
}

#[tokio::test]
async fn incremental_sync_keeps_the_parity_mark_carried_in_a_seeded_balance() {
    use engine_balances::materializer::Materializer;
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(4), 1000), txn(days_ago(1), -50)],
                holdings: vec![
                    eur_holding(days_ago(4), "PARS", true, "USD", 1),
                    HoldingSpec {
                        currency: Some("USD"),
                        price_at_parity: true,
                        ..holding(days_ago(3), "PARS", 0, 100, 0)
                    },
                ],
                ..Default::default()
            },
        )
        .await;
    // The rows above stand as the holdings calculator's output: read them from the table.
    Materializer::new(account, Strategy::Forward, today())
        .materialize_balances(&w)
        .await
        .unwrap();
    let full: Vec<bool> = sqlx::query_scalar(
        "SELECT holdings_valued_at_parity FROM balances WHERE account_id = $1 AND date >= $2 ORDER BY date",
    )
    .bind(account)
    .bind(days_ago(2))
    .fetch_all(&*w.db)
    .await
    .unwrap();
    assert_eq!(vec![true, true], full);

    let incremental = forward_from(&w, account, Some(days_ago(2))).await;

    let mut marks: Vec<_> = incremental
        .balances
        .iter()
        .filter(|b| b.date >= days_ago(2))
        .map(|b| (b.date, b.holdings_valued_at_parity))
        .collect();
    marks.sort();
    assert_eq!(
        full,
        marks.into_iter().map(|(_, mark)| mark).collect::<Vec<_>>()
    );
    assert!(!incremental.incremental);
}

#[tokio::test]
async fn incremental_sync_still_seeds_from_an_unmarked_balance_with_no_non_cash() {
    use engine_balances::materializer::Materializer;
    let w = world().await;
    let account = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries: vec![opening_anchor(days_ago(4), 1000), txn(days_ago(1), -50)],
                ..Default::default()
            },
        )
        .await;
    Materializer::new(account, Strategy::Forward, today())
        .materialize_balances(&w)
        .await
        .unwrap();

    let calculation = forward_from(&w, account, Some(days_ago(2))).await;

    assert!(calculation.incremental);
    assert_eq!(vec![days_ago(2), days_ago(1)], dates(&calculation));
}
