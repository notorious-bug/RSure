//! Investment data written straight into SQL, the way Sure's tests write it through models:
//! securities, trades, linked transfers and the transfer rows that link them. Each helper returns the
//! ids the test asserts on (entry ids unless a name says otherwise).
#![allow(dead_code)]

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::support::*;

/// What a linked `Transfer` (Transfer::Creator) wrote.
#[derive(Debug, Clone)]
pub struct LinkedTransfer {
    pub transfer_id: Uuid,
    pub outflow_transaction: Uuid,
    pub inflow_transaction: Uuid,
    pub outflow_entry: Uuid,
    pub inflow_entry: Uuid,
    pub fee_entries: Vec<Uuid>,
}

/// A buy, sell or other trade: `create_portfolio_trade(...)`.
#[derive(Debug, Clone)]
pub struct TradeSpec {
    pub account: Uuid,
    pub security: Uuid,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub label: Option<&'static str>,
    pub date: NaiveDate,
    pub fee_in_amount: bool,
    pub excluded: bool,
}

impl TradeSpec {
    /// Labelled "Sell" or "Buy" by the sign of the quantity, as `create_portfolio_trade` does.
    pub fn new(account: Uuid, security: Uuid, qty: &str, price: &str) -> Self {
        let qty = dec(qty);
        Self {
            account,
            security,
            qty,
            price: dec(price),
            fee: Decimal::ZERO,
            label: Some(if qty.is_sign_negative() {
                "Sell"
            } else {
                "Buy"
            }),
            date: today(),
            fee_in_amount: true,
            excluded: false,
        }
    }
    pub fn label(mut self, label: &'static str) -> Self {
        self.label = Some(label);
        self
    }
    /// An unlabelled trade (the Ruby test clears the label after the default is applied).
    pub fn no_label(mut self) -> Self {
        self.label = None;
        self
    }
    pub fn fee(mut self, fee: &str) -> Self {
        self.fee = dec(fee);
        self
    }
    pub fn date(mut self, date: NaiveDate) -> Self {
        self.date = date;
        self
    }
    /// The Kraken / Binance-spot shape, whose amount excludes the fee.
    pub fn fee_outside_amount(mut self) -> Self {
        self.fee_in_amount = false;
        self
    }
    pub fn excluded(mut self) -> Self {
        self.excluded = true;
        self
    }
}

