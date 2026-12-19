//! Port of `test/support/portfolio_returns_test_helper.rb`: builders for the returns-engine
//! fixtures.
//!
//! `lay_balance` refuses to persist a day whose components do not add up to the closing figure the
//! caller asked for. The strictness is the point: a test that quietly absorbed its own arithmetic
//! error into `cash_adjustments` would be asserting the author's mistake rather than the rule.
#![allow(dead_code)]
#![expect(
    clippy::too_many_arguments,
    reason = "the helpers mirror the Ruby keyword arguments"
)]

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::support::*;

/// The scale of every amount column on `balances`.
const BALANCE_SCALE: u32 = 4;

/// One day of balance history in the account's currency. See the Ruby helper for the vocabulary:
/// `opening` is the day's start, `closing` its end, and the flows between them are signed.
#[derive(Debug, Clone)]
pub struct Day {
    pub opening: Decimal,
    pub closing: Decimal,
    pub cash_flow: Decimal,
    pub market_flow: Decimal,
    pub revaluation: Decimal,
    pub parity: bool,
    pub start_non_cash: Decimal,
    pub bought: Decimal,
    pub sold: Decimal,
}

impl Day {
    pub fn new(opening: &str, closing: &str) -> Self {
        Self {
            opening: dec(opening),
            closing: dec(closing),
            cash_flow: Decimal::ZERO,
            market_flow: Decimal::ZERO,
            revaluation: Decimal::ZERO,
            parity: false,
            start_non_cash: Decimal::ZERO,
            bought: Decimal::ZERO,
            sold: Decimal::ZERO,
        }
    }
    pub fn cash_flow(mut self, value: &str) -> Self {
        self.cash_flow = dec(value);
        self
    }
    pub fn market_flow(mut self, value: &str) -> Self {
        self.market_flow = dec(value);
        self
    }
    pub fn revaluation(mut self, value: &str) -> Self {
        self.revaluation = dec(value);
        self
    }
    pub fn parity(mut self) -> Self {
        self.parity = true;
        self
    }
    pub fn start_non_cash(mut self, value: &str) -> Self {
        self.start_non_cash = dec(value);
        self
    }
    pub fn bought(mut self, value: &str) -> Self {
        self.bought = dec(value);
        self
    }
    pub fn sold(mut self, value: &str) -> Self {
        self.sold = dec(value);
        self
    }
}

impl World {
    /// `create_portfolio_account`.
    pub async fn portfolio_account(&self, currency: &str, balance: i64, cash_balance: i64) -> Uuid {
        let id = self
            .account(
                &format!("Brokerage {}", Uuid::new_v4().simple()),
                "Investment",
                currency,
                balance,
            )
            .await;
        sqlx::query("UPDATE accounts SET cash_balance = $2 WHERE id = $1")
            .bind(id)
            .bind(Decimal::from(cash_balance))
            .execute(&*self.db)
            .await
            .unwrap();
        id
    }

