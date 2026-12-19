//! Port of the allocation tests of `test/models/investment_statement_test.rb` (lines 274-425,
//! 1397-1897 and 1898-2065): the security, asset-class, sector, region, account, currency and kind
//! groupings, the drill-down, and the one cash rule every grouping files.
//!
//! Skipped: "the security grouping computes no trends" (2040) asserts with a Mocha expectation that
//! `Holding#trend` is never called. The segment type carries no trend, so nothing here can observe it.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

#[path = "support/investment_alloc.rs"]
mod allocation_data;

use analytics::investment_statement::HoldingAllocation;
use analytics::investment_statement::InvestmentStatement;
use analytics::investment_statement::allocation::{
    ALLOCATION_GROUPINGS, AllocationSegment, UNCLASSIFIED,
};
use kernel::i18n::t;
use rust_decimal::Decimal;
use std::collections::HashSet;
use support::*;
use uuid::Uuid;

use allocation_data::*;
use investment::*;

fn cash_label() -> String {
    t("models.investment_statement.cash")
}

fn find<'a>(segments: &'a [AllocationSegment], id: &str) -> Option<&'a AllocationSegment> {
    segments.iter().find(|segment| segment.id == id)
}

fn amount(segments: &[AllocationSegment], id: &str) -> Decimal {
    find(segments, id)
        .unwrap_or_else(|| panic!("no segment {id}"))
        .amount
        .amount()
}

fn tickers(rows: &[HoldingAllocation]) -> Vec<&str> {
    rows.iter().map(|row| row.ticker()).collect()
}

fn assert_near(actual: Decimal, expected: &str, tolerance: &str, message: &str) {
    let difference = (actual - dec(expected)).abs();
    assert!(
        difference <= dec(tolerance),
        "{message}: {actual} is not within {tolerance} of {expected}"
    );
}

async fn by(s: &InvestmentStatement, grouping: &str) -> Vec<AllocationSegment> {
    s.allocation_by(grouping).await.unwrap()
}

async fn children(
    s: &InvestmentStatement,
    grouping: &str,
    bucket: &str,
    parent: Option<&str>,
) -> Vec<AllocationSegment> {
    s.allocation_children(grouping, bucket, parent)
        .await
        .unwrap()
}

/// `assert_every_grouping_and_level_sums_to(expected)`: every grouping sums to `expected`, and so does
/// every level of the asset-class drill-down.
async fn assert_every_grouping_and_level_sums_to(s: &InvestmentStatement, expected: &str) {
    let sum = |segments: &[AllocationSegment]| -> Decimal {
        segments.iter().map(|segment| segment.amount.amount()).sum()
    };
    for grouping in ALLOCATION_GROUPINGS {
        assert_near(sum(&by(s, grouping).await), expected, "0.0001", grouping);
    }
    for klass in by(s, "asset_class").await {
        let subs = children(s, "asset_class", &klass.id, None).await;
        assert_near(
            sum(&subs),
            &klass.amount.amount().to_string(),
            "0.0001",
            &klass.id,
        );
        for sub in &subs {
            let positions = children(s, "asset_sub_class", &sub.id, Some(klass.id.as_str())).await;
            assert_near(
                sum(&positions),
                &sub.amount.amount().to_string(),
                "0.0001",
                &sub.id,
            );
        }
    }
    for sub in by(s, "asset_sub_class").await {
        let positions = children(s, "asset_sub_class", &sub.id, None).await;
        assert_near(
            sum(&positions),
            &sub.amount.amount().to_string(),
            "0.0001",
            &sub.id,
        );
    }
}