impl World {
    /// A security with a unique ticker (Sure's `Security.create!`).
    pub async fn security(&self) -> Uuid {
        let ticker = format!("T{}", Uuid::new_v4().simple());
        sqlx::query_scalar(
            "INSERT INTO securities (ticker, name, kind, offline, failed_fetch_count, classification_locked, created_at, updated_at) \
             VALUES ($1, $2, 'standard', false, 0, false, now(), now()) RETURNING id",
        )
        .bind(&ticker)
        .bind(format!("Test {ticker}"))
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// An account with a chosen id (the Ruby tests pin ids to test the order of the two ends of a
    /// security transfer).
    pub async fn account_with_id(&self, id: Uuid, name: &str, accountable_type: &str) -> Uuid {
        let table = match accountable_type {
            "Depository" => "depositories",
            "Investment" => "investments",
            "Crypto" => "cryptos",
            other => panic!("unsupported accountable {other}"),
        };
        let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
        )))
        .fetch_one(&*self.db)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO accounts (id, family_id, name, accountable_type, accountable_id, currency, \
               balance, cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'USD', 1000, 0, 'active', now(), now()) RETURNING id",
        )
        .bind(id)
        .bind(self.family_id)
        .bind(name)
        .bind(accountable_type)
        .bind(accountable_id)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// The currency of an account, which entries written into it take.
    pub async fn currency_of(&self, account: Uuid) -> String {
        sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }

    pub async fn accountable_type_of(&self, account: Uuid) -> String {
        sqlx::query_scalar("SELECT accountable_type FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }

    /// Writes an entry around an entryable and returns the entry id.
    pub async fn insert_entry(
        &self,
        account: Uuid,
        date: NaiveDate,
        amount: Decimal,
        excluded: bool,
        entryable_type: &str,
        entryable_id: Uuid,
    ) -> Uuid {
        let currency = self.currency_of(account).await;
        sqlx::query_scalar(
            "INSERT INTO entries (account_id, name, date, amount, currency, excluded, entryable_type, entryable_id, created_at, updated_at) \
             VALUES ($1, 'Entry', $2, $3, $4, $5, $6, $7, now(), now()) RETURNING id",
        )
        .bind(account)
        .bind(date)
        .bind(amount)
        .bind(currency)
        .bind(excluded)
        .bind(entryable_type)
        .bind(entryable_id)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    /// `create_portfolio_trade`: a trade and its entry. The amount is qty times price, plus the fee
    /// when the fee is part of the amount.
    pub async fn trade(&self, spec: TradeSpec) -> Uuid {
        let amount = if spec.fee_in_amount {
            spec.qty * spec.price + spec.fee
        } else {
            spec.qty * spec.price
        };
        let currency = self.currency_of(spec.account).await;
        let trade_id: Uuid = sqlx::query_scalar(
            "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, '{}', now(), now()) RETURNING id",
        )
        .bind(spec.security)
        .bind(spec.qty)
        .bind(spec.price)
        .bind(spec.fee)
        .bind(&currency)
        .bind(spec.label)
        .fetch_one(&*self.db)
        .await
        .unwrap();
        self.insert_entry(
            spec.account,
            spec.date,
            amount,
            spec.excluded,
            "Trade",
            trade_id,
        )
        .await
    }

    /// A trade's `investment_activity_label`, as the entry's own row reads it.
    pub async fn set_trade_label(&self, entry: Uuid, label: Option<&str>) {
        sqlx::query(
            "UPDATE trades SET investment_activity_label = $2 \
             WHERE id = (SELECT entryable_id FROM entries WHERE id = $1 AND entryable_type = 'Trade')",
        )
        .bind(entry)
        .bind(label)
        .execute(&*self.db)
        .await
        .unwrap();
    }

    pub async fn set_entry_amount(&self, entry: Uuid, amount: &str) {
        sqlx::query("UPDATE entries SET amount = $2 WHERE id = $1")
            .bind(entry)
            .bind(dec(amount))
            .execute(&*self.db)
            .await
            .unwrap();
    }

    pub async fn set_entry_date(&self, entry: Uuid, date: NaiveDate) {
        sqlx::query("UPDATE entries SET date = $2 WHERE id = $1")
            .bind(entry)
            .bind(date)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    pub async fn set_entry_excluded_to(&self, entry: Uuid, excluded: bool) {
        sqlx::query("UPDATE entries SET excluded = $2 WHERE id = $1")
            .bind(entry)
            .bind(excluded)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    /// `transaction.update!(extra:)` for the transaction an entry points at.
    pub async fn set_transaction_extra(&self, entry: Uuid, extra: serde_json::Value) {
        sqlx::query("UPDATE transactions SET extra = $2 WHERE id = $1")
            .bind(self.transaction_of(entry).await)
            .bind(extra)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    /// One child of a split parent: a transaction entry whose `parent_entry_id` is the parent and
    /// whose label is its own (or none).
    pub async fn split_child(&self, parent: Uuid, label: Option<&str>, amount: &str) -> Uuid {
        let (account, date): (Uuid, NaiveDate) =
            sqlx::query_as("SELECT account_id, date FROM entries WHERE id = $1")
                .bind(parent)
                .fetch_one(&*self.db)
                .await
                .unwrap();
        let transaction = self.bare_transaction("standard", label).await;
        let child = self
            .insert_entry(
                account,
                date,
                dec(amount),
                false,
                "Transaction",
                transaction,
            )
            .await;
        sqlx::query("UPDATE entries SET parent_entry_id = $2 WHERE id = $1")
            .bind(child)
            .bind(parent)
            .execute(&*self.db)
            .await
            .unwrap();
        child
    }

    pub async fn set_entry_excluded(&self, entry: Uuid) {
        sqlx::query("UPDATE entries SET excluded = true WHERE id = $1")
            .bind(entry)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    /// The `transactions` row an entry points at.
    pub async fn transaction_of(&self, entry: Uuid) -> Uuid {
        sqlx::query_scalar(
            "SELECT entryable_id FROM entries WHERE id = $1 AND entryable_type = 'Transaction'",
        )
        .bind(entry)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn entry_of_transaction(&self, transaction: Uuid) -> Uuid {
        sqlx::query_scalar(
            "SELECT id FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
        )
        .bind(transaction)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn set_transaction_label(&self, entry: Uuid, label: Option<&str>) {
        sqlx::query("UPDATE transactions SET investment_activity_label = $2 WHERE id = $1")
            .bind(self.transaction_of(entry).await)
            .bind(label)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    /// `Transfer.create!(outflow_transaction:, inflow_transaction:)` (pending), or with `status`.
    pub async fn transfer_row(
        &self,
        inflow_transaction: Uuid,
        outflow_transaction: Uuid,
        status: &str,
    ) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
             VALUES ($1, $2, $3, 0, now(), now()) RETURNING id",
        )
        .bind(inflow_transaction)
        .bind(outflow_transaction)
        .bind(status)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }

    pub async fn confirm_transfer(&self, transfer: Uuid) {
        sqlx::query("UPDATE transfers SET status = 'confirmed' WHERE id = $1")
            .bind(transfer)
            .execute(&*self.db)
            .await
            .unwrap();
    }

    /// `create_linked_transfer`: the Transfer::Creator shape. The outflow leg is an
    /// investment contribution when money goes from outside into an investment or crypto account,
    /// and a funds movement otherwise; the inflow leg is a funds movement. A source fee is a standard
    /// transaction in the source account that points back at the transfer.
    pub async fn linked_transfer(
        &self,
        from: Uuid,
        to: Uuid,
        amount: &str,
        source_fee: Option<&str>,
    ) -> LinkedTransfer {
        let from_type = self.accountable_type_of(from).await;
        let to_type = self.accountable_type_of(to).await;
        let to_investment = matches!(to_type.as_str(), "Investment" | "Crypto");
        let from_investment = matches!(from_type.as_str(), "Investment" | "Crypto");
        let outflow_kind = if to_investment && !from_investment {
            "investment_contribution"
        } else {
            "funds_movement"
        };
        let amount = dec(amount);
        let date = today();

        let outflow_transaction = self.bare_transaction(outflow_kind, None).await;
        let inflow_transaction = self.bare_transaction("funds_movement", None).await;
        let outflow_entry = self
            .insert_entry(
                from,
                date,
                amount,
                false,
                "Transaction",
                outflow_transaction,
            )
            .await;
        let inflow_entry = self
            .insert_entry(to, date, -amount, false, "Transaction", inflow_transaction)
            .await;

        let transfer_id: Uuid = sqlx::query_scalar(
            "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
             VALUES ($1, $2, 'confirmed', $3, now(), now()) RETURNING id",
        )
        .bind(inflow_transaction)
        .bind(outflow_transaction)
        .bind(amount)
        .fetch_one(&*self.db)
        .await
        .unwrap();

        let mut fee_entries = Vec::new();
        if let Some(fee) = source_fee {
            let fee_transaction: Uuid = sqlx::query_scalar(
                "INSERT INTO transactions (kind, transfer_id, extra, created_at, updated_at) \
                 VALUES ('standard', $1, '{}', now(), now()) RETURNING id",
            )
            .bind(transfer_id)
            .fetch_one(&*self.db)
            .await
            .unwrap();
            fee_entries.push(
                self.insert_entry(from, date, dec(fee), false, "Transaction", fee_transaction)
                    .await,
            );
        }

        LinkedTransfer {
            transfer_id,
            outflow_transaction,
            inflow_transaction,
            outflow_entry,
            inflow_entry,
            fee_entries,
        }
    }

    /// A `transactions` row with a kind and label and no entry (the entry is written by the caller).
    pub async fn bare_transaction(&self, kind: &str, label: Option<&str>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO transactions (kind, investment_activity_label, extra, created_at, updated_at) \
             VALUES ($1, $2, '{}', now(), now()) RETURNING id",
        )
        .bind(kind)
        .bind(label)
        .fetch_one(&*self.db)
        .await
        .unwrap()
    }
}
