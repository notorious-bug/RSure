//! Port of the unvalued-position tests of `test/models/investment_statement_test.rb`: a position in
//! a currency with no rate into the family currency is listed, but has no family value or weight,
//! and stays out of the denominator, the returns and the account's cash row.
//!
//! The family is USD and GBP has no stored rate, as in the Rails tests that stub the provider.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

#[path = "support/investment_alloc.rs"]
mod allocation_data;

use rust_decimal::Decimal;
use support::*;

use allocation_data::*;
use investment::*;

#[tokio::test]
async fn holdings_table_rows_lists_a_position_with_no_exchange_rate_without_value_or_weight() {
    let w = world().await;
    let usd = investment_account(&w, "1000", "0", "USD").await;
    let gbp = investment_account(&w, "500", "0", "GBP").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let vod = named_security(&w, "VOD", "Vodafone").await;
    let short = named_security(&w, "SHRT", "Short").await;
    holding_row(&w, Row::new(usd, aapl, "5", "200", "1000", "USD")).await;
    holding_row(
        &w,
        Row::new(gbp, vod, "10", "50", "500", "GBP").basis_locked("40"),
    )
    .await;
    holding_row(
        &w,
        Row::new(gbp, vod, "10", "45", "450", "GBP").date(days_ago(1)),
    )
    .await;
    holding_row(&w, Row::new(gbp, short, "2", "50", "-100", "GBP")).await;
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("value", "desc").await.unwrap();

    let summary: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.ticker().to_string(),
                row.amount.map(|amount| amount.amount()),
                row.weight,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("AAPL".to_string(), Some(dec("1000")), Some(dec("100"))),
            ("VOD".to_string(), None, None),
        ],
        "the position is listed, left out of the denominator, and the negative row stays out"
    );
    let vod_row = rows.last().unwrap();
    assert_eq!(vod_row.qty, dec("10"));
    assert_eq!(
        vod_row
            .avg_cost
            .map(|cost| (cost.amount(), cost.currency().iso_code.to_string())),
        Some((dec("40"), "GBP".to_string())),
        "the cost is still known, in the position's own currency"
    );
    assert!(vod_row.unrealized.is_none());
    assert!(vod_row.day_change.is_none());
    assert_eq!(vod_row.unvalued_positions, 1);
    assert!(!vod_row.missing_cost_basis);
    for sort in ["value", "weight"] {
        let rows = s.holdings_table_rows(sort, "asc").await.unwrap();
        assert_eq!(
            rows.iter().map(|row| row.ticker()).collect::<Vec<_>>(),
            ["AAPL", "VOD"],
            "{sort}: the row without one goes last"
        );
    }
    let top = s.top_holdings(1).await.unwrap();
    assert_eq!(
        top.iter().map(|row| row.ticker()).collect::<Vec<_>>(),
        ["AAPL"],
        "ranked after every valued position"
    );
}

#[tokio::test]
async fn a_security_held_partly_in_a_currency_with_no_rate_is_valued_at_its_rated_positions() {
    let w = world().await;
    let usd = investment_account(&w, "2000", "0", "USD").await;
    let gbp = investment_account(&w, "500", "0", "GBP").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding_row(
        &w,
        Row::new(usd, aapl, "5", "200", "1000", "USD").basis_locked("100"),
    )
    .await;
    holding_row(&w, Row::new(usd, msft, "5", "200", "1000", "USD")).await;
    holding_row(
        &w,
        Row::new(gbp, aapl, "5", "100", "500", "GBP").basis_locked("80"),
    )
    .await;
    let s = statement(&w).await;

    let mut top: Vec<_> = s
        .top_holdings(5)
        .await
        .unwrap()
        .iter()
        .map(|h| {
            (
                h.ticker().to_string(),
                h.amount.unwrap().amount(),
                h.weight.unwrap(),
                h.unvalued_positions,
            )
        })
        .collect();
    top.sort();
    assert_eq!(
        top,
        [
            ("AAPL".to_string(), dec("1000"), dec("50"), 1),
            ("MSFT".to_string(), dec("1000"), dec("50"), 0),
        ]
    );
    let rows = s.holdings_table_rows("value", "desc").await.unwrap();
    let row = rows.iter().find(|row| row.ticker() == "AAPL").unwrap();
    let unrealized = row.unrealized.as_ref().unwrap();
    assert_eq!(row.unvalued_positions, 1);
    assert_eq!(row.qty, dec("10"));
    assert!(
        row.avg_cost.is_none(),
        "the costs are in two currencies that do not convert, so no average"
    );
    assert!(!row.missing_cost_basis);
    assert_eq!(
        (
            unrealized.current().amount(),
            unrealized.previous().amount()
        ),
        (dec("1000"), dec("500")),
        "the return covers the USD position"
    );
}

