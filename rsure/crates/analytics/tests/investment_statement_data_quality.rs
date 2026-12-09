//! Port of the data-quality tests of `test/models/investment_statement_test.rb` (lines 2339-2619):
//! missing cost basis, stale prices, unhealthy providers and negative positions, in kind order.
//!
//! Skipped, because they need what is not ported yet:
//! - "flags missing cost basis, stale prices and unhealthy providers" (2339): a buy trade has to
//!   compute a cost basis by trade replay (WS-24).
//! - "flags a position that went below zero, with its account" (2380),
//!   "still flags a negative position that later recovered" (2393) and
//!   "flags a negative position with no holding left today" (2406): they build holdings with
//!   `Holding::Materializer` from trades (WS-24).
//! - "does not count old carried-forward prices as quotes" (2576): it runs `Security::Price::Importer`
//!   against a provider mock (WS-30).
//!
//! Adapted:
//! - "reads an as_of given as a time as its date" (2530): `as_of` is a `NaiveDate`, so the test asks
//!   about today's date.
//! - "orders one account's two holdings of a security by holding id" (2597) and "orders ties by
//!   security id, then account id" (2619): Sure's test hands the statement a reversed list with a
//!   Mocha stub. Here the holdings are provider-linked, so both currencies are current holdings, and
//!   only the order in which the statement returns them is checked.
//!
//! Added, not from Sure: `negative_position_is_listed_for_a_negative_holding_row` covers the
//! negative-position rule directly, since the skipped tests that exercised it need the materializer.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

#[path = "support/investment_alloc.rs"]
mod allocation_data;

use analytics::investment_statement::data_quality::{
    DataQualityIssue, DataQualityKind, IssueDetail, ProviderStatus,
};
use kernel::test_support::capture_sql;
use support::*;
use uuid::Uuid;

use allocation_data::*;
use investment::*;

type Summary = Vec<(DataQualityKind, String, IssueDetail)>;

fn summary(issues: &[DataQualityIssue]) -> Summary {
    issues
        .iter()
        .map(|issue| {
            (
                issue.kind,
                issue.security.ticker.clone(),
                issue.detail.clone(),
            )
        })
        .collect()
}

fn stale_summary(issues: &[DataQualityIssue]) -> Summary {
    summary(issues)
        .into_iter()
        .filter(|(kind, _, _)| *kind == DataQualityKind::StalePrice)
        .collect()
}

fn stale_tickers(issues: &[DataQualityIssue]) -> Vec<String> {
    issues
        .iter()
        .filter(|issue| issue.kind == DataQualityKind::StalePrice)
        .map(|issue| issue.security.ticker.clone())
        .collect()
}

#[tokio::test]
async fn data_quality_issues_issues_a_bounded_number_of_queries() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    for i in 0..6 {
        let security = insert_security(
            &w,
            Sec::plain()
                .ticker(&format!("Q{i}"))
                .name(&format!("Q {i}")),
        )
        .await;
        holding_row(&w, Row::new(account, security, "1", "10", "10", "USD")).await;
    }
    let s = statement(&w).await;
    s.current_holdings().await.unwrap();

    let (_, queries) = capture_sql(async { s.data_quality_issues(today()).await.unwrap() }).await;

    // The batched negative-position read and the latest prices, and nothing per holding.
    assert!(
        queries.len() <= 7,
        "expected the negative-position and latest-price queries only, got:\n{}",
        queries.join("\n")
    );
}

