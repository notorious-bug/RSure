//! Query timing for the analytics reads: "no query takes more than 50 ms on the copy of your data,
//! measured in a test with tracing timings" (WS-15, Done when).
//!
//! The data is Sure's `dylan_family` fixtures plus a generated bulk set: 24 months of 30 days, four
//! transactions a day, over four accounts in two currencies with exchange rates, eight categories
//! (two of them subcategories), uncategorized rows and a tag. Every statement each read issues is
//! timed from sqlx's `tracing` events, and each must finish within `RSURE_QUERY_LIMIT_MS`
//! (default 50). It is `#[ignore]`d because it is load-sensitive and would make a shared gate flaky.
//! Run it alone on an otherwise idle database server:
//! `cargo test -p analytics --test query_timing -- --ignored --nocapture`, which prints the slowest
//! statements.

#[path = "support/query_timing.rs"]
mod query_timing;
mod support;

use std::cmp::Reverse;
use std::future::Future;
use std::time::Duration;

use analytics::income_statement::IncomeStatement;
use analytics::income_statement::account_sankey;
use analytics::income_statement::cash_flow::CashFlow;
use analytics::income_statement::cash_flow_graph::{self, GroupBy};
use analytics::income_statement::expense_category_filter::CategoryFilter;
use analytics::income_statement::family_stats::Interval;
use analytics::income_statement::sankey;
use analytics::income_statement::spending_comparison::{self, SpendingComparison};
use analytics::investment_flow_statement::InvestmentFlowStatement;
use analytics::scope::FamilyScope;
use chrono::{Datelike, Months, NaiveDate};
use kernel::db::Db;
use kernel::period::Period;
use kernel::test_support::identify;
use query_timing::{BulkData, capture_timed, limit, seed_bulk};
use support::{today, world};

/// 24 months of 30 days, four transactions a day.
const DAYS: i64 = 24 * 30;
const PER_DAY: i64 = 4;

struct Measured {
    read: &'static str,
    sql: String,
    elapsed: Option<Duration>,
}

/// Every statement of every read, in the order the reads ran.
#[derive(Default)]
struct Timings(Vec<Measured>);

impl Timings {
    async fn read<T>(&mut self, name: &'static str, future: impl Future<Output = T>) -> T {
        let (output, statements) = capture_timed(future).await;
        self.0
            .extend(statements.into_iter().map(|statement| Measured {
                read: name,
                sql: statement.sql,
                elapsed: statement.elapsed,
            }));
        output
    }
}

fn first_of_month(date: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(date.year(), date.month(), 1).expect("first of month")
}

fn month_period(start: NaiveDate) -> Period {
    let end = start
        .checked_add_months(Months::new(1))
        .and_then(|next| next.pred_opt())
        .expect("month end");
    Period::custom(start, end).expect("month period")
}

#[tokio::test]
#[ignore = "load-sensitive: run alone, see the module docs"]
async fn analytics_reads_run_every_statement_under_the_limit() {
    let w = world().await;
    let db: Db = (*w.db).clone();
    let family_id = identify("dylan_family");
    let today = today();
    let bulk = seed_bulk(&w.db, family_id, today, DAYS, PER_DAY).await;
    assert_eq!(bulk.transactions, DAYS * PER_DAY, "bulk rows inserted");

    let family = FamilyScope::load(&db, family_id, today)
        .await
        .expect("family scope");
    let statement = IncomeStatement::new(db.clone(), family.clone(), None);
    let investments = InvestmentFlowStatement::new(db.clone(), family);

    // The first pass plans every statement and warms the buffers; the measured pass is what a
    // running copy sees. Both are reported; only the measured pass is checked.
    let mut warm_up = Timings::default();
    exercise(&mut warm_up, &statement, &investments, &bulk, today).await;
    report("warm-up pass", &warm_up.0);

    let mut t = Timings::default();
    exercise(&mut t, &statement, &investments, &bulk, today).await;
    report("measured pass", &t.0);
    check(&mut t.0);
}

