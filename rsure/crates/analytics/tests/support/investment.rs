//! Port of the investment-statement helpers of `test/models/investment_statement_test.rb`
//! (`create_investment_account`, `create_crypto_account`, `Security.create!`, `Holding.create!`),
//! written straight into SQL. Each helper returns the id the test asserts on.
#![allow(dead_code)]

use analytics::investment_statement::InvestmentStatement;
use analytics::scope::FamilyScope;
use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::support::*;

/// `InvestmentStatement.new(family)` for the test world's family, as of `today()`.
pub async fn statement(w: &World) -> InvestmentStatement {
    let db: Db = (**w).clone();
    let scope = FamilyScope::load(w, w.family_id, today())
        .await
        .expect("family scope loads");
    InvestmentStatement::new(db, scope)
}

/// `create_investment_account(balance:, cash_balance:, currency:)`: an active, report-visible
/// `Investment` account.
pub async fn investment_account(
    w: &World,
    balance: &str,
    cash_balance: &str,
    currency: &str,
) -> Uuid {
    account(w, "Investment", balance, cash_balance, currency, false).await
}

/// `create_crypto_account(balance:, cash_balance:, currency:)`.
pub async fn crypto_account(w: &World, balance: &str, cash_balance: &str, currency: &str) -> Uuid {
    account(w, "Crypto", balance, cash_balance, currency, false).await
}

/// An investment account the statement's report filter drops (`exclude_from_reports`).
pub async fn excluded_investment_account(w: &World, balance: &str, currency: &str) -> Uuid {
    account(w, "Investment", balance, "0", currency, true).await
}

async fn account(
    w: &World,
    accountable_type: &str,
    balance: &str,
    cash_balance: &str,
    currency: &str,
    excluded_from_reports: bool,
) -> Uuid {
    let table = if accountable_type == "Crypto" {
        "cryptos"
    } else {
        "investments"
    };
    let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
    )))
    .fetch_one(&**w)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, \
           balance, cash_balance, status, exclude_from_reports, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'active', $8, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .bind(format!("{accountable_type} {}", Uuid::new_v4().simple()))
    .bind(accountable_type)
    .bind(accountable_id)
    .bind(currency)
    .bind(dec(balance))
    .bind(dec(cash_balance))
    .bind(excluded_from_reports)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// `Security.create!(ticker:, name:)`: a standard security with no exchange.
pub async fn named_security(w: &World, ticker: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, kind, offline, failed_fetch_count, classification_locked, created_at, updated_at) \
         VALUES ($1, $2, 'standard', false, 0, false, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(name)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// A holding as `Holding.create!` writes it, with no cost basis.
pub struct HoldingSpec {
    pub account: Uuid,
    pub security: Uuid,
    pub date: NaiveDate,
    pub qty: &'static str,
    pub price: &'static str,
    pub amount: &'static str,
    pub currency: &'static str,
    pub cost_basis: Option<&'static str>,
    pub cost_basis_locked: bool,
}

impl HoldingSpec {
    pub fn new(
        account: Uuid,
        security: Uuid,
        qty: &'static str,
        price: &'static str,
        amount: &'static str,
        currency: &'static str,
    ) -> Self {
        Self {
            account,
            security,
            date: today(),
            qty,
            price,
            amount,
            currency,
            cost_basis: None,
            cost_basis_locked: false,
        }
    }

    pub fn date(mut self, date: NaiveDate) -> Self {
        self.date = date;
        self
    }

    /// `cost_basis:, cost_basis_locked: true`.
    pub fn locked_cost_basis(mut self, cost_basis: &'static str) -> Self {
        self.cost_basis = Some(cost_basis);
        self.cost_basis_locked = true;
        self
    }
}

/// Writes a `holdings` row and returns its id.
pub async fn holding(w: &World, spec: HoldingSpec) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_locked, security_locked, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, false, now(), now()) RETURNING id",
    )
    .bind(spec.account)
    .bind(spec.security)
    .bind(spec.date)
    .bind(dec(spec.qty))
    .bind(dec(spec.price))
    .bind(dec(spec.amount))
    .bind(spec.currency)
    .bind(spec.cost_basis.map(dec))
    .bind(spec.cost_basis_locked)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// A holding row written below zero, as `Holding::Materializer`'s `upsert_all` can (validation is