// With a securities provider configured, a healthy link is not flagged, so the provider kind lists
// exactly the unhealthy ones. A price exactly STALE_PRICE_AFTER_DAYS old is still fresh; one day older
// is stale.
#[tokio::test]
async fn data_quality_issues_flags_only_unhealthy_providers_from_the_staleness_boundary_in_kind_order()
 {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let as_of = today();
    let edge = insert_security(&w, Sec::plain().ticker("EDGE").name("Edge")).await;
    let older = insert_security(&w, Sec::plain().ticker("OLDER").name("Older")).await;
    let failing = insert_security(&w, Sec::plain().ticker("FAIL").name("Failing").failed(2)).await;
    let offline = insert_security(&w, Sec::plain().ticker("OFFL").name("Offline").offline()).await;
    let unbased = insert_security(&w, Sec::plain().ticker("UNB").name("Unbased")).await;

    quote(&w, edge, days_ago(5), "10").await;
    quote(&w, older, days_ago(6), "10").await;
    for security in [failing, offline, unbased] {
        quote(&w, security, as_of, "10").await;
    }
    for security in [edge, older, failing, offline] {
        holding_row(
            &w,
            Row::new(account, security, "1", "10", "10", "USD")
                .date(as_of)
                .basis_locked("8"),
        )
        .await;
    }
    holding_row(
        &w,
        Row::new(account, unbased, "1", "10", "10", "USD").date(as_of),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(as_of).await.unwrap();

    assert_eq!(
        summary(&issues),
        [
            (
                DataQualityKind::MissingCostBasis,
                "UNB".to_string(),
                IssueDetail::None
            ),
            (
                DataQualityKind::StalePrice,
                "OLDER".to_string(),
                IssueDetail::LastQuote(Some(days_ago(6)))
            ),
            (
                DataQualityKind::Provider,
                "FAIL".to_string(),
                IssueDetail::Provider(ProviderStatus::Stale)
            ),
            (
                DataQualityKind::Provider,
                "OFFL".to_string(),
                IssueDetail::Provider(ProviderStatus::Offline)
            ),
        ]
    );
}

// Staleness is measured against as_of, so a price dated after as_of must not make a past check look
// fresh. The same statement asked about today does see the newer price.
#[tokio::test]
async fn data_quality_issues_ignores_prices_dated_after_as_of() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let as_of = days_ago(20);
    let masked = insert_security(&w, Sec::plain().ticker("MASK").name("Masked")).await;
    let recent = insert_security(&w, Sec::plain().ticker("RCNT").name("Recent")).await;
    let later_only = insert_security(&w, Sec::plain().ticker("LATE").name("Later only")).await;

    quote(&w, masked, days_ago(26), "10").await;
    quote(&w, masked, days_from_now(-17), "10").await;
    quote(&w, recent, days_ago(21), "10").await;
    quote(&w, recent, days_from_now(-17), "10").await;
    quote(&w, later_only, today(), "10").await;
    for security in [masked, recent, later_only] {
        holding_row(
            &w,
            Row::new(account, security, "1", "10", "10", "USD").basis_locked("8"),
        )
        .await;
    }
    let s = statement(&w).await;

    let stale = s.data_quality_issues(as_of).await.unwrap();

    assert_eq!(
        stale_summary(&stale),
        [
            (
                DataQualityKind::StalePrice,
                "LATE".to_string(),
                IssueDetail::LastQuote(None)
            ),
            (
                DataQualityKind::StalePrice,
                "MASK".to_string(),
                IssueDetail::LastQuote(Some(days_ago(26)))
            ),
        ],
        "the price after as_of is ignored: MASK is stale from its earlier price, LATE has none on or before as_of, RCNT is fresh"
    );

    let today_stale = s.data_quality_issues(today()).await.unwrap();
    assert_eq!(
        stale_summary(&today_stale),
        [
            (
                DataQualityKind::StalePrice,
                "MASK".to_string(),
                IssueDetail::LastQuote(Some(days_from_now(-17)))
            ),
            (
                DataQualityKind::StalePrice,
                "RCNT".to_string(),
                IssueDetail::LastQuote(Some(days_from_now(-17)))
            ),
        ],
        "asked about today, the same statement reads the newer prices"
    );
}

