#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance/reverse_calculator_test.rb`.
//!
//! The reverse calculator serves linked accounts: it starts from the provider's current balance
//! and derives every earlier day.

mod support;

use chrono::NaiveDate;
use engine_balances::cache::HoldingsSource;
use engine_balances::calc::{Calculation, calculate_reverse};
use support::*;
use uuid::Uuid;

async fn reverse(w: &World, account_id: Uuid) -> Calculation {
    calculate_reverse(w, account_id, today(), HoldingsSource::Table)
        .await
        .unwrap()
}

async fn account(
    w: &World,
    accountable: &str,
    balance: i64,
    cash: i64,
    entries: Vec<Ent>,
    holdings: Vec<HoldingSpec>,
) -> Uuid {
    let id = w
        .account(
            accountable,
            "USD",
            Ledger {
                entries,
                holdings,
                ..Default::default()
            },
        )
        .await;
    w.set_cached_balance(id, balance, cash).await;
    id
}

fn flat(
    date: NaiveDate,
    balance: i64,
    cash: i64,
    start: i64,
    start_cash: i64,
    start_non_cash: i64,
    end_cash: i64,
    end_non_cash: i64,
) -> Expect {
    day(date, balance, cash).comps(
        start,
        start_cash,
        start_non_cash,
        end_cash,
        end_non_cash,
        balance,
    )
}

#[tokio::test]
async fn when_missing_anchor_and_no_entries_falls_back_to_cached_account_balance() {
    let w = world().await;
    let id = account(&w, "Depository", 20000, 20000, vec![], vec![]).await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[flat(today(), 20000, 20000, 20000, 20000, 0, 20000, 0)],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn opening_boundary_difference_is_surfaced_as_an_adjustment_instead_of_a_silent_jump() {
    let w = world().await;
    let opening = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let day_after = opening + chrono::Duration::days(1);
    let transaction_date = opening + chrono::Duration::days(2);
    let anchor_date = transaction_date + chrono::Duration::days(1);
    let id = account(
        &w,
        "Depository",
        1000,
        1000,
        vec![
            current_anchor(anchor_date, 1000),
            txn(transaction_date, 200),
            opening_anchor(opening, 1000),
        ],
        vec![],
    )
    .await;
    let calculated = calculate_reverse(&w, id, anchor_date, HoldingsSource::Table)
        .await
        .unwrap();

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(opening, 1000, 1000, 1000, 1000, 0, 1000, 0),
            flat(day_after, 1200, 1200, 1000, 1000, 0, 1200, 0).adj(200, 0),
            flat(transaction_date, 1000, 1000, 1200, 1200, 0, 1000, 0).cash_flows(0, 200),
            flat(anchor_date, 1000, 1000, 1000, 1000, 0, 1000, 0),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn opening_boundary_adjustment_uses_liability_flow_direction() {
    let w = world().await;
    let opening = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let boundary = opening + chrono::Duration::days(1);
    let anchor_date = boundary + chrono::Duration::days(1);
    let id = account(
        &w,
        "CreditCard",
        500,
        500,
        vec![
            current_anchor(anchor_date, 500),
            txn(boundary, 100),
            opening_anchor(opening, 1000),
        ],
        vec![],
    )
    .await;
    let calculated = calculate_reverse(&w, id, anchor_date, HoldingsSource::Table)
        .await
        .unwrap();

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(opening, 1000, 1000, 1000, 1000, 0, 1000, 0),
            flat(boundary, 500, 500, 1000, 1000, 0, 500, 0)
                .cash_flows(0, 100)
                .adj(-600, 0),
            flat(anchor_date, 500, 500, 500, 500, 0, 500, 0),
        ],
        &w.classification(id).await,
    );
}

// Reconciliations are waypoints in a reverse sync: history follows the reported values even
// when the transaction history is incomplete.
#[tokio::test]
async fn reconciliation_valuations_act_as_waypoints_that_reset_balance_for_reverse_syncs() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        20000,
        20000,
        vec![
            current_anchor(today(), 20000),
            reconciliation(days_ago(2), 17000), // waypoint
            opening_anchor(days_ago(4), 15000),
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(1), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(2), 17000, 17000, 17000, 17000, 0, 17000, 0),
            // The opening boundary adjustment explains the gap from the opening anchor to the waypoint.
            flat(days_ago(3), 17000, 17000, 15000, 15000, 0, 17000, 0).adj(2000, 0),
            flat(days_ago(4), 15000, 15000, 15000, 15000, 0, 15000, 0),
        ],
        &w.classification(id).await,
    );
}