/// skipped there): a negative amount.
pub async fn corrupt_holding(
    w: &World,
    account: Uuid,
    security: Uuid,
    amount: &'static str,
) -> Uuid {
    let mut spec = HoldingSpec::new(account, security, "2", "250", amount, "USD");
    spec.amount = amount;
    holding(w, spec).await
}

/// A `balances` row as `account.balances.create!` writes it. `end_balance` is a generated column, so
/// the test gives the start and the flows, as Sure's tests do.
pub async fn balance_row(
    w: &World,
    account: Uuid,
    date: NaiveDate,
    currency: &str,
    start_non_cash_balance: &str,
    net_market_flows: &str,
) {
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, currency, start_non_cash_balance, \
           net_market_flows, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(dec(start_non_cash_balance) + dec(net_market_flows))
    .bind(currency)
    .bind(dec(start_non_cash_balance))
    .bind(dec(net_market_flows))
    .execute(&**w)
    .await
    .unwrap();
}

/// `create_trade(account:, qty:, amount:, date:)`: a trade on a new security with its amount given
/// as is and no price. Returns the entry id.
pub async fn trade(w: &World, account: Uuid, qty: &str, amount: &str, date: NaiveDate) -> Uuid {
    let security = w.security().await;
    let currency = w.currency_of(account).await;
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, fee, currency, extra, created_at, updated_at) \
         VALUES ($1, $2, 0, $3, '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(dec(qty))
    .bind(currency)
    .fetch_one(&**w)
    .await
    .unwrap();
    w.insert_entry(account, date, dec(amount), false, "Trade", trade_id)
        .await
}

/// `create_income_trade(account:, label:, amount:, date:)`: dividends and interest recorded as a
/// trade with quantity 0 and price 0, a negative amount for cash in (`Trade::CreateForm`).
pub async fn income_trade(
    w: &World,
    account: Uuid,
    label: &'static str,
    amount: &str,
    date: NaiveDate,
) -> Uuid {
    let security = w.security().await;
    let currency = w.currency_of(account).await;
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, 0, 0, 0, $2, $3, '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(currency)
    .bind(label)
    .fetch_one(&**w)
    .await
    .unwrap();
    w.insert_entry(account, date, -dec(amount).abs(), false, "Trade", trade_id)
        .await
}

/// `create_portfolio_trade(account:, qty:, price:, date:)`: a buy or sale (`Trade::CreateForm`) of a
/// new security, labelled by the sign of the quantity. Returns the entry id.
pub async fn portfolio_trade(
    w: &World,
    account: Uuid,
    qty: &str,
    price: &str,
    date: NaiveDate,
) -> Uuid {
    let security = w.security().await;
    w.trade(crate::portfolio_data::TradeSpec::new(account, security, qty, price).date(date))
        .await
}

/// `create_labelled_transaction(...)`: a standard transaction of the account, with its label,
/// kind, extra and exclusion. Negative amounts are cash in.
pub struct Labelled {
    account: Uuid,
    label: Option<&'static str>,
    amount: String,
    date: NaiveDate,
    kind: &'static str,
    extra: serde_json::Value,
    excluded: bool,
}

impl Labelled {
    pub fn new(account: Uuid, label: Option<&'static str>, amount: &str, date: NaiveDate) -> Self {
        Self {
            account,
            label,
            amount: amount.to_string(),
            date,
            kind: "standard",
            extra: serde_json::json!({}),
            excluded: false,
        }
    }

    pub fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }

    pub fn extra(mut self, extra: serde_json::Value) -> Self {
        self.extra = extra;
        self
    }

    pub fn excluded(mut self) -> Self {
        self.excluded = true;
        self
    }

    /// Writes the transaction and returns its entry id.
    pub async fn write(self, w: &World) -> Uuid {
        let currency = w.currency_of(self.account).await;
        let mut spec = txn(self.account, 0)
            .amount(&self.amount)
            .date(self.date)
            .currency(&currency)
            .kind(self.kind)
            .extra(self.extra);
        if self.excluded {
            spec = spec.excluded();
        }
        if let Some(label) = self.label {
            spec = spec.label(label);
        }
        w.transaction(spec).await
    }
}

/// The March 2026 period of Sure's tests (`Date.current.beginning_of_month` to `end_of_month`).
pub fn march_2026() -> kernel::period::Period {
    kernel::period::Period::custom(
        NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 3, 31).unwrap(),
    )
    .unwrap()
}

/// `Decimal` from a string literal, for assertions.
pub fn money_amount(value: &str) -> Decimal {
    dec(value)
}