#[tokio::test]
async fn a_position_with_no_value_is_left_out_of_the_return_here_and_in_the_same_security_elsewhere()
 {
    let w = world().await;
    let a = investment_account(&w, "0", "0", "USD").await;
    let b = investment_account(&w, "1000", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let zero = named_security(&w, "ZERO", "Unpriced").await;
    holding_row(
        &w,
        Row::new(a, aapl, "10", "0", "0", "USD").basis_locked("100"),
    )
    .await;
    holding_row(
        &w,
        Row::new(b, aapl, "5", "200", "1000", "USD").basis_locked("150"),
    )
    .await;
    holding_row(
        &w,
        Row::new(a, zero, "10", "0", "0", "USD").basis_locked("100"),
    )
    .await;
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("value", "desc").await.unwrap();
    let aapl_row = rows.iter().find(|r| r.ticker() == "AAPL").unwrap();
    let trend = aapl_row.unrealized.as_ref().unwrap();
    assert_eq!(
        (trend.current().amount(), trend.previous().amount()),
        (dec("1000"), dec("750"))
    );
    assert!(
        rows.iter()
            .find(|r| r.ticker() == "ZERO")
            .unwrap()
            .unrealized
            .is_none()
    );

    let top = s.top_holdings(5).await.unwrap();
    let trend = top
        .iter()
        .find(|h| h.ticker() == "AAPL")
        .unwrap()
        .trend
        .as_ref()
        .unwrap();
    assert_eq!(
        (trend.current().amount(), trend.previous().amount()),
        (dec("1000"), dec("750"))
    );
    assert!(
        top.iter()
            .find(|h| h.ticker() == "ZERO")
            .unwrap()
            .trend
            .is_none()
    );
}

#[tokio::test]
async fn a_corrupt_negative_row_with_no_rate_leaves_its_accounts_cash() {
    let w = world().await;
    let account = investment_account(&w, "1500", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let bad = named_security(&w, "BAD", "Bad").await;
    holding_row(&w, Row::new(account, aapl, "5", "200", "1000", "USD")).await;
    holding_row(&w, Row::new(account, bad, "1", "-5", "-5", "GBP")).await;
    let s = statement(&w).await;

    let rows: Vec<_> = s
        .allocation()
        .await
        .unwrap()
        .iter()
        .map(|h| (h.ticker().to_string(), h.amount.unwrap().amount()))
        .collect();
    assert_eq!(
        rows,
        [
            ("AAPL".to_string(), dec("1000")),
            ("CASH".to_string(), dec("500"))
        ]
    );
}

#[tokio::test]
async fn a_day_change_is_partial_only_against_the_positions_that_have_a_price() {
    let w = world().await;
    let usd = investment_account(&w, "1000", "0", "USD").await;
    let gbp = investment_account(&w, "500", "0", "GBP").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    holding_row(
        &w,
        Row::new(usd, aapl, "5", "190", "950", "USD").date(days_ago(1)),
    )
    .await;
    holding_row(&w, Row::new(usd, aapl, "5", "200", "1000", "USD")).await;
    holding_row(&w, Row::new(gbp, aapl, "5", "100", "500", "GBP")).await;
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("value", "desc").await.unwrap();
    let row = rows.first().unwrap();
    assert_eq!(row.day_change_positions, 1);
    assert!(!row.day_change_partial());
}

#[tokio::test]
async fn an_account_holding_a_position_with_no_rate_has_no_cash_row() {
    let w = world().await;
    let account = investment_account(&w, "1500", "0", "USD").await;
    let provider = coinstats_link(&w, account, "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let vod = named_security(&w, "VOD", "Vodafone").await;
    holding_row(
        &w,
        Row::new(account, aapl, "5", "200", "1000", "USD").provider(provider),
    )
    .await;
    holding_row(
        &w,
        Row::new(account, vod, "10", "50", "500", "GBP").provider(provider),
    )
    .await;
    let s = statement(&w).await;

    let rows: Vec<(String, Option<Decimal>, Option<Decimal>)> = s
        .allocation()
        .await
        .unwrap()
        .iter()
        .map(|h| {
            (
                h.ticker().to_string(),
                h.amount.map(|a| a.amount()),
                h.weight,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("AAPL".to_string(), Some(dec("1000")), Some(dec("100"))),
            ("VOD".to_string(), None, None),
        ]
    );
}

#[tokio::test]
async fn a_position_with_no_exchange_rate_stays_out_of_the_allocation_segments() {
    let w = world().await;
    let account = investment_account(&w, "1500", "0", "USD").await;
    let provider = coinstats_link(&w, account, "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let vod = named_security(&w, "VOD", "Vodafone").await;
    holding_row(
        &w,
        Row::new(account, aapl, "5", "200", "1000", "USD").provider(provider),
    )
    .await;
    holding_row(
        &w,
        Row::new(account, vod, "10", "50", "500", "GBP").provider(provider),
    )
    .await;
    let s = statement(&w).await;

    let segments = s.allocation_by("security").await.unwrap();
    assert_eq!(
        segments
            .iter()
            .map(|segment| segment.name.as_str())
            .collect::<Vec<_>>(),
        ["Apple"]
    );
}

#[tokio::test]
async fn portfolio_value_unconvertible_count_counts_accounts_whose_currency_has_no_rate() {
    let w = world().await;
    investment_account(&w, "1000", "0", "USD").await;
    investment_account(&w, "500", "0", "GBP").await;
    let s = statement(&w).await;

    assert_eq!(s.portfolio_value_unconvertible_count().await.unwrap(), 1);
}

#[tokio::test]
async fn unrealized_gains_trend_has_no_figure_when_every_holding_with_a_cost_basis_has_no_rate() {
    let w = world().await;
    let gbp = investment_account(&w, "500", "0", "GBP").await;
    let vod = named_security(&w, "VOD", "Vodafone").await;
    holding_row(
        &w,
        Row::new(gbp, vod, "10", "50", "500", "GBP").basis_locked("40"),
    )
    .await;
    let s = statement(&w).await;

    assert!(s.unrealized_gains_trend().await.unwrap().is_none());
    assert_eq!(s.unrealized_unconvertible_count().await.unwrap(), 1);
}

#[tokio::test]
async fn unrealized_missing_cost_basis_count_counts_non_cash_holdings_with_no_cost_basis() {
    let w = world().await;
    let account = investment_account(&w, "2000", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding_row(
        &w,
        Row::new(account, aapl, "5", "200", "1000", "USD").basis_locked("100"),
    )
    .await;
    holding_row(&w, Row::new(account, msft, "5", "200", "1000", "USD")).await;
    let s = statement(&w).await;

    assert_eq!(s.unrealized_missing_cost_basis_count().await.unwrap(), 1);
}

#[tokio::test]
async fn day_change_coverage_counts_the_current_holdings_day_change_sums_against_all_of_them() {
    let w = world().await;
    let usd = investment_account(&w, "1000", "0", "USD").await;
    let gbp = investment_account(&w, "500", "0", "GBP").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding_row(
        &w,
        Row::new(usd, aapl, "5", "190", "950", "USD").date(days_ago(1)),
    )
    .await;
    holding_row(&w, Row::new(usd, aapl, "5", "200", "1000", "USD")).await;
    holding_row(&w, Row::new(usd, msft, "5", "200", "1000", "USD")).await;
    holding_row(&w, Row::new(gbp, aapl, "5", "100", "500", "GBP")).await;
    let s = statement(&w).await;

    assert_eq!(s.day_change_coverage().await.unwrap(), (1, 3));
}

#[tokio::test]
async fn holdings_table_rows_sorts_an_accented_name_with_its_letter() {
    let w = world().await;
    let account = investment_account(&w, "3000", "0", "USD").await;
    let ecu = named_security(&w, "ECU", "écu").await;
    let eve = named_security(&w, "EVE", "Eve").await;
    let zed = named_security(&w, "ZED", "Zed").await;
    for (security, amount) in [(ecu, "1000"), (eve, "1000"), (zed, "1000")] {
        holding_row(&w, Row::new(account, security, "1", amount, amount, "USD")).await;
    }
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("name", "asc").await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.ticker()).collect::<Vec<_>>(),
        ["ECU", "EVE", "ZED"]
    );
}