// A provider that syncs holdings writes the position's price on the holding itself, often for a
// security with no price rows of its own. That holding's date is a real quote date.
#[tokio::test]
async fn data_quality_issues_counts_a_provider_priced_positions_own_date_as_a_price() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let as_of = today();
    let provider = coinstats_link(&w, account, "USD").await;
    let synced = insert_security(
        &w,
        Sec::plain().ticker("SYNC").name("Synced by the provider"),
    )
    .await;
    let manual = insert_security(&w, Sec::plain().ticker("MANU").name("No price at all")).await;
    holding_row(
        &w,
        Row::new(account, synced, "1", "123.45", "123.45", "USD")
            .date(as_of)
            .basis_locked("8")
            .provider(provider),
    )
    .await;
    let other = investment_account(&w, "5000", "0", "USD").await;
    holding_row(
        &w,
        Row::new(other, manual, "1", "10", "10", "USD")
            .date(as_of)
            .basis_locked("8"),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(as_of).await.unwrap();

    assert_eq!(
        stale_tickers(&issues),
        ["MANU"],
        "a holding the calculator priced is not a quote; the provider's is"
    );
}

// A security with no healthy provider is flagged as such; with no prices because of it, a second stale
// issue only repeats the same cause.
#[tokio::test]
async fn data_quality_issues_does_not_also_flag_a_price_as_stale_when_the_provider_is_the_cause() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let offline = insert_security(&w, Sec::plain().ticker("OFFL").name("Offline").offline()).await;
    holding_row(
        &w,
        Row::new(account, offline, "1", "10", "10", "USD").basis_locked("8"),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(today()).await.unwrap();

    assert_eq!(
        summary(&issues),
        [(
            DataQualityKind::Provider,
            "OFFL".to_string(),
            IssueDetail::Provider(ProviderStatus::Offline)
        )]
    );
}

// Adapted: as_of is a date here, so Sure's end-of-day time is today's date.
#[tokio::test]
async fn data_quality_issues_reads_an_as_of_given_as_a_time_as_its_date() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let fresh = insert_security(&w, Sec::plain().ticker("FRESH").name("Fresh")).await;
    quote(&w, fresh, today(), "10").await;
    holding_row(
        &w,
        Row::new(account, fresh, "1", "10", "10", "USD")
            .date(today())
            .basis_locked("8"),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(today()).await.unwrap();

    assert!(stale_summary(&issues).is_empty());
}

// A zero price is a placeholder, not a quote; the price importer skips it when it picks a price, and so
// does freshness.
#[tokio::test]
async fn data_quality_issues_ignores_zero_price_rows() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let as_of = today();
    let placeholder =
        insert_security(&w, Sec::plain().ticker("ZERO").name("Zero placeholder")).await;
    quote(&w, placeholder, days_ago(10), "10").await;
    quote(&w, placeholder, as_of, "0").await;
    holding_row(
        &w,
        Row::new(account, placeholder, "1", "10", "10", "USD")
            .date(as_of)
            .basis_locked("8"),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(as_of).await.unwrap();

    assert_eq!(
        stale_summary(&issues),
        [(
            DataQualityKind::StalePrice,
            "ZERO".to_string(),
            IssueDetail::LastQuote(Some(days_ago(10)))
        )]
    );
}

// The price importer carries the last quote forward through recent days and marks those rows
// provisional. Freshness is the last real quote, so a run of carried-forward rows does not hide an old one.
#[tokio::test]
async fn data_quality_issues_measures_freshness_from_real_quotes_not_carried_forward_ones() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let as_of = today();
    let carried = insert_security(&w, Sec::plain().ticker("CARRY").name("Carried forward")).await;
    quote(&w, carried, days_ago(10), "10").await;
    for days in 0..=2 {
        quote_with(&w, carried, days_ago(days), "10", true, true).await;
    }
    holding_row(
        &w,
        Row::new(account, carried, "1", "10", "10", "USD")
            .date(as_of)
            .basis_locked("8"),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(as_of).await.unwrap();

    assert_eq!(
        stale_summary(&issues),
        [(
            DataQualityKind::StalePrice,
            "CARRY".to_string(),
            IssueDetail::LastQuote(Some(days_ago(10)))
        )]
    );
}