#[tokio::test]
async fn allocation_rolls_up_duplicate_securities_and_weights_sum_to_100() {
    let w = world().await;
    let ira = investment_account(&w, "3000", "0", "USD").await;
    let taxable = investment_account(&w, "2000", "1500", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;
    holding_row(&w, Row::new(ira, aapl, "10", "100", "1000", "USD")).await;
    holding_row(&w, Row::new(taxable, aapl, "5", "100", "500", "USD")).await;
    holding_row(&w, Row::new(ira, msft, "20", "100", "2000", "USD")).await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();

    assert_eq!(allocation.len(), 3);
    assert_eq!(tickers(&allocation), ["MSFT", "AAPL", "CASH"]);
    let aapl_row = allocation.iter().find(|a| a.ticker() == "AAPL").unwrap();
    assert_eq!(aapl_row.amount_money().unwrap().amount(), dec("1500"));
    assert_near(allocation[0].weight.unwrap(), "40", "0.01", "MSFT weight");
    assert!(allocation.last().unwrap().is_cash());
    assert_eq!(
        allocation.last().unwrap().amount_money().unwrap().amount(),
        dec("1500")
    );
    let total: Decimal = allocation.iter().map(|a| a.weight.unwrap()).sum();
    assert_near(total, "100", "0.01", "weights");
}

#[tokio::test]
async fn top_holdings_and_allocation_report_the_same_weight_for_a_security() {
    let w = world().await;
    let account = investment_account(&w, "10000", "4000", "USD").await;
    let security = named_security(&w, "VOO", "Vanguard S&P 500").await;
    holding_row(&w, Row::new(account, security, "30", "200", "6000", "USD")).await;
    let s = statement(&w).await;

    let top_weight = s.top_holdings(1).await.unwrap()[0].weight;
    let allocation = s.allocation().await.unwrap();
    let allocation_weight = allocation
        .iter()
        .find(|a| a.ticker() == "VOO")
        .unwrap()
        .weight;

    assert_near(top_weight.unwrap(), "60", "0.01", "top weight");
    assert_eq!(top_weight, allocation_weight);
    assert_eq!(tickers(&allocation), ["VOO", "CASH"]);
    let cash = allocation.last().unwrap();
    assert_near(cash.weight.unwrap(), "40", "0.01", "cash weight");
    assert_eq!(cash.name(), cash_label());
    assert!(cash.security.is_none());
    assert!(cash.trend.is_none());
}

#[tokio::test]
async fn allocation_omits_the_cash_row_when_account_balances_are_a_stale_zero() {
    let w = world().await;
    let account = investment_account(&w, "0", "0", "USD").await;
    let security = named_security(&w, "AAPL", "Apple").await;
    holding_row(&w, Row::new(account, security, "10", "200", "2000", "USD")).await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();

    assert_eq!(tickers(&allocation), ["AAPL"]);
    assert_near(allocation[0].weight.unwrap(), "100", "0.01", "weight");
}

// A margin balance or an unsettled buy puts portfolio value (960) below the holdings (1000): the
// residual is negative, so there is no cash row.
#[tokio::test]
async fn allocation_shows_no_cash_row_when_cash_is_negative() {
    let w = world().await;
    let account = investment_account(&w, "960", "-40", "USD").await;
    let security =
        insert_security(&w, Sec::classified().ticker("VOO").name("Vanguard S&P 500")).await;
    holding_row(&w, Row::new(account, security, "5", "200", "1000", "USD")).await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();

    assert_eq!(
        tickers(&allocation),
        ["VOO"],
        "negative cash must not produce a cash row"
    );
    assert_near(allocation[0].weight.unwrap(), "100", "0.01", "weight");
}

// A portfolio of cash alone is all cash, as every other grouping reports it, rather than an empty
// allocation.
#[tokio::test]
async fn allocation_of_a_portfolio_holding_only_cash_is_one_cash_row() {
    let w = world().await;
    investment_account(&w, "2000", "2000", "USD").await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();

    let rows: Vec<(&str, Decimal, Decimal)> = allocation
        .iter()
        .map(|row| {
            (
                row.ticker(),
                row.amount_money().unwrap().amount(),
                row.weight.unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("CASH", dec("2000"), dec("100"))]);
    let by_class: Vec<Decimal> = by(&s, "asset_class")
        .await
        .iter()
        .map(|x| x.amount.amount())
        .collect();
    let allocated: Vec<Decimal> = allocation
        .iter()
        .map(|x| x.amount_money().unwrap().amount())
        .collect();
    assert_eq!(by_class, allocated);
}

// Characterisation: every field the dashboard reads from a top_holdings row, on a portfolio with account
// cash and one security in two accounts and two currencies. Allocation's own cash row must leave all of
// it unchanged.
#[tokio::test]
async fn top_holdings_reports_the_same_rows_to_its_callers_whatever_allocation_adds() {
    let w = world().await;
    let usd = investment_account(&w, "3000", "1000", "USD").await;
    let eur = investment_account(&w, "1000", "0", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let voo = named_security(&w, "VOO", "Vanguard S&P 500").await;
    let nameless = insert_security(&w, Sec::plain().ticker("NONAME")).await;
    holding_row(&w, Row::new(usd, voo, "5", "200", "1000", "USD")).await;
    holding_row(&w, Row::new(eur, voo, "5", "200", "1000", "EUR")).await;
    holding_row(&w, Row::new(usd, nameless, "10", "100", "1000", "USD")).await;
    let s = statement(&w).await;

    let top = s.top_holdings(5).await.unwrap();

    // Portfolio 3000 + 1100 = 4100. VOO 1000 + 1100 = 2100 (51.22%); NONAME 1000 (24.39%).
    let rows: Vec<(Option<Uuid>, &str, &str, Decimal, Decimal)> = top
        .iter()
        .map(|row| {
            (
                row.security.as_ref().map(|s| s.id),
                row.ticker(),
                row.security.as_ref().unwrap().display_name(),
                row.amount_money().unwrap().amount(),
                row.weight.unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                Some(voo),
                "VOO",
                "Vanguard S&P 500",
                dec("2100"),
                dec("51.22")
            ),
            (
                Some(nameless),
                "NONAME",
                "NONAME",
                dec("1000"),
                dec("24.39")
            ),
        ]
    );
    let top_weights: Vec<Decimal> = top.iter().map(|row| row.weight.unwrap()).collect();
    let allocation_weights: Vec<Decimal> = s
        .allocation()
        .await
        .unwrap()
        .iter()
        .take(2)
        .map(|row| row.weight.unwrap())
        .collect();
    assert_eq!(
        top_weights, allocation_weights,
        "allocation's security rows carry the weights top_holdings reports"
    );
}

#[tokio::test]
async fn allocation_weights_sum_to_100_with_mixed_currencies() {
    let w = world().await;
    let usd_account = investment_account(&w, "2100", "0", "USD").await;
    let eur_account = investment_account(&w, "2000", "0", "EUR").await;
    let usd_security = named_security(&w, "AAPL", "Apple").await;
    let eur_security = named_security(&w, "ASML", "ASML").await;
    holding_row(
        &w,
        Row::new(usd_account, usd_security, "10", "210", "2100", "USD"),
    )
    .await;
    holding_row(
        &w,
        Row::new(eur_account, eur_security, "4", "500", "2000", "EUR"),
    )
    .await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();

    assert_eq!(allocation.len(), 2);
    let total: Decimal = allocation.iter().map(|a| a.weight.unwrap()).sum();
    assert_near(total, "100", "0.01", "weights");
    assert!(
        allocation
            .iter()
            .all(|a| a.amount_money().unwrap().currency().iso_code == "USD"),
        "every row is labeled in family currency"
    );
}

#[tokio::test]
async fn allocation_groups_by_asset_class_and_cash_counts_as_liquidity() {
    let w = world().await;
    let account = investment_account(&w, "3000", "1000", "USD").await;
    let equity = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    let bond = insert_security(&w, Sec::classified().class("fixed_income").sub("bond")).await;
    holding_row(&w, Row::new(account, equity, "1", "1200", "1200", "USD")).await;
    holding_row(&w, Row::new(account, bond, "1", "800", "800", "USD")).await;
    let s = statement(&w).await;

    let segments = by(&s, "asset_class").await;

    let mut ids: Vec<&str> = segments.iter().map(|x| x.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["equity", "fixed_income", "liquidity"]);
    assert_eq!(amount(&segments, "equity"), dec("1200"));
    assert_eq!(amount(&segments, "fixed_income"), dec("800"));
    assert_eq!(
        amount(&segments, "liquidity"),
        dec("1000"),
        "the account's cash is liquidity"
    );
}

// The bucket has to be a real segment: a portfolio of unclassified securities is told it has nothing
// classified yet rather than handed an empty list.
#[tokio::test]
async fn an_entirely_unclassified_portfolio_gets_one_unclassified_segment_not_an_empty_list() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let security = insert_security(&w, Sec::classified()).await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let segments = by(&s, "asset_class").await;

    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].id, UNCLASSIFIED);
    assert_eq!(segments[0].amount.amount(), dec("1000"));
    assert_near(segments[0].weight, "100", "0.01", "weight");
}

