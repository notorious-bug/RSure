#![allow(dead_code)]

//! Helpers for the activities processor tests: a linked IBKR account on a fresh database, the
//! statement rows the Ruby tests build by hand, and readers for the entries, trades, transactions
//! and debug log entries an import writes.

use chrono::{NaiveDate, NaiveDateTime};
use feat_ibkr::activities_processor;
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::models::account::{self, upsert_from_ibkr_statement};
use feat_ibkr::models::item;
use feat_ibkr::report_parser;
use kernel::db::Db;
use kernel::models::{Account, Entry, Trade, Transaction};
use kernel::period::today_in_at;
use kernel::test_support::{TestDb, identify};
use provider_core::encrypted::EncryptedJson;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::{fixture_db, load_ibkr_fixtures, now};

/// The Flex statement with a stock, a fund, a bond, a long option and a short stock.
pub const FUNDS_AND_BONDS_STATEMENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../test/fixtures/files/ibkr/flex_statement_funds_bonds.xml"
);

/// An IBKR account linked to an RSure investment account, on a fresh database with Sure's fixtures.
pub struct World {
    pub db: TestDb,
    pub item_id: Uuid,
    pub family_id: Uuid,
    pub ibkr: IbkrAccount,
    pub account: Account,
    /// The family's date today, the date the trade rows of the tests are written on.
    pub today: NaiveDate,
    pub now: NaiveDateTime,
}

impl World {
    pub fn pool(&self) -> &Db {
        &self.db
    }

    /// The fixture IBKR account (`main_account`, CHF), linked to a new account.
    pub async fn basic() -> Self {
        let db = fixture_db().await;
        let fixtures = load_ibkr_fixtures(&db).await;
        let family_id = identify("dylan_family");
        let now = now();
        let mut conn = db.acquire().await.expect("connection");
        let item = item::find(&mut conn, family_id, fixtures.configured_item)
            .await
            .expect("query")
            .expect("item");
        let ibkr = account::find(&mut conn, family_id, fixtures.main_account)
            .await
            .expect("query")
            .expect("ibkr account");
        let account_id = account::create_from_ibkr_account(&mut conn, &item, &ibkr, now)
            .await
            .expect("account created");
        drop(conn);
        Self::assemble(db, fixtures.configured_item, family_id, account_id, now).await
    }

    /// An IBKR account written from a Flex statement, linked to a new account in the statement's
    /// currency.
    pub async fn from_statement(statement: &Value) -> Self {
        let db = fixture_db().await;
        let fixtures = load_ibkr_fixtures(&db).await;
        let family_id = identify("dylan_family");
        let now = now();
        let mut conn = db.acquire().await.expect("connection");
        let item = item::find(&mut conn, family_id, fixtures.configured_item)
            .await
            .expect("query")
            .expect("item");
        let ibkr = upsert_from_ibkr_statement(&mut conn, fixtures.configured_item, statement, now)
            .await
            .expect("statement written");
        let account_id = account::create_from_ibkr_account(&mut conn, &item, &ibkr, now)
            .await
            .expect("account created");
        drop(conn);
        Self::assemble(db, fixtures.configured_item, family_id, account_id, now).await
    }

    async fn assemble(
        db: TestDb,
        item_id: Uuid,
        family_id: Uuid,
        account_id: Uuid,
        now: NaiveDateTime,
    ) -> Self {
        let mut conn = db.acquire().await.expect("connection");
        let ibkr_id = account_id_of_ibkr(&mut conn, account_id).await;
        let ibkr = account::find(&mut conn, family_id, ibkr_id)
            .await
            .expect("query")
            .expect("ibkr account");
        let account: Account = sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(&mut *conn)
            .await
            .expect("account row");
        drop(conn);
        let timezone: Option<Option<String>> =
            sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
                .bind(family_id)
                .fetch_optional(&*db)
                .await
                .expect("family");
        let today = today_in_at(
            timezone.flatten().as_deref().unwrap_or("UTC"),
            now.and_utc(),
        );
        Self {
            db,
            item_id,
            family_id,
            ibkr,
            account,
            today,
            now,
        }
    }

    async fn reload_ibkr(&mut self) {
        let mut conn = self.db.acquire().await.expect("connection");
        self.ibkr = account::find(&mut conn, self.family_id, self.ibkr.id)
            .await
            .expect("query")
            .expect("ibkr account");
    }

    /// Replaces the statement's trades and cash transactions, as a sync stores them.
    pub async fn set_activities(&mut self, activities: Value) {
        sqlx::query("UPDATE ibkr_accounts SET raw_activities_payload = $2 WHERE id = $1")
            .bind(self.ibkr.id)
            .bind(EncryptedJson::to_column(&activities))
            .execute(self.pool())
            .await
            .expect("activities stored");
        self.reload_ibkr().await;
    }

