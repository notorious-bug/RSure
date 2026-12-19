//! Port of the portfolio value, current holdings and top holdings tests of
//! `test/models/investment_statement_test.rb`.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

use investment::*;
use kernel::money::Money;
use support::*;

#[tokio::test]
async fn portfolio_value_and_cash_balance_with_a_single_currency_family() {
    let w = world().await;
    investment_account(&w, "1000", "100", "USD").await;
    let s = statement(&w).await;

    assert_eq!(s.portfolio_value().await.unwrap(), dec("1000"));
    assert_eq!(s.cash_balance().await.unwrap(), dec("100"));
    assert_eq!(s.holdings_value().await.unwrap(), dec("900"));
}

#[tokio::test]
async fn portfolio_value_converts_foreign_currency_accounts_to_family_currency() {
    let w = world().await;
    investment_account(&w, "1921.92", "-162", "USD").await;
    investment_account(&w, "1000", "1000", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let s = statement(&w).await;

    // 1921.92 + 1000 * 1.1 = 3021.92
    assert_eq!(s.portfolio_value().await.unwrap(), dec("3021.92"));
    // -162 + 1000 * 1.1 = 938
    assert_eq!(s.cash_balance().await.unwrap(), dec("938"));
    // 3021.92 - 938 = 2083.92
    assert_eq!(s.holdings_value().await.unwrap(), dec("2083.92"));
}

// At 1 the EUR account added 1,000 and portfolio_value read 2,921.92 (#3640).
#[tokio::test]
async fn portfolio_value_leaves_out_an_account_in_a_currency_with_no_rate_at_all() {
    let w = world().await;
    investment_account(&w, "1921.92", "0", "USD").await;
    investment_account(&w, "1000", "0", "EUR").await;
    let s = statement(&w).await;

    assert_eq!(s.portfolio_value().await.unwrap(), dec("1921.92"));
}

#[tokio::test]
async fn portfolio_value_uses_the_latest_stored_rate_however_old() {
    let w = world().await;
    w.exchange_rate(days_ago(60), "EUR", "USD", "1.1").await;
    investment_account(&w, "1921.92", "0", "USD").await;
    investment_account(&w, "1000", "0", "EUR").await;
    let s = statement(&w).await;

    assert_eq!(s.portfolio_value().await.unwrap(), dec("3021.92"));
}

#[tokio::test]
async fn current_holdings_includes_holdings_from_every_investment_account_regardless_of_currency() {
    let w = world().await;
    let usd_account = investment_account(&w, "2100", "0", "USD").await;
    let eur_account = investment_account(&w, "2000", "0", "EUR").await;
    let usd_security = named_security(&w, "AAPL", "Apple").await;
    let eur_security = named_security(&w, "ASML", "ASML").await;
    holding(
        &w,
        HoldingSpec::new(usd_account, usd_security, "10", "210", "2100", "USD"),
    )
    .await;
    holding(
        &w,
        HoldingSpec::new(eur_account, eur_security, "4", "500", "2000", "EUR"),
    )
    .await;
    let s = statement(&w).await;

    assert_eq!(s.current_holdings().await.unwrap().len(), 2);
}

#[tokio::test]
async fn top_holdings_ranks_by_family_currency_value_across_currencies() {
    let w = world().await;
    let usd_account = investment_account(&w, "2100", "0", "USD").await;
    let eur_account = investment_account(&w, "2000", "0", "EUR").await;
    let usd_security = named_security(&w, "AAPL", "Apple").await;
    let eur_security = named_security(&w, "ASML", "ASML").await;
    holding(
        &w,
        HoldingSpec::new(usd_account, usd_security, "10", "210", "2100", "USD"),
    )
    .await;
    holding(
        &w,
        HoldingSpec::new(eur_account, eur_security, "4", "500", "2000", "EUR"),
    )
    .await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let s = statement(&w).await;

    // 2000 EUR = 2200 USD > 2100 USD, so ASML outranks AAPL in family currency.
    let top = s.top_holdings(2).await.unwrap();
    let tickers: Vec<&str> = top.iter().map(|row| row.ticker()).collect();
    assert_eq!(tickers, ["ASML", "AAPL"]);
}

#[tokio::test]
async fn top_holdings_rolls_up_the_same_security_across_accounts() {
    let w = world().await;
    let ira = investment_account(&w, "5000", "0", "USD").await;
    let taxable = investment_account(&w, "3000", "0", "USD").await;
    let other = investment_account(&w, "2000", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding(&w, HoldingSpec::new(ira, aapl, "10", "200", "2000", "USD")).await;
    holding(
        &w,
        HoldingSpec::new(taxable, aapl, "15", "200", "3000", "USD"),
    )
    .await;
    holding(
        &w,
        HoldingSpec::new(other, msft, "10", "200", "2000", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let top = s.top_holdings(5).await.unwrap();
    let tickers: Vec<&str> = top.iter().map(|row| row.ticker()).collect();
    assert_eq!(tickers, ["AAPL", "MSFT"]);
    assert_eq!(top.iter().filter(|row| row.ticker() == "AAPL").count(), 1);
    assert_eq!(top[0].amount_money(), Some(Money::new(dec("5000"), "USD")));
    // Portfolio total = 5000 + 3000 + 2000 = 10000; AAPL = 50%, MSFT = 20%.
    assert_eq!(top[0].weight, Some(dec("50")));
    assert_eq!(top[1].weight, Some(dec("20")));
}

#[tokio::test]
async fn top_holdings_weight_is_percent_of_total_portfolio_including_cash() {
    let w = world().await;
    let account = investment_account(&w, "10000", "4000", "USD").await;
    let security = named_security(&w, "VOO", "Vanguard S&P 500").await;
    holding(
        &w,
        HoldingSpec::new(account, security, "30", "200", "6000", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let top = s.top_holdings(1).await.unwrap();

    assert_eq!(top.len(), 1);
    // 6000 / 10000 portfolio = 60% (not 100% of holdings).
    assert_eq!(top[0].weight, Some(dec("60")));
}

#[tokio::test]
async fn top_holdings_still_lists_positions_when_portfolio_value_is_stale_zero() {
    // A cached Account#balance can lag behind the Holding rows; presence must not depend on
    // portfolio_value alone.
    let w = world().await;
    let account = investment_account(&w, "0", "0", "USD").await;
    let security = named_security(&w, "AAPL", "Apple").await;
    holding(
        &w,
        HoldingSpec::new(account, security, "10", "200", "2000", "USD"),
    )
    .await;
    let s = statement(&w).await;

    assert_eq!(s.portfolio_value().await.unwrap(), dec("0"));

    let top = s.top_holdings(5).await.unwrap();

    assert_eq!(top.len(), 1);
    assert_eq!(top[0].ticker(), "AAPL");
    assert_eq!(top[0].amount_money(), Some(Money::new(dec("2000"), "USD")));
    // Falls back to the holdings total as the weight denominator when the portfolio is 0.
    assert_eq!(top[0].weight, Some(dec("100")));
}

#[tokio::test]
async fn top_holdings_weight_stays_within_100_when_cash_is_negative() {
    // Margin or an unsettled buy: balance 960 = holdings 1000 + cash -40.
    let w = world().await;
    let account = investment_account(&w, "960", "-40", "USD").await;
    let security = named_security(&w, "VTI", "Vanguard Total Market").await;
    holding(
        &w,
        HoldingSpec::new(account, security, "5", "200", "1000", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let top = s.top_holdings(1).await.unwrap();

    assert_eq!(top.len(), 1);
    assert_eq!(top[0].weight, Some(dec("100")));
}

#[tokio::test]
async fn top_holdings_ignores_a_negative_holding_row_when_weighting() {
    // Holding validates amount >= 0, but Holding::Materializer writes via upsert_all, which skips
    // validations: an over-sell can land a negative row.
    let w = world().await;
    let account = investment_account(&w, "500", "0", "USD").await;
    let good = named_security(&w, "AAPL", "Apple").await;
    let bad = named_security(&w, "MSFT", "Microsoft").await;
    holding(
        &w,
        HoldingSpec::new(account, good, "5", "200", "1000", "USD"),
    )
    .await;
    corrupt_holding(&w, account, bad, "-500").await;
    let s = statement(&w).await;

    let top = s.top_holdings(5).await.unwrap();

    let tickers: Vec<&str> = top.iter().map(|row| row.ticker()).collect();
    assert_eq!(tickers, ["AAPL"]);
    assert_eq!(top[0].weight, Some(dec("100")));
}

#[tokio::test]
async fn top_holdings_ignores_a_negative_row_sharing_a_security_with_a_good_one() {
    // current_holdings is DISTINCT ON (account_id, security_id), so one security held in two
    // accounts yields two rows. A negative row in one account must not net against the good row in
    // the other before the value is taken.
    //
    // Sure's test gives both rows a trade-history cost basis. The cost basis is stored here (the
    // replay is WS-24's), with the same averages: 200 on the good row, 250 on the bad one.
    let w = world().await;
    let ira = investment_account(&w, "1000", "0", "USD").await;
    let taxable = investment_account(&w, "0", "0", "USD").await;
    let security = named_security(&w, "AAPL", "Apple").await;
    holding(
        &w,
        HoldingSpec::new(ira, security, "5", "200", "1000", "USD").locked_cost_basis("200"),
    )
    .await;
    holding(
        &w,
        HoldingSpec::new(taxable, security, "2", "250", "-500", "USD").locked_cost_basis("250"),
    )
    .await;
    let s = statement(&w).await;

    let top = s.top_holdings(5).await.unwrap();

    let tickers: Vec<&str> = top.iter().map(|row| row.ticker()).collect();
    assert_eq!(tickers, ["AAPL"]);
    assert_eq!(top[0].amount_money(), Some(Money::new(dec("1000"), "USD")));
    assert_eq!(top[0].weight, Some(dec("100")));

    // The bad row must not reach the trend either: netting it in would give current 500
    // (1000 + -500) against previous 1500.
    let trend = top[0].trend.expect("the good row has a cost basis");
    assert_eq!(trend.current(), Money::new(dec("1000"), "USD"));
    assert_eq!(trend.previous(), Money::new(dec("1000"), "USD"));
}

// Sure's test counts Holding#trend calls with Mocha. Here the trend is computed only for the rows
// returned, so this asserts what Sure's stub was there to show: only the selected row is listed,
// and it carries its trend.
#[tokio::test]
async fn top_holdings_computes_trends_only_for_the_selected_limit() {
    let w = world().await;
    let large = investment_account(&w, "5000", "0", "USD").await;
    let small = investment_account(&w, "1000", "0", "USD").await;
    let top_security = named_security(&w, "TOP1", "Top One").await;
    let skipped_security = named_security(&w, "SKIP", "Skipped").await;
    holding(
        &w,
        HoldingSpec::new(large, top_security, "50", "100", "5000", "USD").locked_cost_basis("90"),
    )
    .await;
    holding(
        &w,
        HoldingSpec::new(small, skipped_security, "10", "100", "1000", "USD")
            .locked_cost_basis("90"),
    )
    .await;
    let s = statement(&w).await;

    let top = s.top_holdings(1).await.unwrap();

    let tickers: Vec<&str> = top.iter().map(|row| row.ticker()).collect();
    assert_eq!(tickers, ["TOP1"]);
    assert!(top[0].trend.is_some());
}
