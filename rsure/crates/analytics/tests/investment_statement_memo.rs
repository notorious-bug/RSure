//! Port of the holdings lookup, memoization and query-shape tests of
//! `test/models/investment_statement_test.rb`.
//!
//! Sure's tests count Rails queries of a memoized instance. RSure memoizes the same loads per
//! statement (`Memo`), so the counts are kept as SQL-text counts over `kernel::test_support::capture_sql`.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

#[path = "support/investment.rs"]
mod investment;

use investment::*;
use kernel::money::Money;
use kernel::test_support::capture_sql;
use support::*;

#[tokio::test]
async fn previous_holdings_loads_the_prior_snapshot_of_every_holding_in_one_query() {
    let w = world().await;
    let ira = investment_account(&w, "5000", "0", "USD").await;
    let taxable = investment_account(&w, "3000", "0", "USD").await;
    let aapl = named_security(&w, "AAPL", "Apple").await;
    let msft = named_security(&w, "MSFT", "Microsoft").await;

    // (account, security, quantity, price and amount on each of the last three days).
    // Per row: the account, the security, the quantity, then (price, amount) for each of the three days.
    type Days = [(&'static str, &'static str); 3];
    let rows: [(uuid::Uuid, uuid::Uuid, &str, Days); 3] = [
        (
            ira,
            aapl,
            "10",
            [("100", "1000"), ("110", "1100"), ("120", "1200")],
        ),
        (
            ira,
            msft,
            "5",
            [("100", "500"), ("110", "550"), ("120", "600")],
        ),
        (
            taxable,
            aapl,
            "4",
            [("100", "400"), ("110", "440"), ("120", "480")],
        ),
    ];
    let dates = [days_ago(2), days_ago(1), today()];
    for (account, security, qty, days) in rows {
        for (date, (price, amount)) in dates.into_iter().zip(days) {
            holding(
                &w,
                HoldingSpec::new(account, security, qty, price, amount, "USD").date(date),
            )
            .await;
        }
    }
    // A holding with no prior snapshot has no day change.
    let only_today = named_security(&w, "NEW", "New").await;
    holding(
        &w,
        HoldingSpec::new(taxable, only_today, "1", "50", "50", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let positions = s.current_holdings().await.unwrap();
    let (_, queries) = capture_sql(async {
        s.previous_holdings().await.unwrap();
        s.day_change().await.unwrap();
    })
    .await;
    let holdings_queries = queries
        .iter()
        .filter(|sql| sql.contains("FROM holdings current_holdings"))
        .count();
    assert_eq!(
        holdings_queries, 1,
        "previous snapshots must come from one query, not one per holding"
    );

    let previous = s.previous_holdings().await.unwrap();
    let current_of = |account: uuid::Uuid, security: uuid::Uuid| {
        positions
            .iter()
            .find(|p| p.holding.account_id == account && p.holding.security_id == security)
            .map(|p| p.holding.id)
            .expect("the current holding is listed")
    };
    assert_eq!(previous.len(), 3);
    assert_eq!(previous[&current_of(ira, aapl)].date, days_ago(1));
    assert!(!previous.contains_key(&current_of(taxable, only_today)));

    // Same answer as the per-holding lookup, summed in family currency:
    // today 19 * 120 = 2280 against yesterday 19 * 110 = 2090.
    let day_change = s.day_change().await.unwrap().expect("three holdings moved");
    assert_eq!(day_change.current(), Money::new(dec("2280"), "USD"));
    assert_eq!(day_change.previous(), Money::new(dec("2090"), "USD"));
}

#[tokio::test]
async fn current_holdings_memoizes_so_repeated_dashboard_style_calls_issue_a_single_query() {
    let w = world().await;
    let account = investment_account(&w, "2100", "0", "USD").await;
    let security = named_security(&w, "AAPL", "Apple").await;
    holding(
        &w,
        HoldingSpec::new(account, security, "10", "210", "2100", "USD"),
    )
    .await;
    let s = statement(&w).await;

    let (_, queries) = capture_sql(async {
        s.current_holdings().await.unwrap();
        s.top_holdings(5).await.unwrap();
        s.day_change().await.unwrap();
    })
    .await;

    let holdings_queries = queries
        .iter()
        .filter(|sql| sql.contains("MAX(provider_holdings.updated_at::date)"))
        .count();
    assert_eq!(
        holdings_queries, 1,
        "current_holdings should only run its holdings query once per instance, not once per caller"
    );
}

#[tokio::test]
async fn current_holdings_memoizes_the_empty_no_investment_accounts_case_too() {
    let w = world().await;
    let s = statement(&w).await;

    let (_, queries) = capture_sql(async {
        s.current_holdings().await.unwrap();
        s.current_holdings().await.unwrap();
    })
    .await;

    let account_queries = queries
        .iter()
        .filter(|sql| sql.contains("accountable_type IN ('Investment', 'Crypto')"))
        .count();
    assert_eq!(
        account_queries, 1,
        "the investment_accounts lookup backing current_holdings should only run once, even for the empty case"
    );
}

#[tokio::test]
async fn totals_leave_the_jit_setting_of_the_caller_as_it_was() {
    // Totals used to turn JIT off with SET LOCAL inside a savepoint, which a caller already in a
    // transaction then ran with. The Rust totals set no session state at all.
    let w = world().await;
    let account = investment_account(&w, "1000", "0", "USD").await;
    investment::income_trade(&w, account, "Dividend", "100", today()).await;
    let s = statement(&w).await;
    let jit = |w: &World| {
        let db = (**w).clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT current_setting('jit')")
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };

    let before = jit(&w).await;
    s.totals(&march_2026()).await.unwrap();
    assert_eq!(jit(&w).await, before);
}
