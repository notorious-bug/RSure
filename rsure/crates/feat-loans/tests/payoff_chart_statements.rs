//! Sure: test/models/loan/payoff_chart_test.rb: "building the payload does not repeat its lookups per
//! scheduled payment".
//!
//! Sure counts `sql.active_record` notifications. Here the `sqlx::query` tracing events are counted by
//! a process-wide subscriber (sqlx runs a connection's statements on its own worker thread, so a
//! thread-local one sees none). This is a binary of its own with one test, so no other test's queries
//! are counted.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chrono::NaiveDate;
use common::*;
use feat_loans::engine::payoff_chart::{ChartPeriod, PayoffChart};
use feat_loans::loan::Loan;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

static STATEMENTS: AtomicUsize = AtomicUsize::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

/// Counts the events sqlx logs for statements while `COUNTING` is set.
struct SqlStatements;

impl tracing::Subscriber for SqlStatements {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == "sqlx::query"
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {
        if COUNTING.load(Ordering::SeqCst) {
            STATEMENTS.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// `@today`.
fn pinned_today() -> NaiveDate {
    date(2027, 1, 15)
}

/// `sql_statements { Loan::PayoffChart.new(loan, as_of: @today, period: @all_time).payload }`.
async fn payload_statements(db: &Db, loan: &Loan) -> usize {
    kernel::i18n::ensure_loaded();
    let period = ChartPeriod::new(Some("all_time"), date(2020, 1, 1), pinned_today());
    let chart = PayoffChart::new(loan, pinned_today(), "en").with_period(&period);
    STATEMENTS.store(0, Ordering::SeqCst);
    COUNTING.store(true, Ordering::SeqCst);
    chart.payload(db).await.expect("the payload builds");
    COUNTING.store(false, Ordering::SeqCst);
    STATEMENTS.load(Ordering::SeqCst)
}

/// A liability's recorded balance row.
async fn insert_liability_balance(db: &Db, account: Uuid, date: NaiveDate, balance: Decimal) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, currency, start_cash_balance, flows_factor, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $3, -1, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(balance)
    .execute(db)
    .await
    .expect("a balance row");
}

/// `build_undated_loan`: no recorded start date, so origination falls back to the account's first
/// valuation. `record_balances` follows the schedule monthly to mid-year.
async fn build_undated_loan(db: &Db, term_months: i32) -> Loan {
    let attrs = LoanAttrs {
        subtype: Some("mortgage".to_string()),
        interest_rate: Some(dec("6")),
        term_months: Some(term_months),
        rate_type: Some("fixed".to_string()),
        ..LoanAttrs::default()
    };
    let account = create_loan_account_with(
        db,
        dylan_family(),
        "Undated Loan",
        "USD",
        dec("500000"),
        &attrs,
    )
    .await;
    add_entry(
        db,
        account,
        "USD",
        &opening_anchor(date(2026, 1, 1), dec("500000")),
    )
    .await;
    let loan = load_loan(db, dylan_family(), account).await;
    insert_liability_balance(db, account, date(2026, 1, 1), dec("500000")).await;
    let schedule = loan.amortization_schedule().expect("the loan amortises");
    for row in schedule
        .payments()
        .iter()
        .filter(|payment| payment.date > date(2026, 1, 1) && payment.date <= date(2026, 6, 30))
    {
        insert_liability_balance(db, account, row.date, row.ending_balance.amount()).await;
    }
    load_loan(db, dylan_family(), account).await
}

/// Sure: test/models/loan/payoff_chart_test.rb: "building the payload does not repeat its lookups per scheduled payment"
#[tokio::test]
async fn building_the_payload_does_not_repeat_its_lookups_per_scheduled_payment() {
    tracing::subscriber::set_global_default(SqlStatements).expect("the one subscriber");
    let db = fixture_db().await;
    let short = build_undated_loan(&db, 24).await;
    let long = build_undated_loan(&db, 360).await;

    let short_count = payload_statements(&db, &short).await;
    let long_count = payload_statements(&db, &long).await;

    assert!(
        short_count > 0,
        "the statement counter saw no statements, so this asserts nothing"
    );
    assert_eq!(
        short_count, long_count,
        "a 360-payment schedule ran {long_count} statements where a 24-payment one ran {short_count}"
    );
}