    /// `lay_balance`: one day of balance history. Panics when the components do not reach the
    /// closing balance, or are finer than `balances` stores.
    pub async fn lay_balance(&self, account: Uuid, date: NaiveDate, day: Day) {
        for (name, value) in [
            ("opening", day.opening),
            ("closing", day.closing),
            ("cash_flow", day.cash_flow),
            ("market_flow", day.market_flow),
            ("revaluation", day.revaluation),
            ("start_non_cash", day.start_non_cash),
            ("bought", day.bought),
            ("sold", day.sold),
        ] {
            assert_eq!(
                value.round_dp(BALANCE_SCALE),
                value,
                "{name} {value} is finer than the {BALANCE_SCALE} decimal places balances store"
            );
        }
        let expected = day.opening + day.cash_flow + day.market_flow + day.revaluation;
        assert_eq!(
            expected, day.closing,
            "components do not reach the closing balance: {} + {} + {} + {} = {expected}, asked for {}",
            day.opening, day.cash_flow, day.market_flow, day.revaluation, day.closing
        );
        let currency = self.currency_of(account).await;
        let positive = |value: Decimal| {
            if value.is_sign_positive() {
                value
            } else {
                Decimal::ZERO
            }
        };
        let negative = |value: Decimal| {
            if value.is_sign_negative() {
                -value
            } else {
                Decimal::ZERO
            }
        };
        sqlx::query(
            "INSERT INTO balances (account_id, date, currency, balance, cash_balance, start_cash_balance, \
               start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows, \
               net_market_flows, cash_adjustments, non_cash_adjustments, flows_factor, \
               holdings_valued_at_parity, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 0, $13, 1, $14, now(), now())",
        )
        .bind(account)
        .bind(date)
        .bind(currency)
        .bind(day.closing)
        .bind(day.opening - day.start_non_cash + day.cash_flow - day.bought + day.sold)
        .bind(day.opening - day.start_non_cash)
        .bind(day.start_non_cash)
        .bind(positive(day.cash_flow) + day.sold)
        .bind(negative(day.cash_flow) + day.bought)
        .bind(day.bought)
        .bind(day.sold)
        .bind(day.market_flow)
        .bind(day.revaluation)
        .bind(day.parity)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    /// An entry of the account's own currency (or `currency`) around a new transaction.
    async fn returns_transaction(
        &self,
        account: Uuid,
        date: NaiveDate,
        name: &str,
        amount: Decimal,
        label: Option<&str>,
        extra: serde_json::Value,
        currency: Option<&str>,
    ) -> Uuid {
        let transaction: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (kind, investment_activity_label, extra, created_at, updated_at) \
             VALUES ('standard', $1, $2, now(), now()) RETURNING id",
        )
        .bind(label)
        .bind(extra)
        .fetch_one(&*self.db)
        .await
        .unwrap();
        self.returns_entry(
            account,
            date,
            name,
            amount,
            currency,
            "Transaction",
            transaction,
        )
        .await
    }

