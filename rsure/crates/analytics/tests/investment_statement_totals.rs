//! Port of the period totals tests of `test/models/investment_statement_test.rb`: trades, income,
//! currency conversion and the transaction shapes providers write.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/portfolio_flow.rs"]
mod portfolio_flow;

#[path = "support/investment.rs"]
mod investment;

use chrono::NaiveDate;
use investment::*;
use kernel::money::Money;
use kernel::test_support::capture_sql;
use support::*;

fn start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()
}

fn money(amount: &str) -> Money {
    Money::new(dec(amount), "USD")
}

#[tokio::test]
async fn totals_leave_out_a_trade_in_a_currency_with_no_rate_at_all() {
    // A buy in a currency with no rate is not a $1-per-unit buy (#3640).
    let w = world().await;
    let usd_account = investment_account(&w, "500", "0", "USD").await;
    let krw_account = investment_account(&w, "500000", "0", "KRW").await;
    trade(&w, usd_account, "2", "120", start()).await;
    trade(&w, krw_account, "1", "500000", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.buys, money("120"));
    assert_eq!(totals.trades_count, 2);
}

// Sure's test also puts a hidden account (not shared with the viewer) and a shared user in play.
// Single user: every investment account of the family counts, so only the visible account is
// created here. Its aggregate query shape is checked as Sure checks it.
#[tokio::test]
async fn totals_aggregate_directly_from_trade_entries() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    trade(&w, account, "2", "120", start()).await;
    trade(&w, account, "-1", "-40", start().succ_opt().unwrap()).await;
    trade(&w, account, "1", "999", start().pred_opt().unwrap()).await;
    let s = statement(&w).await;

    let (totals, queries) = capture_sql(async { s.totals(&march_2026()).await.unwrap() }).await;

    assert_eq!(totals.buys, money("120"));
    assert_eq!(totals.sells, money("40"));
    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.withdrawals, money("0"));
    assert_eq!(totals.trades_count, 2);

    let aggregate: Vec<&String> = queries
        .iter()
        .filter(|sql| sql.contains("SUM(CASE WHEN trades.qty > 0"))
        .collect();
    assert_eq!(aggregate.len(), 1);
    assert!(aggregate[0].contains("FROM entries LEFT JOIN trades"));
    assert!(aggregate[0].contains("entries.entryable_type = 'Trade'"));
    assert!(aggregate[0].contains("entries.account_id IN"));
    assert!(aggregate[0].contains("entries.excluded = false"));
    assert!(!aggregate[0].contains("FROM (SELECT trades.*"));
    // The account ids are scoped already, so the aggregate does not join back to accounts.
    assert!(!aggregate[0].contains("JOIN accounts"));
}

#[tokio::test]
async fn totals_aggregate_dividend_and_interest_income_from_income_trades() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    income_trade(&w, account, "Dividend", "50", start()).await;
    income_trade(&w, account, "Dividend", "25", start().succ_opt().unwrap()).await;
    income_trade(&w, account, "Interest", "10", start()).await;
    // Outside the period, must not be counted.
    income_trade(&w, account, "Dividend", "999", start().pred_opt().unwrap()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("75"));
    assert_eq!(totals.interest, money("10"));
    assert_eq!(totals.total_income(), money("85"));
}

#[tokio::test]
async fn income_trades_are_not_counted_as_contributions_or_withdrawals() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    trade(&w, account, "2", "120", start()).await;
    income_trade(&w, account, "Dividend", "50", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    // qty: 0 keeps income out of both direction branches.
    assert_eq!(totals.buys, money("120"));
    assert_eq!(totals.sells, money("0"));
    assert_eq!(totals.contributions, money("0"));
    assert_eq!(totals.dividends, money("50"));
}

// The activity-label quick editor changes the label alone and leaves qty untouched, so an
// income-labelled trade can carry qty > 0. It must not land in both the direction and income buckets.
#[tokio::test]
async fn a_buy_relabeled_to_dividend_is_counted_as_income_only() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    let entry = trade(&w, account, "2", "120", start()).await;
    w.set_trade_label(entry, Some("Dividend")).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.contributions, money("0"));
    // Income is signed: the 120 left the account, so it nets against income.
    assert_eq!(totals.dividends, money("-120"));
    assert_eq!(totals.total_income(), money("-120"));
}

#[tokio::test]
async fn a_sell_relabeled_to_interest_is_counted_as_income_only() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    let entry = trade(&w, account, "-1", "-40", start()).await;
    w.set_trade_label(entry, Some("Interest")).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.withdrawals, money("0"));
    assert_eq!(totals.interest, money("40"));
}

#[tokio::test]
async fn labeled_non_income_trades_still_count_by_direction() {
    // Only Dividend and Interest are excluded from the direction buckets; Buy and Reinvestment keep
    // their buy treatment.
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    let buy = trade(&w, account, "2", "120", start()).await;
    w.set_trade_label(buy, Some("Buy")).await;
    let reinvest = trade(&w, account, "1", "30", start()).await;
    w.set_trade_label(reinvest, Some("Reinvestment")).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.buys, money("150"));
    // Neither is money added to the account.
    assert_eq!(totals.contributions, money("0"));
    // Reinvestment is deliberately not folded into dividend income.
    assert_eq!(totals.dividends, money("0"));
}

#[tokio::test]
async fn totals_convert_foreign_currency_dividends_into_family_currency() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "EUR").await;
    w.exchange_rate(start(), "EUR", "USD", "1.1").await;
    income_trade(&w, account, "Dividend", "100", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("110"));
}

