//! Port of the contribution and withdrawal tests of `test/models/investment_statement_test.rb`: which
//! entries count as money in or out of the investment accounts, and how transfers change that.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

use chrono::NaiveDate;
use investment::*;
use kernel::money::Money;
use support::*;

fn start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()
}

fn money(amount: &str) -> Money {
    Money::new(dec(amount), "USD")
}

#[tokio::test]
async fn contributions_and_withdrawals_count_external_flows_and_buys_and_sells_count_trades() {
    // None of the non-trade entries below is income, so reading transactions for flows must not move
    // the income buckets, and the trades must not move the flow buckets: counting the 800 deposit and
    // the 1,000 buy it funded would count that money twice.
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    portfolio_trade(&w, account, "10", "100", start()).await;
    portfolio_trade(&w, account, "-2", "100", start()).await;
    Labelled::new(account, Some("Contribution"), "-300", start())
        .write(&w)
        .await;
    Labelled::new(account, Some("Withdrawal"), "50", start())
        .write(&w)
        .await;
    Labelled::new(account, None, "-200", start())
        .kind("investment_contribution")
        .write(&w)
        .await;
    w.linked_transfer(checking, account, "800", None).await;
    // Pending and excluded flows wait, as pending income does.
    Labelled::new(account, Some("Contribution"), "-70", start())
        .extra(serde_json::json!({ "plaid": { "pending": true } }))
        .write(&w)
        .await;
    Labelled::new(account, Some("Contribution"), "-90", start())
        .excluded()
        .write(&w)
        .await;
    // Outside the period.
    Labelled::new(
        account,
        Some("Contribution"),
        "-999",
        start().pred_opt().unwrap(),
    )
    .write(&w)
    .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("1300"));
    assert_eq!(totals.withdrawals, money("50"));
    assert_eq!(totals.buys, money("1000"), "only the buy is a buy");
    assert_eq!(totals.sells, money("200"), "only the sale is a sell");
    assert_eq!(totals.total_income(), money("0"));
    assert_eq!(totals.trades_count, 2);
}

#[tokio::test]
async fn contributions_convert_foreign_currency_flows_into_family_currency() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "EUR").await;
    w.exchange_rate(start(), "EUR", "USD", "1.1").await;
    Labelled::new(account, Some("Contribution"), "-100", start())
        .write(&w)
        .await;
    let s = statement(&w).await;

    assert_eq!(
        s.totals(&march_2026()).await.unwrap().contributions,
        money("110")
    );
}

// A deposit follows the same rule as a trade (#3640): no rate at all leaves it out rather than
// counting it at 1.
#[tokio::test]
async fn a_contribution_in_a_currency_with_no_rate_at_all_is_left_out_not_counted_at_1() {
    let w = world().await;
    let usd_account = investment_account(&w, "500", "0", "USD").await;
    let krw_account = investment_account(&w, "500000", "0", "KRW").await;
    Labelled::new(usd_account, Some("Contribution"), "-100", start())
        .write(&w)
        .await;
    Labelled::new(krw_account, Some("Contribution"), "-500000", start())
        .write(&w)
        .await;
    Labelled::new(krw_account, Some("Withdrawal"), "200000", start())
        .write(&w)
        .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("100"));
    assert_eq!(totals.withdrawals, money("0"));
}

#[tokio::test]
async fn a_contribution_with_no_rate_on_its_day_uses_the_nearest_stored_rate() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "EUR").await;
    w.exchange_rate(
        start().checked_sub_days(chrono::Days::new(60)).unwrap(),
        "EUR",
        "USD",
        "1.2",
    )
    .await;
    Labelled::new(account, Some("Contribution"), "-100", start())
        .write(&w)
        .await;
    Labelled::new(account, Some("Withdrawal"), "50", start())
        .write(&w)
        .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("120"));
    assert_eq!(totals.withdrawals, money("60"));
}

#[tokio::test]
async fn a_deposit_and_the_buy_it_funds_count_once_as_a_contribution() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    // The deposit is the money added; the buy only turns part of it into shares.
    Labelled::new(account, Some("Contribution"), "-1000", start())
        .write(&w)
        .await;
    portfolio_trade(&w, account, "8", "100", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("1000"));
    assert_eq!(totals.withdrawals, money("0"));
    assert_eq!(totals.buys, money("800"));
}

#[tokio::test]
async fn a_buy_paid_for_with_cash_already_in_the_account_is_not_a_contribution() {
    let w = world().await;
    let account = investment_account(&w, "1000", "1000", "USD").await;
    portfolio_trade(&w, account, "5", "100", start()).await;
    // A rebalance: selling one position to buy another moves no money in or out.
    portfolio_trade(&w, account, "-2", "100", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));
    assert_eq!(totals.buys, money("500"));
    assert_eq!(totals.sells, money("200"));
    assert_eq!(totals.trades_count, 2);
}