// After several daily syncs a chain of waypoints accumulates; each must reset the balance
// independently, with no leakage between them or toward the opening anchor.
#[tokio::test]
async fn multiple_consecutive_reconciliation_waypoints_thread_through_independently() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        25000,
        25000,
        vec![
            current_anchor(today(), 25000),
            reconciliation(days_ago(1), 23000),
            reconciliation(days_ago(2), 24500),
            reconciliation(days_ago(3), 21000),
            reconciliation(days_ago(4), 22000),
            txn(days_ago(5), 500),  // expense in the gap
            txn(days_ago(6), -300), // income in the gap
            opening_anchor(days_ago(7), 18000),
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 25000, 25000, 25000, 25000, 0, 25000, 0),
            flat(days_ago(1), 23000, 23000, 23000, 23000, 0, 23000, 0),
            flat(days_ago(2), 24500, 24500, 24500, 24500, 0, 24500, 0),
            flat(days_ago(3), 21000, 21000, 21000, 21000, 0, 21000, 0),
            flat(days_ago(4), 22000, 22000, 22000, 22000, 0, 22000, 0),
            flat(days_ago(5), 22000, 22000, 22500, 22500, 0, 22000, 0).cash_flows(0, 500),
            flat(days_ago(6), 22500, 22500, 18000, 18000, 0, 22500, 0)
                .cash_flows(300, 0)
                .adj(4200, 0),
            flat(days_ago(7), 18000, 18000, 18000, 18000, 0, 18000, 0),
        ],
        &w.classification(id).await,
    );
}

// The current anchor must not be mistaken for a reconciliation waypoint, or same-day flows
// would be ignored.
#[tokio::test]
async fn same_day_flows_are_not_ignored_when_processing_current_anchor_valuation() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        20000,
        20000,
        vec![
            current_anchor(today(), 20000),
            txn(today(), -500),
            reconciliation(days_ago(2), 18000),
            opening_anchor(days_ago(4), 15000),
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            // $500 came in today, so the day starts at 19500 to end at 20000.
            flat(today(), 20000, 20000, 19500, 19500, 0, 20000, 0).cash_flows(500, 0),
            flat(days_ago(1), 19500, 19500, 19500, 19500, 0, 19500, 0),
            flat(days_ago(2), 18000, 18000, 18000, 18000, 0, 18000, 0),
            flat(days_ago(3), 18000, 18000, 15000, 15000, 0, 18000, 0).adj(3000, 0),
            flat(days_ago(4), 15000, 15000, 15000, 15000, 0, 15000, 0),
        ],
        &w.classification(id).await,
    );
}

