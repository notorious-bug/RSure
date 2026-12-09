//! Port of the transfer-leg tests of `test/models/investment_statement_test.rb`: how linked and
//! confirmed transfers, and legs whose signs or labels change, count in the totals.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

use chrono::NaiveDate;
use investment::*;
use kernel::money::Money;
use portfolio_data::TradeSpec;
use support::*;

fn start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()
}

fn money(amount: &str) -> Money {
    Money::new(dec(amount), "USD")
}

/// One transfer written as an import or an older row writes it: two standard legs with the given
/// label, the outflow in `out_account` and the inflow (the negated amount) in `in_account`, linked
/// and confirmed.
async fn link(
    w: &World,
    out_account: uuid::Uuid,
    in_account: uuid::Uuid,
    label: Option<&'static str>,
    amount: &str,
) {
    let out_leg = Labelled::new(out_account, label, amount, start())
        .write(w)
        .await;
    let in_leg = Labelled::new(in_account, label, &format!("-{amount}"), start())
        .write(w)
        .await;
    let out_tx = w.transaction_of(out_leg).await;
    let in_tx = w.transaction_of(in_leg).await;
    w.transfer_row(in_tx, out_tx, "confirmed").await;
}

// A link written without Transfer::Creator or confirm (an import, an older row) can leave both legs
// standard and unlabelled. Between two accounts on the card such a pair counts on neither side; from a
// bank account outside it, the investment leg is still a contribution.
#[tokio::test]
async fn a_confirmed_transfer_with_unlabelled_standard_legs_counts_only_when_its_other_leg_is_off_the_card()
 {
    let w = world().await;
    let from = investment_account(&w, "1000", "0", "USD").await;
    let to = investment_account(&w, "1000", "0", "USD").await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;

    link(&w, from, to, None, "40").await;
    link(&w, from, to, Some("Other"), "41").await;

    let totals = statement(&w).await.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));

    link(&w, checking, to, None, "300").await;

    let totals = statement(&w).await.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("300"));
    assert_eq!(totals.withdrawals, money("0"));
}

// A security moved in from another account is internal to a scope holding both legs. Two opposite
// legs in two other accounts still make one counterpart: the moved-in leg is read once.
//
// Withdrawals is not asserted: Sure's test reads 0 there although ten shares left the scope net. The
// classifier asks whether an opposite leg exists, not how many legs pair up, so the second source leg
// is internal too. That is a known limit of the classifier, not the intended answer.
#[tokio::test]
async fn a_security_transfer_with_two_opposite_legs_in_scope_is_read_once() {
    let w = world().await;
    let target = investment_account(&w, "1000", "0", "USD").await;
    let source_a = investment_account(&w, "1000", "0", "USD").await;
    let source_b = investment_account(&w, "1000", "0", "USD").await;
    let security = w.security().await;
    let date = start();

    for (account, qty) in [(target, "10"), (source_a, "-10"), (source_b, "-10")] {
        w.trade(
            TradeSpec::new(account, security, qty, "50")
                .label("Transfer")
                .date(date),
        )
        .await;
    }
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.buys, money("500"));
    assert_eq!(totals.sells, money("1000"));
    assert_eq!(totals.trades_count, 3);
}

// A leg whose amount later changes sign (a provider re-sync writes it again) can become another
// transfer's leg on the other side. The leg is still one withdrawal.
#[tokio::test]
async fn a_transaction_that_became_another_transfers_leg_after_a_sign_change_counts_once() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    let savings = w.account("Savings", "Depository", "USD", 5000).await;

    let linked = w.linked_transfer(checking, account, "100", None).await;
    w.set_entry_amount(linked.inflow_entry, "100").await;
    let savings_leg = Labelled::new(savings, None, "-100", start())
        .kind("funds_movement")
        .write(&w)
        .await;
    let outflow_tx = w.transaction_of(linked.inflow_entry).await;
    let inflow_tx = w.transaction_of(savings_leg).await;
    w.transfer_row(inflow_tx, outflow_tx, "confirmed").await;

    let totals = statement(&w).await.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.withdrawals, money("100"));
    assert_eq!(totals.contributions, money("0"));
}

// A leg whose sign flips with no second transfer to take its place keeps its link: the sign only
// chooses between transfers, it never drops one.
#[tokio::test]
async fn a_transfer_between_two_investment_accounts_stays_internal_when_a_leg_changes_sign() {
    let w = world().await;
    let from = investment_account(&w, "1000", "0", "USD").await;
    let to = investment_account(&w, "1000", "0", "USD").await;
    let linked = w.linked_transfer(from, to, "200", None).await;

    w.set_entry_amount(linked.inflow_entry, "200").await;
    let totals = statement(&w).await.totals(&march_2026()).await.unwrap();
    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"), "one leg flipped");

    // A provider whose sign convention inverts both legs.
    w.set_entry_amount(linked.outflow_entry, "-200").await;
    let totals = statement(&w).await.totals(&march_2026()).await.unwrap();
    assert_eq!(totals.contributions, money("0"), "both legs flipped");
    assert_eq!(totals.withdrawals, money("0"), "both legs flipped");
}

// Only the settlement account is read as a current account. A credit card paid from a brokerage
// account still takes money out of it.
#[tokio::test]
async fn a_credit_card_payment_from_an_investment_account_is_a_withdrawal() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let card = w.account("Card", "CreditCard", "USD", 1000).await;
    w.linked_transfer(account, card, "250", None).await;
    let s = statement(&w).await;

    assert_eq!(
        s.totals(&march_2026()).await.unwrap().withdrawals,
        money("250")
    );
}

// A checking account that shares a connection with a brokerage account stays off the card: only a
// broker's cash account that settles its trades is read with the investment accounts. Sure's test also
// links the two accounts through a Plaid item; that connection is not written here, because the
// settlement lookup reads only Trade Republic rows and the outcome does not depend on it.
#[tokio::test]
async fn a_checking_account_on_the_same_connection_as_a_brokerage_account_stays_off_the_card() {
    let w = world().await;
    let brokerage = investment_account(&w, "1000", "0", "USD").await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    w.linked_transfer(checking, brokerage, "500", None).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("500"));
}