    /// Writes a Flex statement the way a sync does, then imports its activities.
    pub async fn sync(&mut self, statement: &Value) {
        let mut conn = self.db.acquire().await.expect("connection");
        self.ibkr = upsert_from_ibkr_statement(&mut conn, self.item_id, statement, self.now)
            .await
            .expect("statement written");
        drop(conn);
        self.process().await;
    }

    /// Runs the activities processor on the account, as the item's processor does.
    pub async fn process(&mut self) {
        self.reload_ibkr().await;
        activities_processor::process(&self.db, &self.ibkr, &self.account, self.now)
            .await
            .expect("activities processed");
    }

    /// Runs the whole processor (holdings, activities and the balance anchor) on the account, as a
    /// sync does after writing a statement.
    pub async fn process_all(&mut self) {
        self.reload_ibkr().await;
        feat_ibkr::processor::process(&self.db, &self.ibkr, &self.account, self.now)
            .await
            .expect("account processed");
        self.account = sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
            .bind(self.account.id)
            .fetch_one(self.pool())
            .await
            .expect("account row");
    }

    /// Writes a Flex statement the way a sync does, then runs the whole processor.
    pub async fn sync_all(&mut self, statement: &Value) {
        let mut conn = self.db.acquire().await.expect("connection");
        self.ibkr = upsert_from_ibkr_statement(&mut conn, self.item_id, statement, self.now)
            .await
            .expect("statement written");
        drop(conn);
        self.process_all().await;
    }

    /// The id of the account's provider link (`account_providers`) for this IBKR account.
    pub async fn account_provider_id(&self) -> Uuid {
        sqlx::query_scalar("SELECT id FROM account_providers WHERE provider_id = $1")
            .bind(self.ibkr.id)
            .fetch_one(self.pool())
            .await
            .expect("account provider link")
    }

    /// The entry with this external id on the account, with its trade or transaction.
    pub async fn entry(&self, external_id: &str) -> Option<Found> {
        find(self.pool(), self.account.id, external_id).await
    }

    /// The entry with this external id, which the test expects to exist.
    pub async fn found(&self, external_id: &str) -> Found {
        self.entry(external_id)
            .await
            .unwrap_or_else(|| panic!("no entry with external id {external_id}"))
    }

    pub async fn entry_exists(&self, external_id: &str) -> bool {
        self.entry(external_id).await.is_some()
    }

    /// `ibkr_trade_fee_<id>` and `ibkr_trade_<id>` style lookups use the bare entry.
    pub async fn entry_row(&self, external_id: &str) -> Option<Entry> {
        self.entry(external_id).await.map(|found| found.entry)
    }

    /// The IBKR debug log entries (`provider_key = 'ibkr'`), oldest first.
    pub async fn ibkr_logs(&self) -> Vec<DebugLog> {
        sqlx::query_as(
            "SELECT message, level, metadata, family_id, account_provider_id \
             FROM debug_log_entries WHERE provider_key = 'ibkr' ORDER BY created_at, id",
        )
        .fetch_all(self.pool())
        .await
        .expect("debug log entries")
    }

    /// The `family_id` the test expects for IBKR's own log rows.
    pub fn family(&self) -> Uuid {
        self.family_id
    }

    /// The security id of a fixture label (`identify("aapl")`), for `extra["security_id"]`.
    pub fn security_id(&self, label: &str) -> Uuid {
        identify(label)
    }

    /// Sets an attribute of the entry on the account, to model the user's edits.
    pub async fn update_entry(&self, external_id: &str, sql: &str, bind: Option<Value>) {
        let entry = self.found(external_id).await.entry;
        let statement = sqlx::AssertSqlSafe(format!("UPDATE entries SET {sql} WHERE id = $1"));
        let query = sqlx::query(statement).bind(entry.id);
        let query = match bind {
            Some(value) => query.bind(value),
            None => query,
        };
        query.execute(self.pool()).await.expect("entry updated");
    }

    /// Sets the fee of an existing trade entry, as the user does on the trade.
    pub async fn set_trade_fee(&self, external_id: &str, fee: Decimal) {
        let found = self.found(external_id).await;
        let trade_id = found.entry.entryable_id.expect("trade id");
        sqlx::query("UPDATE trades SET fee = $2 WHERE id = $1")
            .bind(trade_id)
            .bind(fee)
            .execute(self.pool())
            .await
            .expect("trade fee set");
    }

    /// Imports the commission of a trade as its own transaction, as an earlier sync did.
    pub async fn import_legacy_commission(&self, trade_id: &str, amount: Decimal) {
        let mut tx = self.pool().begin().await.expect("transaction");
        let mut adapter = provider_core::import_adapter::ImportAdapter::new(self.account.clone());
        adapter
            .import_transaction(
                &mut tx,
                provider_core::import_adapter::ImportTransaction::new(
                    format!("ibkr_trade_fee_{trade_id}"),
                    amount,
                    "USD",
                    self.today,
                    "Trade Commission for AAPL",
                    "ibkr",
                )
                .with_investment_activity_label("Fee"),
                self.now,
            )
            .await
            .expect("legacy commission imported");
        tx.commit().await.expect("commit");
    }