    async fn returns_entry(
        &self,
        account: Uuid,
        date: NaiveDate,
        name: &str,
        amount: Decimal,
        currency: Option<&str>,
        entryable_type: &str,
        entryable_id: Uuid,
    ) -> Uuid {
        let own = self.currency_of(account).await;
        sqlx::query_scalar(
            "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, false, $6, $7, now(), now()) RETURNING id",
        )
        .bind(account)
        .bind(name)
        .bind(date)
        .bind(amount)
        .bind(currency.unwrap_or(&own))
        .bind(entryable_type)
        .bind(entryable_id)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// `deposit`: an external contribution (positive `amount`) or withdrawal (negative), stored with
    /// the sign convention where `entries.amount` is negative for money arriving.
    pub async fn deposit(&self, account: Uuid, date: NaiveDate, amount: &str) -> Uuid {
        let amount = dec(amount);
        self.returns_transaction(
            account,
            date,
            if amount.is_sign_positive() {
                "Deposit"
            } else {
                "Withdrawal"
            },
            -amount,
            None,
            serde_json::json!({}),
            None,
        )
        .await
    }

    pub async fn deposit_in(
        &self,
        account: Uuid,
        date: NaiveDate,
        amount: &str,
        currency: &str,
    ) -> Uuid {
        let amount = dec(amount);
        self.returns_transaction(
            account,
            date,
            "Deposit",
            -amount,
            None,
            serde_json::json!({}),
            Some(currency),
        )
        .await
    }

    /// A dividend or interest payment recorded as a trade with qty 0 and price 0 and the value in
    /// the entry amount.
    pub async fn income_trade_for(
        &self,
        account: Uuid,
        date: NaiveDate,
        amount: &str,
        label: &str,
        security: Uuid,
    ) -> Uuid {
        let currency = self.currency_of(account).await;
        let trade: Uuid = sqlx::query_scalar(
            "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
             VALUES ($1, 0, 0, 0, $2, $3, '{}', now(), now()) RETURNING id",
        )
        .bind(security)
        .bind(&currency)
        .bind(label)
        .fetch_one(&*self.db)
        .await
        .unwrap();
        self.returns_entry(account, date, label, -dec(amount), None, "Trade", trade)
            .await
    }

    /// The other storage shape: a transaction carrying the label (Trading212, SimpleFIN), with the
    /// provider payload in `extra`.
    pub async fn income_transaction_for(
        &self,
        account: Uuid,
        date: NaiveDate,
        amount: &str,
        label: &str,
        extra: serde_json::Value,
    ) -> Uuid {
        self.returns_transaction(account, date, label, -dec(amount), Some(label), extra, None)
            .await
    }

    pub async fn fee_for(&self, account: Uuid, date: NaiveDate, amount: &str) -> Uuid {
        self.returns_transaction(
            account,
            date,
            "Fee",
            dec(amount),
            Some("Fee"),
            serde_json::json!({}),
            None,
        )
        .await
    }

    /// A trade of any label. `amount` is given as is.
    pub async fn labelled_trade(
        &self,
        account: Uuid,
        date: NaiveDate,
        security: Uuid,
        qty: &str,
        price: &str,
        amount: &str,
        label: &str,
    ) -> Uuid {
        let currency = self.currency_of(account).await;
        let trade: Uuid = sqlx::query_scalar(
            "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
             VALUES ($1, $2, $3, 0, $4, $5, '{}', now(), now()) RETURNING id",
        )
        .bind(security)
        .bind(dec(qty))
        .bind(dec(price))
        .bind(&currency)
        .bind(label)
        .fetch_one(&*self.db)
        .await
        .unwrap();
        self.returns_entry(account, date, label, dec(amount), None, "Trade", trade)
            .await
    }

    pub async fn buy_for(
        &self,
        account: Uuid,
        date: NaiveDate,
        security: Uuid,
        qty: &str,
        price: &str,
    ) -> Uuid {
        let amount = dec(qty) * dec(price);
        self.labelled_trade(
            account,
            date,
            security,
            qty,
            price,
            &amount.to_string(),
            "Buy",
        )
        .await
    }

    /// A disposal: the quantity is negative and the amount is minus its value.
    pub async fn sell_for(
        &self,
        account: Uuid,
        date: NaiveDate,
        security: Uuid,
        qty: &str,
        price: &str,
        label: &str,
    ) -> Uuid {
        let qty = dec(qty).abs();
        let amount = -qty * dec(price);
        self.labelled_trade(
            account,
            date,
            security,
            &(-qty).to_string(),
            price,
            &amount.to_string(),
            label,
        )
        .await
    }

    /// A holdings snapshot with an explicit cost basis, so a test's expected gain is
    /// hand-computable.
    pub async fn holding_snapshot(
        &self,
        account: Uuid,
        date: NaiveDate,
        security: Uuid,
        qty: &str,
        price: &str,
        cost_basis: Option<&str>,
    ) {
        let currency = self.currency_of(account).await;
        sqlx::query(
            "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, cost_basis, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())",
        )
        .bind(account)
        .bind(security)
        .bind(date)
        .bind(dec(qty))
        .bind(dec(price))
        .bind(dec(qty) * dec(price))
        .bind(currency)
        .bind(cost_basis.map(dec))
        .execute(&*self.db)
        .await
        .unwrap();
    }

    /// A security journal: a position moved in or out of the account, written as a
    /// Transfer-labelled trade with no cash value. `price` writes the holdings row the position is
    /// valued from on that date; `holding_qty` is the quantity that row carries.
    pub async fn security_journal(
        &self,
        account: Uuid,
        date: NaiveDate,
        security: Uuid,
        qty: &str,
        price: Option<&str>,
        holding_qty: Option<&str>,
    ) -> Uuid {
        let entry = self
            .labelled_trade(account, date, security, qty, "0", "0", "Transfer")
            .await;
        if let Some(price) = price {
            let held = holding_qty
                .map(dec)
                .unwrap_or_else(|| dec(qty).max(Decimal::ZERO));
            let currency = self.currency_of(account).await;
            sqlx::query(
                "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now())",
            )
            .bind(account)
            .bind(security)
            .bind(date)
            .bind(held)
            .bind(dec(price))
            .bind(held * dec(price))
            .bind(currency)
            .execute(&*self.db)
            .await
            .unwrap();
        }
        entry
    }

    /// `set_rate`.
    pub async fn set_rate(&self, from: &str, to: &str, date: NaiveDate, rate: &str) {
        sqlx::query(
            "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, now(), now()) \
             ON CONFLICT (from_currency, to_currency, date) DO UPDATE SET rate = EXCLUDED.rate",
        )
        .bind(from)
        .bind(to)
        .bind(date)
        .bind(dec(rate))
        .execute(&*self.db)
        .await
        .unwrap();
    }
}
