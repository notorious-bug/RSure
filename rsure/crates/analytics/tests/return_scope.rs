//! Port of Sure's `test/models/portfolio/return_scope_test.rb`. The Rust scope has one path (the
//! batch one), so a test that compares the instance with `resolve_all` checks that a single-account
//! `load` and a set agree.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;
#[path = "support/portfolio_flow.rs"]
mod portfolio_flow;
#[path = "support/returns.rs"]
mod returns;

use std::collections::BTreeMap;

use analytics::portfolio::return_scope::{ReturnKind, ReturnScope};
use chrono::{Duration, NaiveDate};
use kernel::period::Period;
use returns::Day;
use support::*;
use uuid::Uuid;

fn day_one() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 2).unwrap()
}

fn day_two() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 3).unwrap()
}

fn period() -> Period {
    Period::custom(day_one(), day_two()).unwrap()
}

struct Fixture {
    w: World,
    account: Uuid,
}

async fn fixture() -> Fixture {
    let w = world().await;
    let account = w.portfolio_account("USD", 0, 0).await;
    Fixture { w, account }
}

async fn load(
    w: &World,
    account: Uuid,
    period: &Period,
    cut_off: Option<NaiveDate>,
) -> ReturnScope {
    ReturnScope::load(w, account, period, cut_off, today())
        .await
        .unwrap()
}

async fn batch(
    w: &World,
    accounts: &[Uuid],
    period: &Period,
) -> std::collections::HashMap<Uuid, ReturnScope> {
    ReturnScope::resolve_all(w, accounts, period, &BTreeMap::new(), today())
        .await
        .unwrap()
}

/// Two flat balance days.
async fn flat_days(w: &World, account: Uuid) {
    w.lay_balance(account, day_one(), Day::new("1000", "1000"))
        .await;
    w.lay_balance(account, day_two(), Day::new("1000", "1000"))
        .await;
}

#[tokio::test]
async fn an_account_with_one_balance_day_is_insufficient() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;

    let scope = load(&f.w, f.account, &period(), None).await;

    assert!(scope.is_insufficient());
    assert!(!scope.supports_time_weighted_return());
    assert!(!scope.supports_money_weighted_return());
}

#[tokio::test]
async fn a_valuation_tracked_account_does_not_support_money_weighted_return() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1200").revaluation("200"),
    )
    .await;
    portfolio_flow::valuation_entry(&f.w, f.account, "1200").await;

    let scope = load(&f.w, f.account, &period(), None).await;

    assert!(scope.is_valuation_tracked());
    assert!(
        scope.supports_time_weighted_return(),
        "the value still changed, and that change is reportable"
    );
    assert!(!scope.supports_money_weighted_return());
    assert_eq!(scope.return_label_key(), "value_return");
}

#[tokio::test]
async fn an_account_with_trades_is_trade_tracked_and_supports_both_methods() {
    let f = fixture().await;
    flat_days(&f.w, f.account).await;
    let security = f.w.security().await;
    f.w.buy_for(f.account, day_two(), security, "2", "100")
        .await;

    let scope = load(&f.w, f.account, &period(), None).await;

    assert!(scope.is_trade_tracked());
    assert!(scope.supports_time_weighted_return());
    assert!(scope.supports_money_weighted_return());
    assert_eq!(scope.return_label_key(), "time_weighted_return");
}

#[tokio::test]
async fn an_account_whose_only_trades_are_dividends_interest_or_fees_is_valuation_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").revaluation("100"),
    )
    .await;
    let security = f.w.security().await;
    f.w.income_trade_for(f.account, day_two(), "10", "Dividend", security)
        .await;
    f.w.income_trade_for(f.account, day_two(), "5", "Interest", security)
        .await;
    let fee =
        f.w.income_trade_for(f.account, day_two(), "2", "Fee", security)
            .await;
    f.w.set_entry_amount(fee, "2").await;

    let direct = load(&f.w, f.account, &period(), None).await;
    let set = batch(&f.w, &[f.account], &period()).await;
    assert!(
        direct.is_valuation_tracked(),
        "a zero-quantity trade records no position"
    );
    assert!(set[&f.account].is_valuation_tracked());
    assert!(!direct.supports_money_weighted_return());

    f.w.buy_for(f.account, day_two(), security, "1", "10").await;
    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_trade_tracked()
    );
    assert!(batch(&f.w, &[f.account], &period()).await[&f.account].is_trade_tracked());
}

#[tokio::test]
async fn an_account_whose_only_flow_is_a_cash_only_contribution_trade_is_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1500").cash_flow("500"),
    )
    .await;
    let security = f.w.security().await;
    f.w.income_trade_for(f.account, day_two(), "500", "Contribution", security)
        .await;

    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_trade_tracked()
    );
}

