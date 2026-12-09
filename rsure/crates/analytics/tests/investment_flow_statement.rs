//! Port of Sure's `test/models/investment_flow_statement_test.rb`.
//!
//! RSure is single-user: the viewer-visibility assertions (`share_with!`, `included_in_finances_for`)
//! are not ported, and the expense assertions that go through `IncomeStatement` belong to WS-15's
//! income statement tests. Matched transfers are written as the confirmed rows that
//! `auto_match_transfers!` plus `confirm!` leave behind.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;

use analytics::investment_flow_statement::{InvestmentFlowStatement, PeriodTotals};
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::money::Money;
use kernel::period::Period;
use kernel::test_support::capture_sql;
use support::*;
use uuid::Uuid;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn period(start: NaiveDate, end: NaiveDate) -> Period {
    Period::custom(start, end).unwrap()
}

/// `Money.new(amount, currency)` for an assertion: the amount and the currency code.
fn assert_money(money: Money, amount: &str, currency: &str) {
    assert_eq!(money.amount(), dec(amount), "amount");
    assert_eq!(money.currency().iso_code, currency, "currency");
}

struct Fixture {
    w: World,
    account: Uuid,
}

async fn fixture() -> Fixture {
    let w = world().await;
    let account = w.account("Investment Cash", "Depository", "USD", 0).await;
    Fixture { w, account }
}

impl Fixture {
    /// `create_flow(label:, amount:, date:, currency:)` in the test's own account.
    async fn flow(
        &self,
        label: &'static str,
        amount: &str,
        date: NaiveDate,
        currency: &str,
    ) -> Uuid {
        self.w
            .transaction(
                txn(self.account, 0)
                    .amount(amount)
                    .date(date)
                    .currency(currency)
                    .label(label)
                    .kind("standard"),
            )
            .await
    }

    async fn statement(&self) -> InvestmentFlowStatement {
        let db: Db = (*self.w).clone();
        let scope = FamilyScope::load(&self.w, self.w.family_id, today())
            .await
            .unwrap();
        InvestmentFlowStatement::new(db, scope)
    }

    async fn totals(&self, period: &Period) -> PeriodTotals {
        self.statement().await.period_totals(period).await.unwrap()
    }

    /// `create_matched_contribution`: an investment-side inflow that a transfer ties to a cash
    /// outflow in `from`. Returns the inflow entry.
    async fn matched_contribution(&self, from: Uuid, to: Uuid, amount: &str) -> Uuid {
        let inflow_txn = self
            .w
            .bare_transaction("funds_movement", Some("Contribution"))
            .await;
        let inflow = self
            .w
            .insert_entry(to, today(), -dec(amount), false, "Transaction", inflow_txn)
            .await;
        let outflow_txn = self.w.bare_transaction("standard", None).await;
        self.w
            .insert_entry(
                from,
                today(),
                dec(amount),
                false,
                "Transaction",
                outflow_txn,
            )
            .await;
        self.w
            .transfer_row(inflow_txn, outflow_txn, "confirmed")
            .await;
        inflow
    }

