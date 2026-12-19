//! Port of the holdings-table tests of `test/models/investment_statement_test.rb` (lines 2102-2307):
//! one row per security, its return over the positions with a known cost basis, its day change and
//! the sort order.
//!
//! Skipped, because they need Sure's trade-history cost replay (`Holding.preload_avg_costs`,
//! `Holding#calculate_avg_cost`, WS-24) that is not ported:
//! - "holdings_table_rows reads the trade-history cost of every holding in one query" (2183)
//! - "unrealized gains read the trade-history cost of every holding in one query" (2203)
//! - "top_holdings and allocation keep their figures on a mixed portfolio" (2307)
//!
//! Adapted: the day-change test calls the statement's `holding_day_change` for each holding where
//! Sure calls `Holding#day_change`, the model method that is not ported. The values it compares
//! against are asserted explicitly.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

#[path = "support/investment_alloc.rs"]
mod allocation_data;

use analytics::investment_statement::InvestmentStatement;
use analytics::investment_statement::holdings_table::HoldingsTableRow;
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use support::*;

use allocation_data::*;
use investment::*;

fn tickers(rows: &[HoldingsTableRow]) -> Vec<&str> {
    rows.iter().map(|row| row.ticker()).collect()
}

fn names(rows: &[HoldingsTableRow]) -> Vec<&str> {
    rows.iter().map(|row| row.name()).collect()
}

async fn order(s: &InvestmentStatement, sort: &str, dir: &str) -> Vec<String> {
    let rows = s.holdings_table_rows(sort, dir).await.unwrap();
    tickers(&rows).into_iter().map(str::to_string).collect()
}

fn find<'a>(rows: &'a [HoldingsTableRow], ticker: &str) -> &'a HoldingsTableRow {
    rows.iter()
        .find(|row| row.ticker() == ticker)
        .unwrap_or_else(|| panic!("no row {ticker}"))
}