// Cash is liquidity and a cash sub-class, but it has no sector and no region; putting it in one would
// invent an exposure the family does not have.
#[tokio::test]
async fn cash_lands_in_liquidity_by_asset_class_and_in_unclassified_by_sector() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "USD").await;
    let s = statement(&w).await;

    let by_class = by(&s, "asset_class").await;
    let by_sector = by(&s, "sector").await;
    let by_sub_class = by(&s, "asset_sub_class").await;
    let by_region = by(&s, "region").await;

    assert_eq!(amount(&by_class, "liquidity"), dec("1000"));
    assert_eq!(amount(&by_sub_class, "cash"), dec("1000"));
    assert_eq!(
        amount(&by_sector, UNCLASSIFIED),
        dec("1000"),
        "cash was given a sector it does not have"
    );
    assert_eq!(
        amount(&by_region, UNCLASSIFIED),
        dec("1000"),
        "cash was given a region it does not have"
    );
}

// A non-primary-currency cash POSITION is a real holding (Security.cash_for creates one per currency)
// and its classification columns may be empty. Reading the column alone would file it under
// Unclassified while the account's own cash sits under Liquidity.
#[tokio::test]
async fn a_cash_holding_is_liquidity_whatever_its_classification_columns_say() {
    let w = world().await;
    let account = investment_account(&w, "2000", "0", "USD").await;
    let cash = cash_security(&w, &format!("CASH-EUR-{}", Uuid::new_v4().simple())).await;
    holding_row(&w, Row::new(account, cash, "1", "2000", "2000", "USD")).await;
    let s = statement(&w).await;

    let by_class = by(&s, "asset_class").await;
    let by_sub = by(&s, "asset_sub_class").await;

    assert_eq!(
        amount(&by_class, "liquidity"),
        dec("2000"),
        "a cash holding was filed as Unclassified"
    );
    assert_eq!(amount(&by_sub, "cash"), dec("2000"));
    let positions = children(&s, "asset_class", "liquidity", None).await;
    assert_eq!(
        amount(&positions, "cash"),
        dec("2000"),
        "the drill-down disagrees with the grouping"
    );
}

#[tokio::test]
async fn allocation_groups_by_sector_and_region_from_the_securitys_own_columns() {
    let w = world().await;
    let account = investment_account(&w, "2000", "0", "USD").await;
    let tech = insert_security(
        &w,
        Sec::classified()
            .sector("Technology")
            .region("north_america"),
    )
    .await;
    let bank = insert_security(&w, Sec::classified().sector("Financials").region("europe")).await;
    holding_row(&w, Row::new(account, tech, "1", "1500", "1500", "USD")).await;
    holding_row(&w, Row::new(account, bank, "1", "500", "500", "USD")).await;
    let s = statement(&w).await;

    let by_sector = by(&s, "sector").await;
    let by_region = by(&s, "region").await;

    assert_eq!(amount(&by_sector, "Technology"), dec("1500"));
    assert_eq!(amount(&by_sector, "Financials"), dec("500"));
    assert_eq!(amount(&by_region, "north_america"), dec("1500"));
    assert_eq!(amount(&by_region, "europe"), dec("500"));
}

#[tokio::test]
async fn a_partly_classified_portfolio_reports_both_the_classified_and_the_rest() {
    let w = world().await;
    let account = investment_account(&w, "2000", "0", "USD").await;
    let known = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    let unknown = insert_security(&w, Sec::classified()).await;
    holding_row(&w, Row::new(account, known, "1", "1500", "1500", "USD")).await;
    holding_row(&w, Row::new(account, unknown, "1", "500", "500", "USD")).await;
    let s = statement(&w).await;

    let segments = by(&s, "asset_class").await;

    assert_eq!(amount(&segments, "equity"), dec("1500"));
    assert_eq!(amount(&segments, UNCLASSIFIED), dec("500"));
    let total: Decimal = segments.iter().map(|x| x.weight).sum();
    assert_near(total, "100", "0.02", "weights must still sum to 100");
}

// The drill-down: asset class -> sub-class -> holdings.
#[tokio::test]
async fn an_asset_class_expands_to_its_sub_classes_and_a_sub_class_to_its_holdings() {
    let w = world().await;
    let account = investment_account(&w, "3000", "0", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    let etf = insert_security(&w, Sec::classified().class("equity").sub("etf")).await;
    holding_row(&w, Row::new(account, stock, "1", "2000", "2000", "USD")).await;
    holding_row(&w, Row::new(account, etf, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let sub_classes = children(&s, "asset_class", "equity", None).await;

    let mut ids: Vec<&str> = sub_classes.iter().map(|x| x.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["etf", "stock"]);
    assert_eq!(amount(&sub_classes, "stock"), dec("2000"));
    assert_eq!(amount(&sub_classes, "etf"), dec("1000"));

    let holdings = children(&s, "asset_sub_class", "stock", None).await;

    assert_eq!(holdings.len(), 1);
    assert_eq!(holdings[0].amount.amount(), dec("2000"));
}

// Expanding Liquidity has to show the cash, or the children contradict the parent row's amount.
#[tokio::test]
async fn liquidity_expands_to_the_account_cash_it_is_made_of() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "USD").await;
    let s = statement(&w).await;

    let rows = children(&s, "asset_class", "liquidity", None).await;

    assert_eq!(amount(&rows, "cash"), dec("1000"));
}

// The bottom row under Cash lists the account cash its parent counts as ONE position: two accounts'
// cash is one exposure. Asked with and without a parent, because Cash is reached both from Liquidity
// and directly.
#[tokio::test]
async fn two_accounts_cash_is_one_position_under_cash() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "USD").await;
    investment_account(&w, "500", "500", "USD").await;
    let s = statement(&w).await;

    for parent in [None, Some("liquidity")] {
        let rows = children(&s, "asset_sub_class", "cash", parent).await;
        let ids: Vec<&str> = rows.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(
            ids,
            ["cash"],
            "parent={parent:?}: account cash was not one position"
        );
        assert_eq!(
            rows[0].amount.amount(),
            dec("1500"),
            "parent={parent:?}: not both accounts' cash"
        );
        assert_eq!(rows[0].name, cash_label());
    }
}

// Cash held in another currency converts into the family currency at every level that counts it.
#[tokio::test]
async fn account_cash_in_another_currency_converts_at_every_level() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let s = statement(&w).await;

    let liquidity = by(&s, "asset_class").await;
    let cash_sub = children(&s, "asset_class", "liquidity", None).await;
    let position = children(&s, "asset_sub_class", "cash", Some("liquidity")).await;

    let levels = [
        find(&liquidity, "liquidity").unwrap(),
        find(&cash_sub, "cash").unwrap(),
    ];
    for (level, segment) in levels.iter().enumerate() {
        assert_eq!(
            segment.amount.amount(),
            dec("1100"),
            "level {level}: EUR cash was not converted"
        );
    }
    assert_eq!(position.len(), 1);
    assert_eq!(
        position[0].amount.amount(),
        dec("1100"),
        "level 2: EUR cash was not converted"
    );
}