#[tokio::test]
async fn a_withdrawal_counts_whether_labelled_or_a_transfer_to_an_account_outside_the_card() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    Labelled::new(account, Some("Withdrawal"), "150", start())
        .write(&w)
        .await;
    w.linked_transfer(account, checking, "250", None).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.withdrawals, money("400"));
    assert_eq!(totals.contributions, money("0"));
}

#[tokio::test]
async fn a_transfer_between_two_investment_accounts_on_the_card_is_neither_a_contribution_nor_a_withdrawal()
 {
    let w = world().await;
    let from = investment_account(&w, "1000", "0", "USD").await;
    let to = investment_account(&w, "1000", "0", "USD").await;
    w.linked_transfer(from, to, "600", None).await;
    // The same move booked by the broker on both sides, each leg labelled as if the money came from
    // outside; once linked and confirmed, the link wins.
    let out_leg = Labelled::new(from, Some("Withdrawal"), "40", start())
        .write(&w)
        .await;
    let in_leg = Labelled::new(to, Some("Contribution"), "-40", start())
        .write(&w)
        .await;
    let out_tx = w.transaction_of(out_leg).await;
    let in_tx = w.transaction_of(in_leg).await;
    w.transfer_row(in_tx, out_tx, "confirmed").await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));
}

// Auto-matching creates pending transfers, and an unconfirmed suggestion never moves reports. Until it
// is confirmed, each leg is what its label says.
#[tokio::test]
async fn an_unconfirmed_transfer_suggestion_does_not_change_contributions_or_withdrawals() {
    let w = world().await;
    let from = investment_account(&w, "1000", "0", "USD").await;
    let to = investment_account(&w, "1000", "0", "USD").await;
    let out_leg = Labelled::new(from, Some("Withdrawal"), "40", start())
        .write(&w)
        .await;
    let in_leg = Labelled::new(to, Some("Contribution"), "-40", start())
        .write(&w)
        .await;
    w.transfer_row(
        w.transaction_of(in_leg).await,
        w.transaction_of(out_leg).await,
        "pending",
    )
    .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("40"));
    assert_eq!(totals.withdrawals, money("40"));
}

// The totals depend on transfers, and linking or unlinking two existing transactions does not always
// write to their entries. Sure's test checks a cache is refreshed; RSure keeps no totals cache, so
// each step reads the tables again.
#[tokio::test]
async fn creating_confirming_and_removing_a_transfer_each_changes_the_totals() {
    let w = world().await;
    let from = investment_account(&w, "1000", "0", "USD").await;
    let to = investment_account(&w, "1000", "0", "USD").await;
    let out_leg = Labelled::new(from, Some("Withdrawal"), "40", start())
        .write(&w)
        .await;
    let in_leg = Labelled::new(to, Some("Contribution"), "-40", start())
        .write(&w)
        .await;
    let out_tx = w.transaction_of(out_leg).await;
    let in_tx = w.transaction_of(in_leg).await;
    let contributions = || async {
        statement(&w)
            .await
            .totals(&march_2026())
            .await
            .unwrap()
            .contributions
    };

    assert_eq!(contributions().await, money("40"));

    let transfer = w.transfer_row(in_tx, out_tx, "confirmed").await;
    assert_eq!(contributions().await, money("0"), "after a confirmed link");

    sqlx::query("DELETE FROM transfers WHERE id = $1")
        .bind(transfer)
        .execute(&*w)
        .await
        .unwrap();
    assert_eq!(
        contributions().await,
        money("40"),
        "after the link is removed"
    );

    let suggestion = w.transfer_row(in_tx, out_tx, "pending").await;
    assert_eq!(
        contributions().await,
        money("40"),
        "a suggestion changes nothing"
    );

    w.confirm_transfer(suggestion).await;
    assert_eq!(
        contributions().await,
        money("0"),
        "after the suggestion is confirmed"
    );
}

// Plaid maps its investment type "cash", the type of its dividend and interest rows, to "Other".
#[tokio::test]
async fn an_other_cash_row_is_neither_a_contribution_nor_a_withdrawal() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    Labelled::new(account, Some("Other"), "-25", start())
        .write(&w)
        .await;
    Labelled::new(account, Some("Other"), "10", start())
        .write(&w)
        .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));
}

// SimpleFIN writes every investment-account activity, buys and sales included, as an unlabelled
// standard transaction.
#[tokio::test]
async fn an_unlabelled_cash_row_is_neither_a_contribution_nor_a_withdrawal() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    Labelled::new(account, None, "500", start()).write(&w).await;
    Labelled::new(account, None, "-300", start())
        .write(&w)
        .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));
}