    /// Attaches a receipt to the transaction of an entry.
    pub async fn attach_receipt(&self, external_id: &str) {
        let found = self.found(external_id).await;
        let transaction_id = found.entry.entryable_id.expect("transaction id");
        let blob: Uuid = sqlx::query_scalar(
            "INSERT INTO active_storage_blobs (key, filename, content_type, service_name, byte_size, created_at) \
             VALUES ('receipt', 'receipt.pdf', 'application/pdf', 'test', 7, now()) RETURNING id",
        )
        .fetch_one(self.pool())
        .await
        .expect("blob");
        sqlx::query(
            "INSERT INTO active_storage_attachments (name, record_type, record_id, blob_id, created_at) \
             VALUES ('attachments', 'Transaction', $1, $2, now())",
        )
        .bind(transaction_id)
        .bind(blob)
        .execute(self.pool())
        .await
        .expect("attachment");
    }

    /// The sum of the quantities of the account's trades in a security with this ticker.
    pub async fn trade_qty_sum(&self, ticker: &str) -> Decimal {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(t.qty), 0) FROM trades t \
             JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' \
             JOIN securities s ON s.id = t.security_id \
             WHERE e.account_id = $1 AND s.ticker = $2",
        )
        .bind(self.account.id)
        .bind(ticker)
        .fetch_one(self.pool())
        .await
        .expect("trade sum")
    }

    /// The id of the security with this ticker.
    pub async fn security_id_for_ticker(&self, ticker: &str) -> Uuid {
        sqlx::query_scalar("SELECT id FROM securities WHERE ticker = $1")
            .bind(ticker)
            .fetch_one(self.pool())
            .await
            .expect("security")
    }
}

async fn account_id_of_ibkr(conn: &mut sqlx::PgConnection, account_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT provider_id FROM account_providers WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(&mut *conn)
        .await
        .expect("provider link of the account")
}

/// An entry with the trade or transaction it points at.
#[derive(Debug, Clone)]
pub struct Found {
    pub entry: Entry,
    pub trade: Option<Trade>,
    pub transaction: Option<Transaction>,
}

pub async fn find(db: &Db, account_id: Uuid, external_id: &str) -> Option<Found> {
    let entry: Entry = sqlx::query_as(
        "SELECT * FROM entries WHERE account_id = $1 AND external_id = $2 \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(account_id)
    .bind(external_id)
    .fetch_optional(db)
    .await
    .expect("entry query")?;
    let trade = match (entry.entryable_type.as_deref(), entry.entryable_id) {
        (Some("Trade"), Some(id)) => sqlx::query_as("SELECT * FROM trades WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .expect("trade query"),
        _ => None,
    };
    let transaction = match (entry.entryable_type.as_deref(), entry.entryable_id) {
        (Some("Transaction"), Some(id)) => {
            sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await
                .expect("transaction query")
        }
        _ => None,
    };
    Some(Found {
        entry,
        trade,
        transaction,
    })
}

/// A `debug_log_entries` row written for the IBKR processor.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DebugLog {
    pub message: String,
    pub level: String,
    pub metadata: Value,
    pub family_id: Option<Uuid>,
    pub account_provider_id: Option<Uuid>,
}

/// A statement cash row as the Flex parser writes it, with nulls dropped.
pub fn cash_row(
    today: NaiveDate,
    transaction_id: &str,
    kind: &str,
    amount: &str,
    conid: Option<&str>,
    asset_category: Option<&str>,
) -> Value {
    let mut row = json!({
        "transaction_id": transaction_id,
        "type": kind,
        "amount": amount,
        "currency": "USD",
        "fx_rate_to_base": "1",
        "report_date": today.to_string(),
    });
    if let Some(conid) = conid {
        row["conid"] = json!(conid);
    }
    if let Some(category) = asset_category {
        row["asset_category"] = json!(category);
    }
    row
}

/// Sets `key` on a statement row and returns it.
pub fn with(mut row: Value, key: &str, value: Value) -> Value {
    row[key] = value;
    row
}

/// Reads the Flex statement fixture's first account.
pub fn funds_and_bonds_statement() -> Value {
    let xml = std::fs::read_to_string(FUNDS_AND_BONDS_STATEMENT)
        .expect("the funds and bonds fixture is readable");
    let parsed = report_parser::parse(&xml).expect("the fixture parses");
    parsed["accounts"][0].clone()
}

/// The rows of one section of a statement, mutably.
pub fn section_mut<'a>(statement: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    statement[key]
        .as_array_mut()
        .unwrap_or_else(|| panic!("statement section {key} is an array"))
}

/// The rows of a statement section whose `asset_category` is this.
pub fn rows_of_category<'a>(rows: &'a mut [Value], category: &str) -> Vec<&'a mut Value> {
    rows.iter_mut()
        .filter(|row| row["asset_category"] == category)
        .collect()
}