// The parent counts each account's cash only where it is positive, so the child does too.
#[tokio::test]
async fn negative_account_cash_is_left_out_below_as_above() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "USD").await;
    let margin = investment_account(&w, "0", "-500", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(&w, Row::new(margin, stock, "1", "500", "500", "USD")).await;
    let s = statement(&w).await;

    let parent = children(&s, "asset_class", "liquidity", None).await;
    let rows = children(&s, "asset_sub_class", "cash", Some("liquidity")).await;

    assert_eq!(
        amount(&parent, "cash"),
        dec("1000"),
        "precondition: the parent counts positive cash only"
    );
    let child_amounts: Vec<Decimal> = rows.iter().map(|r| r.amount.amount()).collect();
    assert_eq!(
        child_amounts,
        [dec("1000")],
        "the child cash row disagreed with its parent"
    );
}

// Account cash sits on Liquidity/Cash only.
#[tokio::test]
async fn account_cash_is_not_listed_under_a_cash_sub_class_reached_from_another_asset_class() {
    let w = world().await;
    investment_account(&w, "1000", "1000", "USD").await;
    let s = statement(&w).await;

    assert!(
        !children(&s, "asset_sub_class", "cash", Some("liquidity"))
            .await
            .is_empty(),
        "precondition: the cash is listed under Liquidity/Cash"
    );
    assert!(
        children(&s, "asset_sub_class", "cash", Some("equity"))
            .await
            .is_empty(),
        "account cash was filed under equity"
    );
    assert!(
        children(&s, "asset_sub_class", "stock", Some("liquidity"))
            .await
            .is_empty(),
        "account cash was listed outside the cash sub-class"
    );
}

