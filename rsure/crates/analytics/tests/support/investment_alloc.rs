//! Helpers for the allocation, holdings-table and data-quality tests of
//! `test/models/investment_statement_test.rb`: classified securities, cash securities, provider
//! links, price rows and in-place updates, written straight into SQL.
#![allow(dead_code)]

use chrono::NaiveDate;
use uuid::Uuid;

use crate::investment::investment_account;
use crate::support::*;

/// A security as the Sure tests create it. `plain()` is `Security.create!(ticker:, name:)`;
/// `classified()` is `create_classified_security`, which sits on XNAS and is offline.
#[derive(Clone, Default)]
pub struct Sec {
    pub ticker: Option<String>,
    pub name: Option<String>,
    pub mic: Option<&'static str>,
    pub offline: bool,
    pub failed_fetch_count: i32,
    pub asset_class: Option<&'static str>,
    pub asset_sub_class: Option<&'static str>,
    pub sector: Option<&'static str>,
    pub region: Option<&'static str>,
}

impl Sec {
    pub fn plain() -> Self {
        Self::default()
    }

    pub fn classified() -> Self {
        Self {
            mic: Some("XNAS"),
            offline: true,
            ..Self::default()
        }
    }

    pub fn ticker(mut self, ticker: &str) -> Self {
        self.ticker = Some(ticker.to_string());
        self
    }

    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.to_string());
        self
    }

    pub fn mic(mut self, mic: &'static str) -> Self {
        self.mic = Some(mic);
        self
    }

    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    pub fn failed(mut self, count: i32) -> Self {
        self.failed_fetch_count = count;
        self
    }

    pub fn class(mut self, asset_class: &'static str) -> Self {
        self.asset_class = Some(asset_class);
        self
    }

    pub fn sub(mut self, asset_sub_class: &'static str) -> Self {
        self.asset_sub_class = Some(asset_sub_class);
        self
    }

    pub fn sector(mut self, sector: &'static str) -> Self {
        self.sector = Some(sector);
        self
    }

    pub fn region(mut self, region: &'static str) -> Self {
        self.region = Some(region);
        self
    }
}

/// Writes a standard security and returns its id.
pub async fn insert_security(w: &World, spec: Sec) -> Uuid {
    let ticker = spec
        .ticker
        .unwrap_or_else(|| format!("T{}", Uuid::new_v4().simple()));
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, kind, exchange_operating_mic, offline, failed_fetch_count, \
           asset_class, asset_sub_class, sector, region, classification_locked, created_at, updated_at) \
         VALUES ($1, $2, 'standard', $3, $4, $5, $6, $7, $8, $9, false, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(spec.name)
    .bind(spec.mic)
    .bind(spec.offline)
    .bind(spec.failed_fetch_count)
    .bind(spec.asset_class)
    .bind(spec.asset_sub_class)
    .bind(spec.sector)
    .bind(spec.region)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// `Security.cash_for(account)`: the account's own cash security.
pub async fn cash_for(w: &World, account: Uuid) -> Uuid {
    cash_security(w, &format!("CASH-{account}").to_uppercase()).await
}

/// A cash security with the given ticker, as `Security.create!(kind: "cash", offline: true)`.
pub async fn cash_security(w: &World, ticker: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, kind, offline, failed_fetch_count, classification_locked, created_at, updated_at) \
         VALUES ($1, 'Cash', 'cash', true, 0, false, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// A holding row as `Holding.create!` writes it, with the options the tests set.
pub struct Row {
    pub account: Uuid,
    pub security: Uuid,
    pub date: NaiveDate,
    pub qty: &'static str,
    pub price: &'static str,
    pub amount: &'static str,
    pub currency: &'static str,
    pub cost_basis: Option<&'static str>,
    pub cost_basis_locked: bool,
    pub provider: Option<Uuid>,
    pub updated_days_ago: Option<i64>,
}

impl Row {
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
            provider: None,
            updated_days_ago: None,
        }
    }

    pub fn date(mut self, date: NaiveDate) -> Self {
        self.date = date;
        self
    }

    /// `cost_basis:, cost_basis_locked: true`.
    pub fn basis_locked(mut self, cost_basis: &'static str) -> Self {
        self.cost_basis = Some(cost_basis);
        self.cost_basis_locked = true;
        self
    }

    /// `cost_basis:` without the lock: a basis the statement trusts because it is positive.
    pub fn basis(mut self, cost_basis: &'static str) -> Self {
        self.cost_basis = Some(cost_basis);
        self
    }

    /// `account_provider:`: a row a provider import wrote.
    pub fn provider(mut self, account_provider: Uuid) -> Self {
        self.provider = Some(account_provider);
        self
    }

    /// `update_columns(updated_at: days.ago)`.
    pub fn updated_days_ago(mut self, days: i64) -> Self {
        self.updated_days_ago = Some(days);
        self
    }
}