#[tokio::test]
async fn an_account_whose_only_flow_is_a_cash_only_withdrawal_trade_is_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "500").cash_flow("-500"),
    )
    .await;
    let security = f.w.security().await;
    f.w.income_trade_for(f.account, day_two(), "-500", "Withdrawal", security)
        .await;

    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_trade_tracked()
    );
}

#[tokio::test]
async fn a_cashless_contribution_trade_or_an_other_trade_does_not_make_an_account_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").revaluation("100"),
    )
    .await;
    let security = f.w.security().await;
    f.w.income_trade_for(f.account, day_two(), "0", "Contribution", security)
        .await;
    f.w.income_trade_for(f.account, day_two(), "50", "Other", security)
        .await;

    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_valuation_tracked()
    );
    assert!(batch(&f.w, &[f.account], &period()).await[&f.account].is_valuation_tracked());
}

#[tokio::test]
async fn an_account_whose_only_records_are_external_transfers_is_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1500").cash_flow("500"),
    )
    .await;
    f.w.deposit(f.account, day_two(), "500").await;

    let scope = load(&f.w, f.account, &period(), None).await;

    assert!(
        scope.is_trade_tracked(),
        "a known deposit is enough to know the flows"
    );
    assert!(scope.supports_money_weighted_return());
}

#[tokio::test]
async fn balances_with_no_explanation_at_all_are_treated_as_valuation_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").market_flow("100"),
    )
    .await;

    let scope = load(&f.w, f.account, &period(), None).await;

    assert!(scope.is_valuation_tracked());
    assert!(!scope.supports_money_weighted_return());
}

#[tokio::test]
async fn an_excluded_trade_does_not_make_an_account_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").market_flow("100"),
    )
    .await;
    let security = f.w.security().await;
    let trade = f.w.buy_for(f.account, day_two(), security, "1", "10").await;
    f.w.set_entry_excluded_to(trade, true).await;

    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_valuation_tracked()
    );
}

#[tokio::test]
async fn a_transfer_before_the_period_still_marks_the_account_trade_tracked() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").market_flow("100"),
    )
    .await;
    f.w.deposit(f.account, day_one() - Duration::days(10), "1000")
        .await;

    assert!(
        load(&f.w, f.account, &period(), None)
            .await
            .is_trade_tracked()
    );
}

#[tokio::test]
async fn resolve_all_agrees_with_a_directly_built_scope_on_every_kind() {
    let f = fixture().await;
    let insufficient = f.account;
    f.w.lay_balance(insufficient, day_one(), Day::new("1000", "1000"))
        .await;

    let trade_tracked = f.w.portfolio_account("USD", 0, 0).await;
    flat_days(&f.w, trade_tracked).await;
    let security = f.w.security().await;
    f.w.buy_for(trade_tracked, day_two(), security, "2", "100")
        .await;

    let valuation_tracked = f.w.portfolio_account("USD", 0, 0).await;
    f.w.lay_balance(valuation_tracked, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        valuation_tracked,
        day_two(),
        Day::new("1000", "1100").market_flow("100"),
    )
    .await;

    let accounts = [insufficient, trade_tracked, valuation_tracked];
    let resolved = batch(&f.w, &accounts, &period()).await;

    let mut kinds: Vec<_> = resolved.values().map(ReturnScope::kind).collect();
    kinds.sort_by_key(|kind| format!("{kind:?}"));
    let mut all = [
        ReturnKind::TradeTracked,
        ReturnKind::ValuationTracked,
        ReturnKind::Insufficient,
    ];
    all.sort_by_key(|kind| format!("{kind:?}"));
    assert_eq!(kinds, all, "the three accounts cover all three kinds");

    for account in accounts {
        let direct = load(&f.w, account, &period(), None).await;
        assert_eq!(direct, resolved[&account]);
    }
}

#[tokio::test]
async fn resolve_all_reads_transfer_history_as_the_instance_does() {
    let f = fixture().await;
    let earlier = f.w.portfolio_account("USD", 0, 0).await;
    flat_days(&f.w, earlier).await;
    f.w.deposit(earlier, day_one() - Duration::days(10), "1000")
        .await;

    let excluded = f.w.portfolio_account("USD", 0, 0).await;
    flat_days(&f.w, excluded).await;
    let deposit = f.w.deposit(excluded, day_one(), "1000").await;
    f.w.set_entry_excluded_to(deposit, true).await;

    let resolved = batch(&f.w, &[earlier, excluded], &period()).await;

    assert!(
        resolved[&earlier].is_trade_tracked(),
        "a transfer before the period is still known"
    );
    assert!(
        resolved[&excluded].is_valuation_tracked(),
        "an excluded transfer records nothing"
    );
}