// One security held in a USD and a EUR account is one position of its whole family-currency value.
#[tokio::test]
async fn a_security_held_in_two_accounts_and_two_currencies_is_one_row_of_the_summed_value() {
    let w = world().await;
    let usd = investment_account(&w, "1000", "0", "USD").await;
    let eur = investment_account(&w, "1000", "0", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let etf = insert_security(&w, Sec::classified().class("equity").sub("etf")).await;
    holding_row(&w, Row::new(usd, etf, "1", "1000", "1000", "USD")).await;
    holding_row(&w, Row::new(eur, etf, "1", "1000", "1000", "EUR")).await;
    let s = statement(&w).await;

    let rows = children(&s, "asset_sub_class", "etf", Some("equity")).await;

    let ids: Vec<Uuid> = rows.iter().map(|r| r.id.parse().unwrap()).collect();
    assert_eq!(ids, [etf], "the security was listed once per account");
    assert_near(
        rows[0].amount.amount(),
        "2100",
        "0.0001",
        "1,000 USD plus 1,000 EUR at 1.1 is 2,100",
    );
    assert_near(rows[0].weight, "100", "0.01", "weight");
}

// At every level, each bucket's children add up to the bucket, from both entry points of the ladder.
#[tokio::test]
async fn every_allocation_level_sums_to_the_bucket_above_it() {
    let w = world().await;
    let first = investment_account(&w, "3000", "700", "USD").await;
    let second = investment_account(&w, "1000", "300", "USD").await;
    investment_account(&w, "0", "-200", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    let bond = insert_security(&w, Sec::classified().class("fixed_income").sub("bond")).await;
    let cash = cash_security(&w, &format!("CASH-EUR-{}", Uuid::new_v4().simple())).await;
    holding_row(&w, Row::new(first, stock, "1", "1200", "1200", "USD")).await;
    holding_row(&w, Row::new(second, stock, "1", "400", "400", "USD")).await;
    holding_row(&w, Row::new(first, bond, "1", "800", "800", "USD")).await;
    holding_row(&w, Row::new(first, cash, "1", "300", "300", "USD")).await;
    let s = statement(&w).await;

    for klass in by(&s, "asset_class").await {
        let subs = children(&s, "asset_class", &klass.id, None).await;
        assert_near(
            subs.iter().map(|x| x.amount.amount()).sum(),
            &klass.amount.amount().to_string(),
            "0.0001",
            &format!("{}'s sub-classes did not sum to it", klass.id),
        );
        for sub in &subs {
            let positions = children(&s, "asset_sub_class", &sub.id, Some(klass.id.as_str())).await;
            assert_near(
                positions.iter().map(|p| p.amount.amount()).sum(),
                &sub.amount.amount().to_string(),
                "0.0001",
                &format!("{}/{}'s positions did not sum to it", klass.id, sub.id),
            );
            let ids: HashSet<&str> = positions.iter().map(|p| p.id.as_str()).collect();
            assert_eq!(
                ids.len(),
                positions.len(),
                "{}/{} listed a position twice",
                klass.id,
                sub.id
            );
        }
    }

    for sub in by(&s, "asset_sub_class").await {
        let positions = children(&s, "asset_sub_class", &sub.id, None).await;
        assert_near(
            positions.iter().map(|p| p.amount.amount()).sum(),
            &sub.amount.amount().to_string(),
            "0.0001",
            &format!(
                "{}'s positions did not sum to it from the sub-class grouping",
                sub.id
            ),
        );
    }
}

// Negative control: with no account cash and each security in one account, the bottom level is the
// holdings as they are, row for row.
#[tokio::test]
async fn a_portfolio_with_no_account_cash_and_one_holding_per_security_lists_its_holdings_unchanged()
 {
    let w = world().await;
    let account = investment_account(&w, "3000", "0", "USD").await;
    let big = insert_security(
        &w,
        Sec::classified().name("Big").class("equity").sub("stock"),
    )
    .await;
    let small = insert_security(
        &w,
        Sec::classified().name("Small").class("equity").sub("stock"),
    )
    .await;
    holding_row(&w, Row::new(account, big, "1", "2000", "2000", "USD")).await;
    holding_row(&w, Row::new(account, small, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let rows = children(&s, "asset_sub_class", "stock", Some("equity")).await;

    let got: Vec<(String, String, Decimal, Decimal)> = rows
        .iter()
        .map(|r| (r.id.clone(), r.name.clone(), r.amount.amount(), r.weight))
        .collect();
    assert_eq!(
        got,
        [
            (
                big.to_string(),
                "Big".to_string(),
                dec("2000"),
                dec("66.67")
            ),
            (
                small.to_string(),
                "Small".to_string(),
                dec("1000"),
                dec("33.33")
            ),
        ]
    );
    assert!(
        children(&s, "asset_sub_class", "cash", Some("liquidity"))
            .await
            .is_empty(),
        "a cash position appeared with no cash to show"
    );
}

// A sector has no sub-sector here, and inventing one would be a different chart.
#[tokio::test]
async fn the_groupings_that_do_not_nest_return_no_children() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let security = insert_security(
        &w,
        Sec::classified()
            .sector("Technology")
            .region("north_america"),
    )
    .await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    for grouping in ["sector", "region", "currency", "account", "security"] {
        assert!(
            children(&s, grouping, "Technology", None).await.is_empty(),
            "{grouping} invented a child level"
        );
    }
}

// A sub-class name is not unique across asset classes, so the bottom level is scoped to the branch
// it hangs from.
#[tokio::test]
async fn an_unclassified_sub_class_opens_onto_its_own_asset_class_only() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    // asset_class set, asset_sub_class left blank: UNCLASSIFIED in both classes.
    let share = insert_security(&w, Sec::classified().ticker("UEQ1").class("equity")).await;
    let bond = insert_security(&w, Sec::classified().ticker("UFI1").class("fixed_income")).await;
    holding_row(&w, Row::new(account, share, "1", "600", "600", "USD")).await;
    holding_row(&w, Row::new(account, bond, "1", "400", "400", "USD")).await;
    let s = statement(&w).await;

    let rows = children(&s, "asset_sub_class", UNCLASSIFIED, Some("equity")).await;

    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    assert_eq!(
        ids,
        [share.to_string()],
        "fixed income's unclassified position leaked into equity's"
    );
    assert_eq!(
        rows.iter().map(|r| r.amount.amount()).sum::<Decimal>(),
        dec("600")
    );
}

// A corrupt negative amount is excluded before anything sums, at every level.
#[tokio::test]
async fn a_corrupt_negative_holding_is_excluded_at_every_level_not_just_the_bottom() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let good = insert_security(
        &w,
        Sec::classified()
            .ticker("POS1")
            .class("equity")
            .sub("stock"),
    )
    .await;
    let bad = insert_security(
        &w,
        Sec::classified()
            .ticker("NEG1")
            .class("equity")
            .sub("stock"),
    )
    .await;
    holding_row(&w, Row::new(account, good, "1", "1000", "1000", "USD")).await;
    let corrupt = holding_row(&w, Row::new(account, bad, "1", "500", "500", "USD")).await;
    // Holding validates a non-negative amount; a write that skips validation is the only way one lands.
    set_holding_amount(&w, corrupt, "-500").await;
    let s = statement(&w).await;

    let top = by(&s, "asset_class").await;
    let parent = children(&s, "asset_class", "equity", None).await;
    let bottom = children(&s, "asset_sub_class", "stock", Some("equity")).await;

    assert_eq!(
        amount(&top, "equity"),
        dec("1000"),
        "the top-level segment netted the corrupt row in"
    );
    assert_eq!(
        amount(&parent, "stock"),
        dec("1000"),
        "the negative row netted against the good one a level up"
    );
    assert_eq!(
        bottom.iter().map(|r| r.amount.amount()).sum::<Decimal>(),
        dec("1000")
    );
    let ids: Vec<String> = bottom.iter().map(|r| r.id.clone()).collect();
    assert_eq!(
        ids,
        [good.to_string()],
        "the corrupt position was still listed"
    );
}

#[tokio::test]
async fn every_allocation_grouping_measures_the_same_portfolio() {
    let w = world().await;
    // One account holding securities plus cash, and one all-cash account.
    let mixed = investment_account(&w, "10000", "2000", "USD").await;
    investment_account(&w, "3000", "3000", "USD").await;
    let security =
        insert_security(&w, Sec::plain().ticker("T-MEASURE").name("Test security")).await;
    holding_row(&w, Row::new(mixed, security, "80", "100", "8000", "USD")).await;
    let s = statement(&w).await;

    let portfolio = s.portfolio_value().await.unwrap();
    for grouping in ALLOCATION_GROUPINGS {
        let segments = by(&s, grouping).await;
        let weights: Decimal = segments.iter().map(|x| x.weight).sum();
        assert_near(
            weights,
            "100",
            "0.01",
            &format!("{grouping} weights must sum to 100"),
        );
        let total: Decimal = segments.iter().map(|x| x.amount.amount()).sum();
        assert_eq!(
            total, portfolio,
            "{grouping} must add up to the portfolio value"
        );
    }
}

// A balance no holding accounts for and no cash_balance explains is cash in every grouping.
#[tokio::test]
async fn every_grouping_sums_to_the_same_total_when_an_account_has_a_balance_and_no_holdings() {
    let w = world().await;
    let coherent = investment_account(&w, "3000", "1000", "USD").await;
    crypto_account(&w, "10000", "0", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(&w, Row::new(coherent, stock, "1", "2000", "2000", "USD")).await;
    let s = statement(&w).await;

    assert_every_grouping_and_level_sums_to(&s, "13000").await;
}

// The adapter default writes cash_balance = balance. The holdings must not then be counted twice.
#[tokio::test]
async fn a_cash_balance_that_is_the_whole_balance_is_not_counted_twice() {
    let w = world().await;
    let account = investment_account(&w, "1500", "0", "USD").await;
    set_cash_balance(&w, account, "1500").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(&w, Row::new(account, stock, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    assert_every_grouping_and_level_sums_to(&s, "1500").await;
}

// 1,000 EUR at 1.1 is 1,100 USD, less a 550 USD position: 550 USD of cash. The position is
// provider-held, since a manual holding in another currency than its account's is not current.
#[tokio::test]
async fn account_cash_is_the_residual_converted_per_account() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let provider = coinstats_link(&w, account, "EUR").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(
        &w,
        Row::new(account, stock, "1", "550", "550", "USD").provider(provider),
    )
    .await;
    let s = statement(&w).await;

    let liquidity = by(&s, "asset_class").await;
    let cash_sub = children(&s, "asset_class", "liquidity", None).await;
    let position = children(&s, "asset_sub_class", "cash", Some("liquidity")).await;

    assert_near(amount(&liquidity, "liquidity"), "550", "0.0001", "level 0");
    assert_near(amount(&cash_sub, "cash"), "550", "0.0001", "level 1");
    assert_near(amount(&position, "cash"), "550", "0.0001", "level 2");
    let account_rows = by(&s, "account").await;
    assert_eq!(account_rows.len(), 1);
    assert_near(
        account_rows[0].amount.amount(),
        "1100",
        "0.0001",
        "the account",
    );
}

// The security grouping's Cash row, the kind grouping's cash and the Cash sub-class are one figure.
// The third account sits below its holdings, so a global residual would disagree with the per-account rule.
#[tokio::test]
async fn the_security_groupings_cash_row_is_the_same_cash_every_grouping_files() {
    let w = world().await;
    let first = investment_account(&w, "3000", "1000", "USD").await;
    investment_account(&w, "500", "500", "USD").await;
    let margin = investment_account(&w, "800", "-200", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(&w, Row::new(first, stock, "1", "2000", "2000", "USD")).await;
    holding_row(&w, Row::new(margin, stock, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    assert_eq!(s.account_cash_total().await.unwrap(), dec("1500"));
    let security_cash = by(&s, "security").await;
    let kind_cash = by(&s, "kind").await;
    let sub_class_cash = by(&s, "asset_sub_class").await;
    for (index, segments) in [security_cash, kind_cash, sub_class_cash]
        .iter()
        .enumerate()
    {
        assert_eq!(
            amount(segments, "cash"),
            dec("1500"),
            "segment {index} did not file the account cash"
        );
    }
}

// Margin in one account cannot net against cash in another: A is 200 below its holdings, B is 500
// above, so the cash is 500, not 300, and the portfolio is 2,500.
#[tokio::test]
async fn an_account_below_its_holdings_contributes_no_cash_and_offsets_no_other_accounts_cash() {
    let w = world().await;
    margin_case(&w).await;
    let s = statement(&w).await;

    assert_eq!(amount(&by(&s, "asset_sub_class").await, "cash"), dec("500"));
    assert_eq!(amount(&by(&s, "security").await, "cash"), dec("500"));
    assert_every_grouping_and_level_sums_to(&s, "2500").await;

    for grouping in ALLOCATION_GROUPINGS {
        assert!(
            by(&s, grouping)
                .await
                .iter()
                .all(|x| x.amount.amount() > Decimal::ZERO),
            "{grouping} has a non-positive segment"
        );
    }
}

// The control: balances equal holdings plus cash_balance everywhere, so every grouping is what either
// source gives.
#[tokio::test]
async fn a_coherent_portfolio_is_unchanged() {
    let w = world().await;
    let first = investment_account(&w, "3000", "1000", "USD").await;
    investment_account(&w, "500", "500", "USD").await;
    let stock = insert_security(
        &w,
        Sec::classified()
            .ticker("STK646")
            .name("Stock")
            .class("equity")
            .sub("stock")
            .sector("Technology")
            .region("north_america"),
    )
    .await;
    let bond = insert_security(
        &w,
        Sec::classified()
            .ticker("BND646")
            .name("Bond")
            .class("fixed_income")
            .sub("bond"),
    )
    .await;
    holding_row(&w, Row::new(first, stock, "1", "1200", "1200", "USD")).await;
    holding_row(&w, Row::new(first, bond, "1", "800", "800", "USD")).await;
    let s = statement(&w).await;

    let figures = |rows: &[AllocationSegment]| -> Vec<(String, Decimal, Decimal)> {
        rows.iter()
            .map(|r| (r.id.clone(), r.amount.amount(), r.weight))
            .collect()
    };
    let accounts = by(&s, "account").await;
    let account_ids: Vec<String> = accounts.iter().map(|x| x.id.clone()).collect();
    assert_eq!(account_ids[0], first.to_string());

    // The security grouping ranks its Cash row by value with the securities.
    assert_eq!(
        figures(&by(&s, "security").await),
        [
            ("cash".to_string(), dec("1500"), dec("42.86")),
            (stock.to_string(), dec("1200"), dec("34.29")),
            (bond.to_string(), dec("800"), dec("22.86")),
        ]
    );
    assert_eq!(
        figures(&by(&s, "asset_class").await),
        [
            ("liquidity".to_string(), dec("1500"), dec("42.86")),
            ("equity".to_string(), dec("1200"), dec("34.29")),
            ("fixed_income".to_string(), dec("800"), dec("22.86")),
        ]
    );
    assert_eq!(
        figures(&by(&s, "sector").await),
        [
            (UNCLASSIFIED.to_string(), dec("2300"), dec("65.71")),
            ("Technology".to_string(), dec("1200"), dec("34.29")),
        ]
    );
    assert_eq!(
        figures(&accounts),
        [
            (first.to_string(), dec("3000"), dec("85.71")),
            (account_ids[1].clone(), dec("500"), dec("14.29")),
        ]
    );
    assert_eq!(
        figures(&by(&s, "kind").await),
        [
            ("standard".to_string(), dec("2000"), dec("57.14")),
            ("cash".to_string(), dec("1500"), dec("42.86")),
        ]
    );
    assert_eq!(
        figures(&by(&s, "currency").await),
        [("USD".to_string(), dec("3500"), dec("100"))]
    );
    let top_rows = s.top_holdings(5).await.unwrap();
    let top: Vec<(&str, Decimal)> = top_rows
        .iter()
        .map(|h| (h.ticker(), h.weight.unwrap()))
        .collect();
    assert_eq!(top, [("STK646", dec("34.29")), ("BND646", dec("22.86"))]);
    assert_every_grouping_and_level_sums_to(&s, "3500").await;
}

// A stale zero balance beside real holdings: the account shows its holdings rather than dropping out
// of the account grouping, and there is no cash.
#[tokio::test]
async fn a_stale_zero_balance_keeps_the_account_in_the_account_grouping() {
    let w = world().await;
    let account = investment_account(&w, "0", "0", "USD").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    holding_row(&w, Row::new(account, stock, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let rows: Vec<(String, Decimal)> = by(&s, "account")
        .await
        .iter()
        .map(|x| (x.id.clone(), x.amount.amount()))
        .collect();
    assert_eq!(rows, [(account.to_string(), dec("1000"))]);
    assert!(find(&by(&s, "kind").await, "cash").is_none());
    assert!(find(&by(&s, "security").await, "cash").is_none());
    assert_every_grouping_and_level_sums_to(&s, "1000").await;
}

// The mixed case again: a security's weight is its share of the whole, in top_holdings and in the
// allocation alike: 1,000 of 2,500 is 40%.
#[tokio::test]
async fn top_holdings_and_allocation_share_the_denominator_in_the_mixed_case() {
    let w = world().await;
    let (first, _) = margin_case(&w).await;
    let s = statement(&w).await;

    let top = s
        .top_holdings(5)
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.security.as_ref().map(|x| x.id) == Some(first))
        .unwrap();
    let allocated = find(&by(&s, "security").await, &first.to_string())
        .cloned()
        .unwrap();

    assert_near(top.weight.unwrap(), "40", "0.001", "top weight");
    assert_eq!(top.weight, Some(allocated.weight));
}

// Each grouping must answer from its own column: one security with all four columns set.
#[tokio::test]
async fn every_classification_grouping_is_reachable_through_allocation_by() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let security = insert_security(
        &w,
        Sec::classified()
            .class("equity")
            .sub("stock")
            .sector("Technology")
            .region("north_america"),
    )
    .await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let expected = [
        ("asset_class", "equity"),
        ("asset_sub_class", "stock"),
        ("sector", "Technology"),
        ("region", "north_america"),
    ];
    for (grouping, bucket) in expected {
        assert!(ALLOCATION_GROUPINGS.contains(&grouping));
        let ids: Vec<String> = by(&s, grouping)
            .await
            .iter()
            .map(|x| x.id.clone())
            .collect();
        assert_eq!(ids, [bucket], "{grouping} did not group by its own column");
    }
}

#[tokio::test]
async fn allocation_by_groups_the_portfolio_by_account_currency_and_kind_with_weights_summing_to_100()
 {
    let w = world().await;
    let usd = investment_account(&w, "3000", "1000", "USD").await;
    let eur = investment_account(&w, "2000", "-50", "EUR").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let stock = named_security(&w, "AAPL", "Apple").await;
    let coin = insert_security(
        &w,
        Sec::plain().ticker("BTCUSD").name("Bitcoin").mic("BNCX"),
    )
    .await;
    let cash = cash_for(&w, eur).await;
    holding_row(&w, Row::new(usd, stock, "10", "100", "1000", "USD")).await;
    holding_row(&w, Row::new(usd, coin, "1", "1000", "1000", "USD")).await;
    holding_row(&w, Row::new(eur, stock, "5", "200", "1000", "EUR")).await;
    holding_row(&w, Row::new(eur, cash, "500", "1", "500", "EUR")).await;
    let s = statement(&w).await;

    let by_account = by(&s, "account").await;
    let ids: Vec<String> = by_account.iter().map(|x| x.id.clone()).collect();
    assert_eq!(ids, [usd.to_string(), eur.to_string()]);
    assert_eq!(by_account[0].amount.amount(), dec("3000"));
    let total: Decimal = by_account.iter().map(|x| x.weight).sum();
    assert_near(total, "100", "0.01", "account weights");

    // Account cash is balance less holdings, not cash_balance: the EUR account's 2,000 less its 1,500
    // of holdings is 500 EUR of cash. USD: 3000; EUR: (1000 + 500 + 500) * 1.1 = 2200.
    let by_currency = by(&s, "currency").await;
    let ids: Vec<&str> = by_currency.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["USD", "EUR"]);
    assert_eq!(by_currency[0].amount.amount(), dec("3000"));
    assert_near(by_currency[1].amount.amount(), "2200", "0.001", "EUR");
    let total: Decimal = by_currency.iter().map(|x| x.weight).sum();
    assert_near(total, "100", "0.01", "currency weights");

    // standard: 1000 + 1100; cash: 1000 USD account cash + 550 EUR cash security + 550 EUR account
    // cash; crypto: 1000.
    let by_kind = by(&s, "kind").await;
    let mut kinds: Vec<&str> = by_kind.iter().map(|x| x.id.as_str()).collect();
    kinds.sort();
    assert_eq!(kinds, ["cash", "crypto", "standard"]);
    assert_near(amount(&by_kind, "standard"), "2100", "0.001", "standard");
    assert_near(amount(&by_kind, "cash"), "2100", "0.001", "cash");
    assert_near(amount(&by_kind, "crypto"), "1000", "0.001", "crypto");
    let total: Decimal = by_kind.iter().map(|x| x.weight).sum();
    assert_near(total, "100", "0.01", "kind weights");
}

// Each position grouping cuts one portfolio three ways, so each must add up to the same money. Cash
// goes where each grouping files it: inside its account, under its account's currency, and under the
// cash kind.
#[tokio::test]
async fn account_currency_and_kind_each_sum_to_the_portfolio_with_cash_where_each_files_it() {
    let w = world().await;
    let usd = investment_account(&w, "2500", "500", "USD").await;
    let eur = investment_account(&w, "1200", "200", "EUR").await;
    investment_account(&w, "0", "-100", "USD").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let stock = insert_security(&w, Sec::classified().class("equity").sub("stock")).await;
    let coin = insert_security(
        &w,
        Sec::plain().ticker("BTCUSD").name("Bitcoin").mic("BNCX"),
    )
    .await;
    let euro_cash = cash_for(&w, eur).await;
    holding_row(&w, Row::new(usd, stock, "1", "1500", "1500", "USD")).await;
    holding_row(&w, Row::new(usd, coin, "1", "500", "500", "USD")).await;
    holding_row(&w, Row::new(eur, stock, "1", "800", "800", "EUR")).await;
    holding_row(&w, Row::new(eur, euro_cash, "200", "1", "200", "EUR")).await;
    let s = statement(&w).await;

    let figures = |rows: &[AllocationSegment]| -> Vec<(String, Decimal)> {
        rows.iter()
            .map(|r| (r.id.clone(), round2(r.amount.amount())))
            .collect()
    };
    // Each account at its balance: USD 1500 + 500 + 500 cash; EUR (800 + 200 + 200) * 1.1.
    assert_eq!(
        figures(&by(&s, "account").await),
        [
            (usd.to_string(), dec("2500")),
            (eur.to_string(), dec("1320"))
        ]
    );
    // The two-account stock splits by the currency each position is priced in.
    assert_eq!(
        figures(&by(&s, "currency").await),
        [
            ("USD".to_string(), dec("2500")),
            ("EUR".to_string(), dec("1320"))
        ]
    );
    // The EUR stock is one standard figure (1500 + 880); cash is the euro cash security (220) plus both
    // accounts' positive cash (500 + 220).
    assert_eq!(
        figures(&by(&s, "kind").await),
        [
            ("standard".to_string(), dec("2380")),
            ("cash".to_string(), dec("940")),
            ("crypto".to_string(), dec("500")),
        ]
    );

    let portfolio: Decimal = by(&s, "asset_class")
        .await
        .iter()
        .map(|x| x.amount.amount())
        .sum();
    assert_near(
        portfolio,
        "3820",
        "0.001",
        "precondition: the classification grouping measures the whole portfolio",
    );
    assert_near(
        s.portfolio_value().await.unwrap(),
        &portfolio.to_string(),
        "0.001",
        "portfolio value",
    );
    for grouping in ["security", "account", "currency", "kind"] {
        let segments = by(&s, grouping).await;
        let total: Decimal = segments.iter().map(|x| x.amount.amount()).sum();
        assert_near(
            total,
            &portfolio.to_string(),
            "0.001",
            &format!("{grouping} did not add up to the portfolio"),
        );
        let weights: Decimal = segments.iter().map(|x| x.weight).sum();
        assert_near(
            weights,
            "100",
            "0.01",
            &format!("{grouping} weights must sum to 100"),
        );
        assert!(
            children(&s, grouping, &segments[0].id, None)
                .await
                .is_empty(),
            "{grouping} invented a child level"
        );
    }
}

fn round2(value: Decimal) -> Decimal {
    kernel::money::round(value, 2)
}

// The currency grouping is the currency a position is priced in, not the currency of the account
// holding it. Only a provider's import keeps a row priced in another currency current.
#[tokio::test]
async fn a_position_priced_in_another_currency_than_its_account_groups_under_its_own_currency() {
    let w = world().await;
    let account = investment_account(&w, "1600", "500", "USD").await;
    let provider = coinstats_link(&w, account, "USD").await;
    w.exchange_rate(today(), "EUR", "USD", "1.1").await;
    let asml = insert_security(&w, Sec::classified().ticker("ASML1")).await;
    holding_row(
        &w,
        Row::new(account, asml, "2", "500", "1000", "EUR").provider(provider),
    )
    .await;
    let s = statement(&w).await;

    let rows: Vec<(String, Decimal)> = by(&s, "currency")
        .await
        .iter()
        .map(|x| (x.id.clone(), round2(x.amount.amount())))
        .collect();
    assert_eq!(
        rows,
        [
            ("EUR".to_string(), dec("1100")),
            ("USD".to_string(), dec("500"))
        ]
    );
}

// A negative amount is corrupt data and must not net against a good row before the grouping sums.
#[tokio::test]
async fn a_corrupt_negative_holding_nets_into_neither_the_currency_nor_the_kind_grouping() {
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    let good = insert_security(&w, Sec::classified().ticker("POS2")).await;
    let bad = insert_security(&w, Sec::classified().ticker("NEG2")).await;
    holding_row(&w, Row::new(account, good, "1", "1000", "1000", "USD")).await;
    let corrupt = holding_row(&w, Row::new(account, bad, "1", "500", "500", "USD")).await;
    set_holding_amount(&w, corrupt, "-500").await;
    let s = statement(&w).await;

    let currency: Vec<(String, Decimal)> = by(&s, "currency")
        .await
        .iter()
        .map(|x| (x.id.clone(), x.amount.amount()))
        .collect();
    let kind: Vec<(String, Decimal)> = by(&s, "kind")
        .await
        .iter()
        .map(|x| (x.id.clone(), x.amount.amount()))
        .collect();
    assert_eq!(currency, [("USD".to_string(), dec("1000"))]);
    assert_eq!(kind, [("standard".to_string(), dec("1000"))]);
}

// The security grouping is #allocation as segments: one per security, keyed by its id, and the cash
// row keyed `cash`.
#[tokio::test]
async fn allocation_by_security_is_the_allocation_roll_up_cash_row_included() {
    let w = world().await;
    let account = investment_account(&w, "1500", "500", "USD").await;
    let security = insert_security(&w, Sec::classified().name("Held").class("equity")).await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let segments = by(&s, "security").await;

    let got: Vec<(String, String, Decimal, Decimal)> = segments
        .iter()
        .map(|x| (x.id.clone(), x.name.clone(), x.amount.amount(), x.weight))
        .collect();
    assert_eq!(
        got,
        [
            (
                security.to_string(),
                "Held".to_string(),
                dec("1000"),
                dec("66.67")
            ),
            ("cash".to_string(), cash_label(), dec("500"), dec("33.33")),
        ]
    );
}

// Segments are sorted largest first in every grouping, so cash larger than a holding ranks above it.
#[tokio::test]
async fn the_security_grouping_ranks_the_cash_row_by_size() {
    let w = world().await;
    let account = investment_account(&w, "4000", "3000", "USD").await;
    let security = insert_security(&w, Sec::classified().name("Held").class("equity")).await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let allocation = s.allocation().await.unwrap();
    let order: Vec<String> = allocation
        .iter()
        .map(|row| {
            if row.is_cash() {
                "cash".to_string()
            } else {
                row.security.as_ref().unwrap().id.to_string()
            }
        })
        .collect();
    assert_eq!(
        order,
        [security.to_string(), "cash".to_string()],
        "precondition: allocation lists cash last"
    );

    let ranked: Vec<(String, Decimal)> = by(&s, "security")
        .await
        .iter()
        .map(|x| (x.id.clone(), x.amount.amount()))
        .collect();
    assert_eq!(
        ranked,
        [
            ("cash".to_string(), dec("3000")),
            (security.to_string(), dec("1000"))
        ]
    );
}

// An unknown or missing grouping is the security roll-up, so a grouping name taken from a query
// string cannot raise. (Sure's nil is the empty string here.)
#[tokio::test]
async fn an_unknown_or_missing_grouping_is_the_security_roll_up() {
    let w = world().await;
    let account = investment_account(&w, "1500", "500", "USD").await;
    let security = insert_security(&w, Sec::classified().class("equity")).await;
    holding_row(&w, Row::new(account, security, "1", "1000", "1000", "USD")).await;
    let s = statement(&w).await;

    let by_security: Vec<String> = by(&s, "security")
        .await
        .iter()
        .map(|x| x.id.clone())
        .collect();
    let by_class: Vec<String> = by(&s, "asset_class")
        .await
        .iter()
        .map(|x| x.id.clone())
        .collect();
    assert_ne!(by_security, by_class, "precondition: the groupings differ");

    for grouping in ["nonsense", ""] {
        let ids: Vec<String> = by(&s, grouping)
            .await
            .iter()
            .map(|x| x.id.clone())
            .collect();
        assert_eq!(
            ids, by_security,
            "{grouping:?} did not fall back to the security roll-up"
        );
    }
    assert_eq!(by_security.last().unwrap(), "cash");
}