/// Writes a `holdings` row and returns its id.
pub async fn holding_row(w: &World, spec: Row) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_locked, security_locked, account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, false, $10, now(), now()) RETURNING id",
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
    .bind(spec.provider)
    .fetch_one(&**w)
    .await
    .unwrap();
    if let Some(days) = spec.updated_days_ago {
        sqlx::query(
            "UPDATE holdings SET updated_at = now() - make_interval(days => $2) WHERE id = $1",
        )
        .bind(id)
        .bind(days as i32)
        .execute(&**w)
        .await
        .unwrap();
    }
    id
}

/// Overwrites a holding's amount, as `update_columns(amount:)` does.
pub async fn set_holding_amount(w: &World, holding: Uuid, amount: &str) {
    sqlx::query("UPDATE holdings SET amount = $2 WHERE id = $1")
        .bind(holding)
        .bind(dec(amount))
        .execute(&**w)
        .await
        .unwrap();
}

/// Overwrites an account's cash balance, as `update_columns(cash_balance:)` does.
pub async fn set_cash_balance(w: &World, account: Uuid, cash: &str) {
    sqlx::query("UPDATE accounts SET cash_balance = $2 WHERE id = $1")
        .bind(account)
        .bind(dec(cash))
        .execute(&**w)
        .await
        .unwrap();
}

/// `item.coinstats_accounts.create!` plus `AccountProvider.create!(account:, provider:)`: links the
/// account to a provider, which makes its provider-imported holdings current. Returns the
/// `account_providers` id that holdings reference.
pub async fn coinstats_link(w: &World, account: Uuid, currency: &str) -> Uuid {
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_items (api_key, family_id, created_at, updated_at) \
         VALUES ('test-key', $1, now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .fetch_one(&**w)
    .await
    .unwrap();
    let provider: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_accounts (coinstats_item_id, name, currency, created_at, updated_at) \
         VALUES ($1, 'Brokerage', $2, now(), now()) RETURNING id",
    )
    .bind(item)
    .bind(currency)
    .fetch_one(&**w)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, $2, 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(provider)
    .fetch_one(&**w)
    .await
    .unwrap()
}

/// A plain `security_prices` row in USD.
pub async fn quote(w: &World, security: Uuid, date: NaiveDate, price: &str) {
    quote_with(w, security, date, price, false, false).await;
}

/// A `security_prices` row with its provisional and carried-forward flags.
pub async fn quote_with(
    w: &World,
    security: Uuid,
    date: NaiveDate,
    price: &str,
    provisional: bool,
    carried_forward: bool,
) {
    sqlx::query(
        "INSERT INTO security_prices (security_id, date, price, currency, provisional, carried_forward, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $4, $5, now(), now())",
    )
    .bind(security)
    .bind(date)
    .bind(dec(price))
    .bind(provisional)
    .bind(carried_forward)
    .execute(&**w)
    .await
    .unwrap();
}

/// `margin_case_accounts`: account A holds 1,000 against a balance of 800 (margin), account B holds
/// 1,000 against 1,500. Returns the two securities.
pub async fn margin_case(w: &World) -> (Uuid, Uuid) {
    let margin = investment_account(w, "800", "-200", "USD").await;
    let funded = investment_account(w, "1500", "500", "USD").await;
    let first = insert_security(w, Sec::classified().class("equity").sub("stock")).await;
    let second = insert_security(w, Sec::classified().class("fixed_income").sub("bond")).await;
    holding_row(w, Row::new(margin, first, "1", "1000", "1000", "USD")).await;
    holding_row(w, Row::new(funded, second, "1", "1000", "1000", "USD")).await;
    (first, second)
}