#[tokio::test]
async fn a_transfer_to_a_sibling_account_in_the_same_set_is_still_external_to_its_own_account() {
    let f = fixture().await;
    let sibling = f.w.portfolio_account("USD", 0, 0).await;
    flat_days(&f.w, f.account).await;
    flat_days(&f.w, sibling).await;
    let transfer = f.w.linked_transfer(f.account, sibling, "500", None).await;
    f.w.set_entry_date(transfer.outflow_entry, day_two()).await;
    f.w.set_entry_date(transfer.inflow_entry, day_two()).await;

    let resolved = batch(&f.w, &[f.account, sibling], &period()).await;

    assert!(
        resolved[&f.account].is_trade_tracked(),
        "the flow crossed its own boundary"
    );
    assert!(resolved[&sibling].is_trade_tracked());
}

#[tokio::test]
async fn an_account_with_no_balance_rows_in_the_period_resolves_to_zero_rather_than_going_missing()
{
    let f = fixture().await;
    let empty = f.w.portfolio_account("USD", 0, 0).await;

    let resolved = batch(&f.w, &[empty], &period()).await;

    assert_eq!(resolved.keys().copied().collect::<Vec<_>>(), vec![empty]);
    assert_eq!(resolved[&empty].balance_days(), 0);
    assert!(resolved[&empty].is_insufficient());
}

#[tokio::test]
async fn balance_days_do_not_count_rows_in_another_currency() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, start_cash_balance, \
           start_non_cash_balance, created_at, updated_at) \
         VALUES ($1, $2, 'EUR', 900, 900, 900, 0, now(), now())",
    )
    .bind(f.account)
    .bind(day_two())
    .execute(&*f.w.db)
    .await
    .unwrap();

    let resolved = batch(&f.w, &[f.account], &period()).await;

    assert_eq!(
        resolved[&f.account].balance_days(),
        1,
        "only the account's own currency counts"
    );
}

#[tokio::test]
async fn a_cut_off_that_leaves_one_balance_day_in_the_window_is_insufficient() {
    let f = fixture().await;
    f.w.lay_balance(f.account, day_one(), Day::new("1000", "1000"))
        .await;
    f.w.lay_balance(
        f.account,
        day_two(),
        Day::new("1000", "1100").market_flow("100"),
    )
    .await;

    let uncut = load(&f.w, f.account, &period(), None).await;
    let cut = load(&f.w, f.account, &period(), Some(day_one())).await;

    assert_eq!(uncut.balance_days(), 2);
    assert_eq!(cut.balance_days(), 1);
    assert!(cut.is_insufficient());
}

#[tokio::test]
async fn resolve_all_counts_balance_days_only_up_to_each_accounts_own_cut_off() {
    let f = fixture().await;
    let uncut = f.w.portfolio_account("USD", 0, 0).await;
    let nil_cut = f.w.portfolio_account("USD", 0, 0).await;
    for account in [f.account, uncut, nil_cut] {
        flat_days(&f.w, account).await;
    }

    let cutoffs = BTreeMap::from([(f.account, day_one())]);
    let resolved = ReturnScope::resolve_all(
        &f.w,
        &[f.account, uncut, nil_cut],
        &period(),
        &cutoffs,
        today(),
    )
    .await
    .unwrap();

    assert_eq!(resolved[&f.account].balance_days(), 1);
    assert!(resolved[&f.account].is_insufficient());
    assert_eq!(
        resolved[&uncut].balance_days(),
        2,
        "no cut-off keeps every row"
    );
    assert_eq!(resolved[&nil_cut].balance_days(), 2);
}

#[tokio::test]
async fn resolve_all_over_no_accounts_asks_nothing() {
    let f = fixture().await;
    assert!(batch(&f.w, &[], &period()).await.is_empty());
}

/// Two flat days and a period that runs one day further.
async fn two_days_before_the_cut_off(w: &World, account: Uuid) -> Period {
    flat_days(w, account).await;
    Period::custom(day_one(), day_two() + Duration::days(1)).unwrap()
}

async fn assert_kind(
    w: &World,
    account: Uuid,
    period: &Period,
    cut_off: Option<NaiveDate>,
    today: NaiveDate,
    expected: ReturnKind,
    message: &str,
) {
    let scope = ReturnScope::load(w, account, period, cut_off, today)
        .await
        .unwrap();
    assert_eq!(
        scope.balance_days(),
        2,
        "the cut-off must leave two balance days"
    );
    assert_eq!(scope.kind(), expected, "{message}");
}

#[tokio::test]
async fn a_trade_after_the_cut_off_does_not_make_the_account_trade_tracked() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    let security = f.w.security().await;
    f.w.buy_for(
        f.account,
        day_two() + Duration::days(1),
        security,
        "2",
        "100",
    )
    .await;

    assert_kind(
        &f.w,
        f.account,
        &period,
        None,
        today(),
        ReturnKind::TradeTracked,
        "no cut-off",
    )
    .await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        Some(day_two()),
        today(),
        ReturnKind::ValuationTracked,
        "after the cut-off",
    )
    .await;
}