async fn exercise(
    t: &mut Timings,
    statement: &IncomeStatement,
    investments: &InvestmentFlowStatement,
    bulk: &BulkData,
    today: NaiveDate,
) {
    let this_month = first_of_month(today);
    let months: Vec<Period> = (0..24)
        .map(|back| {
            month_period(
                this_month
                    .checked_sub_months(Months::new(back))
                    .expect("month"),
            )
        })
        .collect();
    let window =
        Period::custom(months.last().expect("oldest month").start_date(), today).expect("window");
    let current = &months[0];

    for period in &months {
        t.read("totals_for", async {
            statement
                .totals_for(period, None, None)
                .await
                .expect("totals_for")
        })
        .await;
        t.read("expense_totals", async {
            statement
                .expense_totals(period, None)
                .await
                .expect("expense_totals")
        })
        .await;
        t.read("income_totals", async {
            statement
                .income_totals(period, None)
                .await
                .expect("income_totals")
        })
        .await;
        t.read("net_category_totals", async {
            statement
                .net_category_totals(period)
                .await
                .expect("net_category_totals")
        })
        .await;
        t.read("bill_expense_totals", async {
            statement
                .bill_expense_totals(period)
                .await
                .expect("bill_expense_totals")
        })
        .await;
        t.read("invested_total", async {
            statement
                .invested_total(period)
                .await
                .expect("invested_total")
        })
        .await;
        t.read("reportable_transactions", async {
            statement
                .reportable_transactions(period)
                .await
                .expect("reportable_transactions")
        })
        .await;
        t.read("investment_flow_period_totals", async {
            investments
                .period_totals(period)
                .await
                .expect("period_totals")
        })
        .await;
    }

    t.read("monthly_income_expense_totals", async {
        statement
            .monthly_income_expense_totals(&window)
            .await
            .expect("monthly totals")
    })
    .await;
    t.read("totals_whole_window", async {
        statement.totals(None, &window).await.expect("totals")
    })
    .await;
    t.read("expense_totals_tagged", async {
        statement
            .expense_totals(&window, Some(&[bulk.tag]))
            .await
            .expect("tagged expense totals")
    })
    .await;
    t.read("daily_expense_series", async {
        statement
            .daily_expense_series(&window, None)
            .await
            .expect("daily series")
    })
    .await;
    let filters = [
        CategoryFilter::Uncategorized,
        CategoryFilter::Category(bulk.categories[0]),
    ];
    t.read("daily_expense_series_filtered", async {
        statement
            .daily_expense_series(&window, Some(&filters))
            .await
            .expect("filtered daily series")
    })
    .await;
    t.read("daily_expense_category_ids", async {
        statement
            .daily_expense_category_ids(&window)
            .await
            .expect("daily category ids")
    })
    .await;
    t.read("median_expense", async {
        statement
            .median_expense(Interval::Month, None)
            .await
            .expect("median expense")
    })
    .await;
    t.read("avg_expense_category", async {
        statement
            .avg_expense(Interval::Month, Some(bulk.categories[0]))
            .await
            .expect("avg expense")
    })
    .await;
    t.read("median_income", async {
        statement
            .median_income(Interval::Month)
            .await
            .expect("median income")
    })
    .await;
    t.read("eligible_accounts", async {
        statement
            .eligible_accounts()
            .await
            .expect("eligible accounts")
    })
    .await;
    t.read("sankey", async {
        sankey::build(statement, &window).await.expect("sankey")
    })
    .await;
    t.read("account_sankey", async {
        account_sankey::build(statement, &window)
            .await
            .expect("account sankey")
    })
    .await;
    t.read("cash_flow_graph_category", async {
        cash_flow_graph::build(statement, &window, GroupBy::Category, today, "UTC")
            .await
            .expect("cash flow graph by category")
    })
    .await;
    t.read("cash_flow_graph_account", async {
        cash_flow_graph::build(statement, &window, GroupBy::Account, today, "UTC")
            .await
            .expect("cash flow graph by account")
    })
    .await;
    t.read("cash_flow", async {
        CashFlow::new(statement, this_month, today, "UTC", true)
            .expect("cash flow")
            .build()
            .await
            .expect("cash flow build")
    })
    .await;
    t.read("spending_comparison", async {
        let history = spending_comparison::history_start(statement)
            .await
            .expect("history start");
        SpendingComparison::load(statement, current, history, today, None)
            .await
            .expect("spending comparison")
    })
    .await;
}

/// Prints the slowest statements of a pass.
fn report(label: &str, measured: &[Measured]) {
    let mut sorted: Vec<&Measured> = measured.iter().collect();
    sorted.sort_by_key(|m| Reverse(m.elapsed));
    eprintln!(
        "{label}: {} statements timed, limit {:?}; slowest:",
        measured.len(),
        limit()
    );
    for m in sorted.iter().take(8) {
        eprintln!(
            "  {:>10.3?}  {:<30} {}",
            m.elapsed.unwrap_or_default(),
            m.read,
            m.sql.chars().take(140).collect::<String>()
        );
    }
}

/// Fails on any statement sqlx did not time, or any over the limit.
fn check(measured: &mut [Measured]) {
    assert!(!measured.is_empty(), "no statements were captured");
    let untimed: Vec<&Measured> = measured.iter().filter(|m| m.elapsed.is_none()).collect();
    assert!(
        untimed.is_empty(),
        "{} statements had no sqlx timing, first in {}: {}",
        untimed.len(),
        untimed[0].read,
        untimed[0].sql
    );
    let limit = limit();
    let mut slow: Vec<&Measured> = measured
        .iter()
        .filter(|m| m.elapsed.unwrap_or_default() > limit)
        .collect();
    slow.sort_by_key(|m| Reverse(m.elapsed));
    assert!(
        slow.is_empty(),
        "{} statements took longer than {:?}; slowest: {} ({:?}) {}",
        slow.len(),
        limit,
        slow[0].read,
        slow[0].elapsed,
        slow[0].sql
    );
}