    async fn set_currency(&self, currency: &str) {
        sqlx::query("UPDATE families SET currency = $2 WHERE id = $1")
            .bind(self.w.family_id)
            .bind(currency)
            .execute(&*self.w.db)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn period_totals_aggregate_contributions_and_withdrawals_in_one_query() {
    let f = fixture().await;
    let range = period(d(2026, 3, 1), d(2026, 3, 31));

    f.flow("Contribution", "-125", d(2026, 3, 1), "USD").await;
    f.flow("Contribution", "25", d(2026, 3, 2), "USD").await;
    f.flow("Withdrawal", "45", d(2026, 3, 2), "USD").await;
    f.flow("Withdrawal", "-5", d(2026, 3, 3), "USD").await;
    f.flow("Transfer", "70", d(2026, 3, 3), "USD").await;
    f.flow("Contribution", "-999", d(2026, 2, 28), "USD").await;

    let statement = f.statement().await;
    let (totals, queries) =
        capture_sql(async { statement.period_totals(&range).await.unwrap() }).await;

    assert_money(totals.contributions, "100", "USD");
    assert_money(totals.withdrawals, "40", "USD");
    assert_money(totals.net_flow, "60", "USD");

    let aggregate: Vec<&String> = queries
        .iter()
        .filter(|sql| {
            sql.contains("SUM(CASE WHEN transactions.investment_activity_label = 'Contribution'")
        })
        .collect();
    assert_eq!(aggregate.len(), 1, "one aggregate query: {queries:#?}");
    assert!(aggregate[0].contains("transactions.investment_activity_label = 'Withdrawal'"));
    assert!(
        !queries
            .iter()
            .any(|sql| sql.contains("investment_activity_label = $")),
        "the labels are literals, not binds"
    );
    assert!(aggregate[0].contains("entries.account_id IN (SELECT accounts.id FROM accounts"));
}

#[tokio::test]
async fn a_matched_provider_contribution_still_counts_once_after_resync() {
    let f = fixture().await;
    let brokerage = f.w.account("Brokerage", "Investment", "USD", 0).await;
    let checking = f.w.account("Checking", "Depository", "USD", 5000).await;
    let range = period(today(), today());

    let inflow_txn =
        f.w.bare_transaction("funds_movement", Some("Contribution"))
            .await;
    f.w.insert_entry(
        brokerage,
        today(),
        dec("-500"),
        false,
        "Transaction",
        inflow_txn,
    )
    .await;
    let outflow_txn = f.w.bare_transaction("investment_contribution", None).await;
    f.w.insert_entry(
        checking,
        today(),
        dec("500"),
        false,
        "Transaction",
        outflow_txn,
    )
    .await;
    f.w.transfer_row(inflow_txn, outflow_txn, "confirmed").await;

    let totals = f.totals(&range).await;
    assert_money(totals.contributions, "500", "USD");
}

#[tokio::test]
async fn a_matched_provider_withdrawal_still_counts_once() {
    let f = fixture().await;
    let brokerage = f.w.account("Brokerage", "Investment", "USD", 0).await;
    let range = period(today(), today());

    let outflow_txn =
        f.w.bare_transaction("funds_movement", Some("Withdrawal"))
            .await;
    f.w.insert_entry(
        brokerage,
        today(),
        dec("300"),
        false,
        "Transaction",
        outflow_txn,
    )
    .await;
    let inflow_txn = f.w.bare_transaction("standard", None).await;
    f.w.insert_entry(
        f.account,
        today(),
        dec("-300"),
        false,
        "Transaction",
        inflow_txn,
    )
    .await;
    f.w.transfer_row(inflow_txn, outflow_txn, "confirmed").await;

    let totals = f.totals(&range).await;
    assert_money(totals.withdrawals, "300", "USD");
    assert_money(totals.contributions, "0", "USD");
}

#[tokio::test]
async fn movements_between_investment_and_crypto_accounts_are_not_contributions() {
    let f = fixture().await;
    let crypto = f.w.account("Wallet", "Crypto", "USD", 0).await;
    let investment = f.w.account("Brokerage", "Investment", "USD", 0).await;
    let range = period(today(), today());

    f.matched_contribution(crypto, investment, "250").await;

    let totals = f.totals(&range).await;
    assert_money(totals.contributions, "0", "USD");
}

// Ported in part: the family-wide figure. The viewer-visibility half of the Ruby test (a member
// without access to the investment account sees 0) has no RSure counterpart; see the module docs.
#[tokio::test]
async fn a_matched_contribution_is_counted_for_the_family() {
    let f = fixture().await;
    let investment = f.w.account("Brokerage", "Investment", "USD", 0).await;
    let range = period(today(), today());

    f.matched_contribution(f.account, investment, "250").await;

    let totals = f.totals(&range).await;
    assert_money(totals.contributions, "250", "USD");
}

#[tokio::test]
async fn period_totals_convert_foreign_currency_flows_to_the_family_currency() {
    let f = fixture().await;
    f.set_currency("GBP").await;
    let range = period(d(2026, 3, 1), d(2026, 3, 31));

    f.w.exchange_rate(d(2026, 3, 5), "USD", "GBP", "0.8").await;
    f.w.exchange_rate(d(2026, 3, 1), "SEK", "GBP", "0.075")
        .await;

    f.flow("Contribution", "-100", d(2026, 3, 5), "GBP").await;
    f.flow("Contribution", "-100", d(2026, 3, 5), "USD").await;
    f.flow("Contribution", "-1000", d(2026, 3, 10), "SEK").await;
    f.flow("Withdrawal", "50", d(2026, 3, 5), "USD").await;

    let totals = f.totals(&range).await;

    assert_money(totals.contributions, "255", "GBP");
    assert_money(totals.withdrawals, "40", "GBP");
    assert_money(totals.net_flow, "215", "GBP");
}

#[tokio::test]
async fn period_totals_omit_foreign_currency_flows_without_a_stored_exchange_rate() {
    let f = fixture().await;
    f.set_currency("GBP").await;
    let range = period(d(2026, 4, 1), d(2026, 4, 30));

    f.flow("Contribution", "-100", d(2026, 4, 5), "GBP").await;
    f.flow("Contribution", "-10000", d(2026, 4, 5), "JPY").await;
    f.flow("Withdrawal", "5000", d(2026, 4, 5), "JPY").await;

    let totals = f.totals(&range).await;

    assert_money(totals.contributions, "100", "GBP");
    assert_money(totals.withdrawals, "0", "GBP");
    assert_money(totals.net_flow, "100", "GBP");
}