// Regression for #2007: a waypoint on a day that also has a transaction. The waypoint is an
// end-of-day balance, so the day's flow derives the start and is not added on top of it.
#[tokio::test]
async fn reconciliation_waypoint_with_a_same_day_transaction_is_not_double_counted() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        20000,
        20000,
        vec![
            current_anchor(today(), 20000),
            reconciliation(days_ago(2), 17000),
            txn(days_ago(2), -2000),
            opening_anchor(days_ago(4), 15000),
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(1), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(2), 17000, 17000, 15000, 15000, 0, 17000, 0).cash_flows(2000, 0),
            flat(days_ago(3), 15000, 15000, 15000, 15000, 0, 15000, 0),
            flat(days_ago(4), 15000, 15000, 15000, 15000, 0, 15000, 0),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn anchors_on_investment_accounts_calculate_cash_balance_dynamically_based_on_holdings_value()
{
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        20000,
        10000,
        vec![
            current_anchor(today(), 20000),
            opening_anchor(days_ago(1), 15000),
        ],
        vec![
            holding(today(), "AAPL", 100, 100, 10000),
            holding(days_ago(1), "AAPL", 100, 100, 10000),
        ],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            // The opening boundary adjustment explains the gap to the current provider anchor.
            flat(today(), 20000, 10000, 15000, 5000, 10000, 10000, 10000)
                .unchecked_flows()
                .adj(5000, 0),
            flat(days_ago(1), 15000, 5000, 15000, 5000, 10000, 5000, 10000).unchecked_flows(),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn transactions_on_depository_accounts_affect_cash_balance() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        20000,
        20000,
        vec![
            current_anchor(today(), 20000),
            txn(days_ago(2), 100),  // expense
            txn(days_ago(4), -500), // income
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(1), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(2), 20000, 20000, 20100, 20100, 0, 20000, 0).cash_flows(0, 100),
            flat(days_ago(3), 20100, 20100, 20100, 20100, 0, 20100, 0),
            flat(days_ago(4), 20100, 20100, 19600, 19600, 0, 20100, 0).cash_flows(500, 0),
            flat(days_ago(5), 19600, 19600, 19600, 19600, 0, 19600, 0),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn transactions_on_credit_card_accounts_affect_cash_balance_inversely() {
    let w = world().await;
    let id = account(
        &w,
        "CreditCard",
        2000,
        2000,
        vec![
            current_anchor(today(), 2000),
            txn(days_ago(2), 100),  // expense (raises the debt)
            txn(days_ago(4), -500), // payment (lowers the debt)
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 2000, 2000, 2000, 2000, 0, 2000, 0),
            flat(days_ago(1), 2000, 2000, 2000, 2000, 0, 2000, 0),
            flat(days_ago(2), 2000, 2000, 1900, 1900, 0, 2000, 0).cash_flows(0, 100),
            flat(days_ago(3), 1900, 1900, 1900, 1900, 0, 1900, 0),
            flat(days_ago(4), 1900, 1900, 2400, 2400, 0, 1900, 0).cash_flows(500, 0),
            flat(days_ago(5), 2400, 2400, 2400, 2400, 0, 2400, 0),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn loan_payment_transactions_affect_non_cash_balance() {
    let w = world().await;
    let id = account(
        &w,
        "Loan",
        198000,
        0,
        vec![current_anchor(today(), 198000), txn(days_ago(1), -2000)],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 198000, 0, 198000, 0, 198000, 0, 198000),
            flat(days_ago(1), 198000, 0, 200000, 0, 200000, 0, 198000)
                .non_cash_flows(2000, 0)
                .cash_flows(0, 0),
            flat(days_ago(2), 200000, 0, 200000, 0, 200000, 0, 200000),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn non_cash_accounts_can_only_use_valuations_and_transactions_will_be_recorded_but_ignored_for_balance_calculation()
 {
    for accountable in ["Property", "Vehicle", "OtherAsset", "OtherLiability"] {
        let w = world().await;
        let id = account(
            &w,
            accountable,
            1000,
            0,
            vec![current_anchor(today(), 1000), txn(days_ago(1), -100)],
            vec![],
        )
        .await;

        let calculated = reverse(&w, id).await;

        assert_calculated_ledger_balances(
            &calculated.balances,
            &[
                flat(today(), 1000, 0, 1000, 0, 1000, 0, 1000),
                flat(days_ago(1), 1000, 0, 1000, 0, 1000, 0, 1000),
                flat(days_ago(2), 1000, 0, 1000, 0, 1000, 0, 1000),
            ],
            &w.classification(id).await,
        );
    }
}

// Past trades never change the current balance; they only move cash in the history.
#[tokio::test]
async fn holdings_and_trades_sync() {
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        20000,
        19000,
        vec![
            current_anchor(today(), 20000),
            trade(days_ago(1), "AAPL", 10, 100),
        ],
        vec![
            holding(today(), "AAPL", 10, 100, 1000),
            holding(days_ago(1), "AAPL", 10, 100, 1000),
        ],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 19000, 20000, 19000, 1000, 19000, 1000).unchecked_flows(),
            flat(days_ago(1), 20000, 19000, 20000, 20000, 0, 19000, 1000)
                .cash_flows(0, 1000)
                .non_cash_flows(1000, 0)
                .market(0),
            flat(days_ago(2), 20000, 20000, 20000, 20000, 0, 20000, 0).unchecked_flows(),
        ],
        &w.classification(id).await,
    );
}

// Providers give today's holdings but only about two years of trades, so a holding can lack history.
#[tokio::test]
async fn properly_calculates_balances_when_a_holding_has_no_trade_history() {
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        20000,
        19000,
        vec![
            current_anchor(today(), 20000),
            trade(days_ago(1), "AAPL", 5, 100),
        ],
        vec![
            holding(today(), "AAPL", 5, 100, 500),
            holding(days_ago(1), "AAPL", 5, 100, 500),
            holding(today(), "MSFT", 5, 100, 500),
            holding(days_ago(1), "MSFT", 5, 100, 500),
            holding(days_ago(2), "MSFT", 5, 100, 500),
        ],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 19000, 20000, 19000, 1000, 19000, 1000).unchecked_flows(),
            flat(days_ago(1), 20000, 19000, 20000, 19500, 500, 19000, 1000)
                .cash_flows(0, 500)
                .non_cash_flows(500, 0),
            flat(days_ago(2), 20000, 19500, 19500, 19500, 0, 19500, 500).unchecked_flows(),
        ],
        &w.classification(id).await,
    );
}