// Adapted: Sure hands the statement a reversed list with a Mocha stub to show that the order does not
// depend on arrival. Here both currencies are provider-linked current holdings, so the forward order
// is checked against the holding ids.
#[tokio::test]
async fn data_quality_issues_orders_one_accounts_two_holdings_of_a_security_by_holding_id() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let provider = coinstats_link(&w, account, "USD").await;
    let security = insert_security(&w, Sec::plain().ticker("TWOCCY").name("Two currencies")).await;
    quote(&w, security, today(), "10").await;
    let mut ids = Vec::new();
    for currency in ["USD", "CAD"] {
        ids.push(
            holding_row(
                &w,
                Row::new(account, security, "1", "10", "10", currency).provider(provider),
            )
            .await,
        );
    }
    ids.sort();
    let s = statement(&w).await;

    let issues = s.data_quality_issues(today()).await.unwrap();
    let missing: Vec<Uuid> = issues
        .iter()
        .filter(|issue| {
            issue.kind == DataQualityKind::MissingCostBasis && issue.security.id == security
        })
        .filter_map(|issue| issue.holding_id)
        .collect();

    assert_eq!(missing, ids);
}

// Issues tied on kind and ticker come out in one order: by security id, then by account id.
// Adapted as above: the forward order only.
#[tokio::test]
async fn data_quality_issues_orders_ties_by_security_id_then_account_id() {
    let w = world().await;
    let first_account = investment_account(&w, "5000", "0", "USD").await;
    let second_account = investment_account(&w, "5000", "0", "USD").await;
    let shared = insert_security(&w, Sec::plain().ticker("TIE").name("Tied")).await;
    let dup_a = insert_security(&w, Sec::plain().ticker("DUP").name("Dup A").mic("XNAS")).await;
    let dup_b = insert_security(&w, Sec::plain().ticker("DUP").name("Dup B").mic("XNYS")).await;
    quote(&w, shared, today(), "10").await;
    for account in [first_account, second_account] {
        holding_row(&w, Row::new(account, shared, "1", "10", "10", "USD")).await;
    }
    for security in [dup_a, dup_b] {
        holding_row(
            &w,
            Row::new(first_account, security, "1", "10", "10", "USD").basis_locked("8"),
        )
        .await;
    }
    let s = statement(&w).await;

    let mut accounts_in_order = vec![first_account, second_account];
    accounts_in_order.sort();
    let mut dups_in_order = vec![dup_a, dup_b];
    dups_in_order.sort();

    let issues = s.data_quality_issues(today()).await.unwrap();
    let missing_accounts: Vec<Uuid> = issues
        .iter()
        .filter(|issue| issue.kind == DataQualityKind::MissingCostBasis)
        .filter_map(|issue| issue.account_id)
        .collect();
    let stale_securities: Vec<Uuid> = issues
        .iter()
        .filter(|issue| issue.kind == DataQualityKind::StalePrice)
        .map(|issue| issue.security.id)
        .collect();

    assert_eq!(missing_accounts, accounts_in_order);
    assert_eq!(stale_securities, dups_in_order);
}

// Added, not from Sure: a holding row below zero, in an account with no provider link, is a negative
// position with its first date and lowest quantity.
#[tokio::test]
async fn negative_position_is_listed_for_a_negative_holding_row() {
    let w = world().await;
    let account = investment_account(&w, "5000", "0", "USD").await;
    let security = insert_security(&w, Sec::plain().ticker("NEGPOS").name("Negative")).await;
    holding_row(
        &w,
        Row::new(account, security, "-3", "10", "30", "USD").date(days_ago(3)),
    )
    .await;
    let s = statement(&w).await;

    let issues = s.data_quality_issues(today()).await.unwrap();
    let negative: Vec<&DataQualityIssue> = issues
        .iter()
        .filter(|issue| issue.kind == DataQualityKind::NegativePosition)
        .collect();

    assert_eq!(negative.len(), 1);
    assert_eq!(negative[0].security.id, security);
    assert_eq!(negative[0].account_id, Some(account));
    assert_eq!(
        negative[0].detail,
        IssueDetail::NegativePosition(
            analytics::investment_statement::data_quality::NegativePosition {
                first_date: days_ago(3),
                lowest_qty: dec("-3"),
            }
        )
    );
}