#[tokio::test]
async fn holdings_table_rows_measures_a_rows_return_over_the_positions_whose_cost_basis_is_known() {
    let w = world().await;
    let ira = investment_account(&w, "5000", "500", "USD").await;
    let taxable = investment_account(&w, "3000", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding_row(
        &w,
        Row::new(ira, aapl, "10", "190", "1900", "USD")
            .date(days_ago(1))
            .basis_locked("150"),
    )
    .await;
    holding_row(
        &w,
        Row::new(ira, aapl, "10", "200", "2000", "USD").basis_locked("150"),
    )
    .await;
    // No stored basis in the second account, so that position is outside the row's return.
    holding_row(&w, Row::new(taxable, aapl, "5", "200", "1000", "USD")).await;
    holding_row(
        &w,
        Row::new(ira, msft, "4", "500", "2000", "USD").basis_locked("400"),
    )
    .await;
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("value", "desc").await.unwrap();

    assert_eq!(tickers(&rows), ["AAPL", "MSFT"]);
    let aapl_row = &rows[0];
    let msft_row = &rows[1];

    assert_eq!(aapl_row.accounts_count, 2);
    assert_eq!(aapl_row.qty, dec("15"));
    assert_eq!(aapl_row.amount_money().unwrap().amount(), dec("3000"));
    assert!(
        aapl_row.missing_cost_basis,
        "one position has no known basis, so the row still warns"
    );
    // Partial credit: cost and return cover the 10 shares whose basis is known (2000 now against 1500
    // cost), not the 5 that have none.
    assert_eq!(aapl_row.avg_cost.as_ref().unwrap().amount(), dec("150"));
    let unrealized = aapl_row.unrealized.as_ref().unwrap();
    assert_eq!(unrealized.current().amount(), dec("2000"));
    assert_eq!(unrealized.previous().amount(), dec("1500"));
    assert_eq!(unrealized.value().amount(), dec("500"));
    // Day change from the one position with a prior snapshot: 2000 vs 1900.
    assert_eq!(
        aapl_row.day_change.as_ref().unwrap().value().amount(),
        dec("100")
    );

    assert!(!msft_row.missing_cost_basis);
    assert_eq!(msft_row.avg_cost.as_ref().unwrap().amount(), dec("400"));
    assert_eq!(
        msft_row.unrealized.as_ref().unwrap().value().amount(),
        dec("400")
    );
    assert!(msft_row.day_change.is_none());
    // Weights use the same denominator as top_holdings: max(8000, 5000) of holdings plus cash.
    assert_near(aapl_row.weight.unwrap(), "37.5");
    assert_near(msft_row.weight.unwrap(), "25");
}

fn assert_near(actual: Decimal, expected: &str) {
    let difference = (actual - dec(expected)).abs();
    assert!(
        difference <= dec("0.01"),
        "{actual} is not within 0.01 of {expected}"
    );
}

#[tokio::test]
async fn holdings_table_rows_sorts_by_a_whitelisted_key_and_puts_rows_without_the_figure_last() {
    let w = world().await;
    let account = investment_account(&w, "6000", "0", "USD").await;
    let with_basis = named_security(&w, "BBB", "Beta").await;
    let without_basis = named_security(&w, "AAA", "Alpha").await;
    let big = named_security(&w, "CCC", "Gamma").await;
    holding_row(
        &w,
        Row::new(account, with_basis, "1", "1000", "1000", "USD").basis_locked("800"),
    )
    .await;
    holding_row(
        &w,
        Row::new(account, without_basis, "1", "2000", "2000", "USD"),
    )
    .await;
    holding_row(
        &w,
        Row::new(account, big, "1", "3000", "3000", "USD").basis_locked("3500"),
    )
    .await;
    let s = statement(&w).await;

    assert_eq!(
        order(&s, "value", "desc").await,
        ["CCC", "AAA", "BBB"],
        "default is value desc"
    );
    assert_eq!(order(&s, "value", "asc").await, ["BBB", "AAA", "CCC"]);
    assert_eq!(order(&s, "name", "asc").await, ["AAA", "BBB", "CCC"]);
    assert_eq!(order(&s, "name", "desc").await, ["CCC", "BBB", "AAA"]);
    // Return: BBB +200, CCC -500, AAA unknown and therefore last both ways.
    assert_eq!(order(&s, "return", "desc").await, ["BBB", "CCC", "AAA"]);
    assert_eq!(order(&s, "return", "asc").await, ["CCC", "BBB", "AAA"]);
    assert_eq!(
        order(&s, "drop table", "sideways").await,
        ["CCC", "AAA", "BBB"],
        "unknown keys fall back to the default"
    );
    assert_eq!(
        order(&s, "drop table", "asc").await,
        ["BBB", "AAA", "CCC"],
        "an unknown sort keeps a valid dir"
    );
    assert_eq!(
        order(&s, "name", "sideways").await,
        ["CCC", "BBB", "AAA"],
        "an unknown dir keeps a valid sort"
    );
}

#[tokio::test]
async fn holdings_table_rows_issues_no_query_per_holding() {
    let w = world().await;
    let account = investment_account(&w, "10000", "0", "USD").await;
    for i in 0..5 {
        let security = named_security(&w, &format!("S{i}"), &format!("Security {i}")).await;
        holding_row(
            &w,
            Row::new(account, security, "1", "90", "90", "USD").date(days_ago(1)),
        )
        .await;
        holding_row(
            &w,
            Row::new(account, security, "1", "100", "100", "USD").basis("80"),
        )
        .await;
    }
    let s = statement(&w).await;
    s.current_holdings().await.unwrap();

    let (rows, queries) =
        capture_sql(async { s.holdings_table_rows("day_change", "desc").await.unwrap() }).await;

    assert_eq!(rows.len(), 5);
    let holdings_reads = queries
        .iter()
        .filter(|sql| sql.contains("FROM holdings"))
        .count();
    assert_eq!(
        holdings_reads, 1,
        "only the previous-snapshot query may run"
    );
    assert!(
        queries
            .iter()
            .all(|sql| !sql.contains("FROM trades") && !sql.contains("FROM security_prices")),
        "no cost-basis fallback or price lookups per row"
    );
}

#[tokio::test]
async fn holdings_table_rows_marks_a_day_change_that_covers_only_some_positions() {
    let w = world().await;
    let security = named_security(&w, "HALF", "Half covered").await;
    let with_snapshot = investment_account(&w, "1000", "0", "USD").await;
    let without_snapshot = investment_account(&w, "1000", "0", "USD").await;
    holding_row(
        &w,
        Row::new(with_snapshot, security, "1", "100", "100", "USD").date(days_ago(1)),
    )
    .await;
    holding_row(
        &w,
        Row::new(with_snapshot, security, "1", "120", "120", "USD"),
    )
    .await;
    holding_row(
        &w,
        Row::new(without_snapshot, security, "9", "100", "900", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let rows = s.holdings_table_rows("value", "desc").await.unwrap();
    let row = find(&rows, "HALF");

    assert_eq!(row.day_change.as_ref().unwrap().value().amount(), dec("20"));
    assert_eq!((row.day_change_positions, row.position_count), (1, 2));
    assert!(row.day_change_partial());

    holding_row(
        &w,
        Row::new(without_snapshot, security, "9", "100", "900", "USD").date(days_ago(1)),
    )
    .await;
    let full = statement(&w).await;
    let rows = full.holdings_table_rows("value", "desc").await.unwrap();
    assert!(
        !find(&rows, "HALF").day_change_partial(),
        "every position has a snapshot"
    );
}

// A provider can report one security in two currencies in the same account on the same day, and both
// rows are current. Each compares against its own currency's previous snapshot.
#[tokio::test]
async fn a_security_held_in_two_currencies_in_one_account_keeps_a_day_change_per_currency() {
    let w = world().await;
    let account = investment_account(&w, "10000", "0", "USD").await;
    let provider = coinstats_link(&w, account, "USD").await;
    let security = named_security(&w, "DUAL", "Dual listed").await;
    w.exchange_rate(today(), "CAD", "USD", "0.5").await;
    // The USD snapshot is older than the CAD one, so a lookup that ignored currency would hand the USD
    // row the newer CAD snapshot.
    for (currency, before, now, days) in [("USD", "100", "130", 2), ("CAD", "200", "210", 1)] {
        holding_row(
            &w,
            Row::new(account, security, "1", before, before, currency)
                .date(days_ago(days))
                .provider(provider)
                .updated_days_ago(days),
        )
        .await;
        holding_row(
            &w,
            Row::new(account, security, "1", now, now, currency).provider(provider),
        )
        .await;
    }
    let s = statement(&w).await;

    let current = s.current_holdings().await.unwrap();
    let mut currencies: Vec<&str> = current
        .iter()
        .map(|p| p.holding.currency.as_str())
        .collect();
    currencies.sort();
    assert_eq!(
        currencies,
        ["CAD", "USD"],
        "both currencies' rows are current"
    );

    let mut changes = std::collections::HashMap::new();
    for position in current.iter() {
        let change = s
            .holding_day_change(position)
            .await
            .unwrap()
            .expect("a previous snapshot");
        changes.insert(position.holding.currency.clone(), change);
    }
    let usd = &changes["USD"];
    assert_eq!(usd.previous().amount(), dec("100"));
    assert_eq!(usd.value().amount(), dec("30"));
    let cad = &changes["CAD"];
    assert_eq!(cad.previous().amount(), dec("200"));
    assert_eq!(cad.value().amount(), dec("10"));

    // 130 + 210 CAD at 0.5 against 100 + 200 CAD at 0.5.
    let day = s.day_change().await.unwrap().expect("a day change");
    assert_eq!(day.current().amount(), dec("235"));
    assert_eq!(day.previous().amount(), dec("200"));
}

#[tokio::test]
async fn holdings_table_rows_with_the_same_figure_keep_a_fixed_order_in_both_directions() {
    let w = world().await;
    let account = investment_account(&w, "10000", "0", "USD").await;
    for (i, name) in ["Beta", "Alpha", "Gamma"].iter().enumerate() {
        let security = named_security(&w, &format!("TIE{i}"), name).await;
        holding_row(&w, Row::new(account, security, "10", "100", "1000", "USD")).await;
    }
    let s = statement(&w).await;

    let asc_rows = s.holdings_table_rows("value", "asc").await.unwrap();
    let asc: Vec<&str> = names(&asc_rows);
    let desc_rows = s.holdings_table_rows("value", "desc").await.unwrap();
    let desc: Vec<&str> = names(&desc_rows);

    assert_eq!(asc, ["Alpha", "Beta", "Gamma"]);
    assert_eq!(
        desc,
        ["Alpha", "Beta", "Gamma"],
        "ties break by name in both directions"
    );
}