#[tokio::test]
async fn uses_provider_reported_holdings_and_cash_value_on_current_day() {
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        20000,
        19000,
        vec![
            current_anchor(today(), 20000),
            opening_anchor(days_ago(2), 15000),
        ],
        vec![
            holding(today(), "AAPL", 10, 100, 1000),
            holding(days_ago(1), "AAPL", 10, 100, 1000),
            holding(days_ago(2), "AAPL", 10, 100, 1000),
        ],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 19000, 20000, 19000, 1000, 19000, 1000).unchecked_flows(),
            flat(days_ago(1), 20000, 19000, 15000, 14000, 1000, 19000, 1000)
                .unchecked_flows()
                .adj(5000, 0),
            flat(days_ago(2), 15000, 14000, 15000, 14000, 1000, 14000, 1000).unchecked_flows(),
        ],
        &w.classification(id).await,
    );
}

// A waypoint dated before the opening anchor is still materialized: the loop is bounded on
// min(opening anchor, oldest entry) and the waypoint resets the balance on its own date.
#[tokio::test]
async fn materializes_reconciliation_waypoints_dated_before_the_opening_anchor() {
    let w = world().await;
    let id = account(
        &w,
        "Depository",
        20000,
        20000,
        vec![
            current_anchor(today(), 20000),
            opening_anchor(days_ago(2), 15000),
            reconciliation(days_ago(4), 9000),
        ],
        vec![],
    )
    .await;

    let calculated = reverse(&w, id).await;

    assert_eq!(
        calculated.balances.iter().map(|b| b.date).min().unwrap(),
        days_ago(4)
    );
    assert_calculated_ledger_balances(
        &calculated.balances,
        &[
            flat(today(), 20000, 20000, 20000, 20000, 0, 20000, 0),
            flat(days_ago(1), 20000, 20000, 15000, 15000, 0, 20000, 0).adj(5000, 0),
            flat(days_ago(2), 15000, 15000, 15000, 15000, 0, 15000, 0),
            flat(days_ago(3), 15000, 15000, 15000, 15000, 0, 15000, 0),
            flat(days_ago(4), 9000, 9000, 9000, 9000, 0, 9000, 0),
        ],
        &w.classification(id).await,
    );
}

// holdings valued at 1:1

async fn parity_of_reverse(
    w: &World,
    account: Uuid,
) -> std::collections::BTreeMap<NaiveDate, bool> {
    reverse(w, account)
        .await
        .balances
        .iter()
        .map(|b| (b.date, b.holdings_valued_at_parity))
        .collect()
}

fn eur_today() -> HoldingSpec {
    HoldingSpec {
        currency: Some("EUR"),
        ..holding(today(), "EURC", 1, 100, 100)
    }
}

#[tokio::test]
async fn cash_derived_from_a_1_1_current_anchor_stays_marked_until_a_reconciliation_resets_it() {
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        1000,
        900,
        vec![
            current_anchor(today(), 1000),
            reconciliation(days_ago(2), 1000),
        ],
        vec![eur_today()],
    )
    .await;

    let parity = parity_of_reverse(&w, id).await;

    assert_eq!(Some(&true), parity.get(&today()));
    assert_eq!(Some(&true), parity.get(&days_ago(1)));
    assert_eq!(Some(&false), parity.get(&days_ago(2)));
}

#[tokio::test]
async fn the_opening_boundary_day_keeps_the_mark_of_the_cash_carried_back_to_it() {
    let w = world().await;
    let id = account(
        &w,
        "Investment",
        1000,
        900,
        vec![
            current_anchor(today(), 1000),
            opening_anchor(days_ago(2), 1000),
        ],
        vec![eur_today()],
    )
    .await;

    let parity = parity_of_reverse(&w, id).await;

    assert_eq!(Some(&true), parity.get(&days_ago(1)));
    assert_eq!(Some(&false), parity.get(&days_ago(2)));
}