#[tokio::test]
async fn an_external_transfer_after_the_cut_off_does_not_make_the_account_trade_tracked() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    f.w.deposit(f.account, day_two() + Duration::days(1), "500")
        .await;

    assert_kind(
        &f.w,
        f.account,
        &period,
        None,
        today(),
        ReturnKind::TradeTracked,
        "no cut-off",
    )
    .await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        Some(day_two()),
        today(),
        ReturnKind::ValuationTracked,
        "after the cut-off",
    )
    .await;
}

#[tokio::test]
async fn a_trade_or_deposit_dated_after_today_does_not_make_the_account_trade_tracked() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    let security = f.w.security().await;
    f.w.buy_for(
        f.account,
        day_two() + Duration::days(1),
        security,
        "2",
        "100",
    )
    .await;

    assert_kind(
        &f.w,
        f.account,
        &period,
        None,
        day_two(),
        ReturnKind::ValuationTracked,
        "scheduled after today",
    )
    .await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        None,
        today(),
        ReturnKind::TradeTracked,
        "its day has come",
    )
    .await;

    let deposited = f.w.portfolio_account("USD", 0, 0).await;
    two_days_before_the_cut_off(&f.w, deposited).await;
    f.w.deposit(deposited, day_two() + Duration::days(1), "500")
        .await;
    assert_kind(
        &f.w,
        deposited,
        &period,
        None,
        day_two(),
        ReturnKind::ValuationTracked,
        "deposit scheduled after today",
    )
    .await;
    assert_kind(
        &f.w,
        deposited,
        &period,
        None,
        today(),
        ReturnKind::TradeTracked,
        "deposit's day has come",
    )
    .await;
}

#[tokio::test]
async fn a_valuation_entry_never_decides_the_kind() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    portfolio_flow::valuation_entry(&f.w, f.account, "1000").await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        None,
        today(),
        ReturnKind::ValuationTracked,
        "a valuation is no flow",
    )
    .await;

    let traded = f.w.portfolio_account("USD", 0, 0).await;
    two_days_before_the_cut_off(&f.w, traded).await;
    portfolio_flow::valuation_entry(&f.w, traded, "1000").await;
    assert_kind(
        &f.w,
        traded,
        &period,
        None,
        today(),
        ReturnKind::ValuationTracked,
        "the valuation alone",
    )
    .await;
    let security = f.w.security().await;
    f.w.buy_for(traded, day_two(), security, "2", "100").await;
    assert_kind(
        &f.w,
        traded,
        &period,
        None,
        today(),
        ReturnKind::TradeTracked,
        "the trade beside it",
    )
    .await;
}

#[tokio::test]
async fn activity_on_or_before_the_cut_off_still_counts() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    let security = f.w.security().await;
    f.w.buy_for(f.account, day_two(), security, "2", "100")
        .await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        Some(day_two()),
        today(),
        ReturnKind::TradeTracked,
        "on the cut-off day",
    )
    .await;

    let transfer_only = f.w.portfolio_account("USD", 0, 0).await;
    two_days_before_the_cut_off(&f.w, transfer_only).await;
    f.w.deposit(transfer_only, day_one(), "500").await;
    assert_kind(
        &f.w,
        transfer_only,
        &period,
        Some(day_two()),
        today(),
        ReturnKind::TradeTracked,
        "before the cut-off",
    )
    .await;
}

#[tokio::test]
async fn a_cut_off_after_the_period_does_not_read_history_past_the_period_end() {
    let f = fixture().await;
    let period = two_days_before_the_cut_off(&f.w, f.account).await;
    let late = day_two() + Duration::days(6);
    let security = f.w.security().await;
    f.w.buy_for(f.account, late, security, "2", "100").await;
    assert_kind(
        &f.w,
        f.account,
        &period,
        Some(late + Duration::days(4)),
        today(),
        ReturnKind::ValuationTracked,
        "the trade is after the period",
    )
    .await;

    let deposited = f.w.portfolio_account("USD", 0, 0).await;
    two_days_before_the_cut_off(&f.w, deposited).await;
    f.w.deposit(deposited, late, "500").await;
    assert_kind(
        &f.w,
        deposited,
        &period,
        Some(late + Duration::days(4)),
        today(),
        ReturnKind::ValuationTracked,
        "the deposit is after the period",
    )
    .await;
}

#[tokio::test]
#[should_panic(expected = "finer than the 4 decimal places")]
async fn the_balance_builder_refuses_an_amount_finer_than_balances_store() {
    let f = fixture().await;
    f.w.lay_balance(
        f.account,
        day_one(),
        Day::new("0.00005", "0.0001").cash_flow("0.00005"),
    )
    .await;
}