// Income follows the same rule as contributions (#3640): no rate at all leaves the amount out.
#[tokio::test]
async fn a_dividend_in_a_currency_with_no_rate_is_left_out_of_investment_income() {
    let w = world().await;
    let usd_account = investment_account(&w, "500", "0", "USD").await;
    let krw_account = investment_account(&w, "500000", "0", "KRW").await;
    income_trade(&w, usd_account, "Dividend", "50", start()).await;
    income_trade(&w, usd_account, "Interest", "5", start()).await;
    income_trade(&w, krw_account, "Dividend", "100000", start()).await;
    income_transaction(&w, krw_account, "Interest", "-20000", start(), true).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("50"));
    assert_eq!(totals.interest, money("5"));
}

#[tokio::test]
async fn a_dividend_with_no_rate_on_its_day_uses_the_nearest_stored_rate() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "EUR").await;
    w.exchange_rate(
        start().checked_sub_days(chrono::Days::new(60)).unwrap(),
        "EUR",
        "USD",
        "1.2",
    )
    .await;
    income_trade(&w, account, "Dividend", "100", start()).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("120"));
}

#[tokio::test]
async fn total_dividends_and_total_interest_expose_all_time_income() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    income_trade(
        &w,
        account,
        "Dividend",
        "40",
        NaiveDate::from_ymd_opt(2024, 3, 10).unwrap(),
    )
    .await;
    income_trade(&w, account, "Interest", "5", today()).await;
    let s = statement(&w).await;

    assert_eq!(s.total_dividends().await.unwrap(), dec("40"));
    assert_eq!(s.total_interest().await.unwrap(), dec("5"));
}

#[tokio::test]
async fn dividends_and_interest_count_the_transaction_shapes_providers_write() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    income_trade(&w, account, "Dividend", "50", start()).await;
    income_transaction(&w, account, "Dividend", "-12.5", start(), true).await;
    income_transaction(&w, account, "Interest", "-4", start(), false).await;
    // A Plaid cash dividend is a qty-0 trade whose amount is 0 * price, so it is income of 0 here.
    let security = w.security().await;
    portfolio_flow::plaid_dividend_trade(&w, account, security, "100").await;
    // Pending income is not counted until it posts.
    labelled(
        &w,
        account,
        Some("Dividend"),
        "-99",
        start(),
        serde_json::json!({ "plaid": { "pending": true } }),
    )
    .await;
    // A labelled transaction outside the period is not counted.
    income_transaction(
        &w,
        account,
        "Dividend",
        "-999",
        start().pred_opt().unwrap(),
        true,
    )
    .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("62.5"));
    assert_eq!(totals.interest, money("4"));
    assert_eq!(totals.total_income(), money("66.5"));
    assert_eq!(totals.contributions, money("0"));
}

// Portfolio::FlowClassifier decides income by label, and the sums are signed: a margin-interest charge
// labelled Interest is money out and lowers interest.
#[tokio::test]
async fn income_nets_by_sign_so_a_charge_or_reversal_labelled_as_income_reduces_it() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    income_trade(&w, account, "Dividend", "100", start()).await;
    income_trade(&w, account, "Interest", "50", start()).await;
    let reversal = income_trade(&w, account, "Dividend", "30", start()).await;
    w.set_entry_amount(reversal, "30").await;
    labelled(
        &w,
        account,
        Some("Interest"),
        "10",
        start(),
        serde_json::json!({}),
    )
    .await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.dividends, money("70"));
    assert_eq!(totals.interest, money("40"));
    assert_eq!(totals.total_income(), money("110"));
}

#[tokio::test]
async fn trades_count_counts_trades_not_the_income_transactions_read_beside_them() {
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    trade(&w, account, "2", "120", start()).await;
    income_transaction(&w, account, "Dividend", "-10", start(), false).await;
    income_transaction(&w, account, "Interest", "-3", start(), false).await;
    let s = statement(&w).await;

    let totals = s.totals(&march_2026()).await.unwrap();

    assert_eq!(totals.total_income(), money("13"));
    assert_eq!(totals.trades_count, 1);
}

/// `create_income_transaction`: a Transaction carrying an income label, with the security id in its
/// extra (`flat`) or none. Negative amounts are cash in.
async fn income_transaction(
    w: &World,
    account: uuid::Uuid,
    label: &'static str,
    amount: &str,
    date: NaiveDate,
    with_security: bool,
) -> uuid::Uuid {
    let extra = if with_security {
        serde_json::json!({ "security_id": w.security().await })
    } else {
        serde_json::json!({})
    };
    labelled_with(w, account, Some(label), amount, date, extra).await
}

/// `create_labelled_transaction` of a standard transaction.
async fn labelled(
    w: &World,
    account: uuid::Uuid,
    label: Option<&'static str>,
    amount: &str,
    date: NaiveDate,
    extra: serde_json::Value,
) -> uuid::Uuid {
    labelled_with(w, account, label, amount, date, extra).await
}

async fn labelled_with(
    w: &World,
    account: uuid::Uuid,
    label: Option<&'static str>,
    amount: &str,
    date: NaiveDate,
    extra: serde_json::Value,
) -> uuid::Uuid {
    // An entry takes its account's currency, as `account.entries.create!` does.
    let currency = w.currency_of(account).await;
    let mut spec = txn(account, 0)
        .amount(amount)
        .date(date)
        .currency(&currency)
        .kind("standard")
        .extra(extra);
    if let Some(label) = label {
        spec = spec.label(label);
    }
    w.transaction(spec).await
}
