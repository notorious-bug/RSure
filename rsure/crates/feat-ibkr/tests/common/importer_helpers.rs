#![allow(dead_code)]

//! Test doubles and builders for the importer tests: a scripted Flex source, a clock the test
//! moves, a scripted activities writer, Flex window XML in the shape of Sure's
//! `importer_history_test.rb`, and a few database reads.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, Utc};
use feat_ibkr::flex::{FlexError, StatementRange, StatementSource};
use feat_ibkr::importer::{Clock, HistoryActivities};
use feat_ibkr::models::account::{ensure_account_provider, find_by_statement_account};
use feat_ibkr::models::{IbkrAccount, IbkrItem};
use kernel::db::Db;
use kernel::models::Account;
use kernel::test_support::identify;
use provider_core::encrypted::EncryptedJson;
use serde_json::Value;
use uuid::Uuid;

/// `Date.new(...)` values the Sure tests use for the windows.
pub fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

/// A `(from, to)` range as the fake records it. `None` is the query's own period.
pub type Range = Option<(NaiveDate, NaiveDate)>;

pub const CURRENT: Range = None;

pub fn window(from: NaiveDate, to: NaiveDate) -> Range {
    Some((from, to))
}

/// Sure's `travel_to`: the clock the importer reads, moved only by the test.
#[derive(Debug, Clone)]
pub struct FakeClock(Arc<Mutex<DateTime<Utc>>>);

impl FakeClock {
    pub fn at(now: DateTime<Utc>) -> Self {
        Self(Arc::new(Mutex::new(now)))
    }

    pub fn advance(&self, by: TimeDelta) {
        let mut now = self.0.lock().expect("clock lock");
        *now += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().expect("clock lock")
    }

    fn today(&self) -> NaiveDate {
        self.now().date_naive()
    }
}

/// The clock of the history tests: 2026-05-09 10:00 UTC.
pub fn history_clock() -> FakeClock {
    FakeClock::at(
        date(2026, 5, 9)
            .and_hms_opt(10, 0, 0)
            .expect("valid time")
            .and_utc(),
    )
}

/// One scripted answer of [`FakeFlex`].
#[derive(Debug, Clone)]
pub enum Reply {
    Xml(String),
    Error(FlexError),
    /// Moves the clock forward, then answers. Tests use it to spend the time budget.
    Advance(TimeDelta, String),
}

/// Answers per requested range and records every call, as Sure's `FakeFlex` does.
#[derive(Debug)]
pub struct FakeFlex {
    replies: HashMap<Range, Reply>,
    calls: Mutex<Vec<Range>>,
    clock: Option<FakeClock>,
}

impl FakeFlex {
    pub fn new(replies: impl IntoIterator<Item = (Range, Reply)>) -> Self {
        Self {
            replies: replies.into_iter().collect(),
            calls: Mutex::new(Vec::new()),
            clock: None,
        }
    }

    /// The clock that [`Reply::Advance`] moves.
    pub fn with_clock(mut self, clock: FakeClock) -> Self {
        self.clock = Some(clock);
        self
    }

    pub fn calls(&self) -> Vec<Range> {
        self.calls.lock().expect("calls lock").clone()
    }

    /// How often `range` was requested.
    pub fn count(&self, range: Range) -> usize {
        self.calls().iter().filter(|call| **call == range).count()
    }
}

impl StatementSource for FakeFlex {
    async fn download_statement(&self, range: Option<StatementRange>) -> Result<String, FlexError> {
        let key = range.map(|range| (range.from, range.to));
        self.calls.lock().expect("calls lock").push(key);
        let reply = self
            .replies
            .get(&key)
            .cloned()
            .unwrap_or_else(|| panic!("no reply scripted for {key:?}"));
        match reply {
            Reply::Xml(xml) => Ok(xml),
            Reply::Error(error) => Err(error),
            Reply::Advance(by, xml) => {
                if let Some(clock) = &self.clock {
                    clock.advance(by);
                }
                Ok(xml)
            }
        }
    }
}

/// Writes activities as the processor would, and lets a test name the rows that fail.
///
/// Labels are `trade <trade_id>` and `cash <transaction_id>`. A row listed with [`fail`] is
/// reported as failed; the others are recorded as imported.
///
/// [`fail`]: FakeActivities::fail
#[derive(Debug, Default)]
pub struct FakeActivities {
    failing: Mutex<HashSet<(String, String)>>,
    imported: Mutex<Vec<(String, String)>>,
}

impl FakeActivities {
    pub fn fail(&self, ibkr_account_id: &str, label: &str) {
        self.failing
            .lock()
            .expect("failing lock")
            .insert((ibkr_account_id.into(), label.into()));
    }

    pub fn stop_failing(&self, ibkr_account_id: &str, label: &str) {
        self.failing
            .lock()
            .expect("failing lock")
            .remove(&(ibkr_account_id.into(), label.into()));
    }

    /// Whether the row was written successfully for that IBKR account.
    pub fn saw(&self, ibkr_account_id: &str, label: &str) -> bool {
        self.imported
            .lock()
            .expect("imported lock")
            .contains(&(ibkr_account_id.into(), label.into()))
    }
}

fn row_labels(payload: &Value) -> Vec<String> {
    let trades = payload["trades"].as_array().into_iter().flatten();
    let cash = payload["cash_transactions"]
        .as_array()
        .into_iter()
        .flatten();
    trades
        .filter_map(|row| row["trade_id"].as_str().map(|id| format!("trade {id}")))
        .chain(cash.filter_map(|row| {
            row["transaction_id"]
                .as_str()
                .map(|id| format!("cash {id}"))
        }))
        .collect()
}

impl HistoryActivities for FakeActivities {
    async fn import_rows(
        &self,
        _db: &Db,
        ibkr_account: &IbkrAccount,
        _account: &Account,
        _now: NaiveDateTime,
    ) -> anyhow::Result<Vec<String>> {
        let ibkr_account_id = ibkr_account.ibkr_account_id.clone().unwrap_or_default();
        let stored = ibkr_account
            .raw_activities_payload
            .clone()
            .unwrap_or(Value::Null);
        let payload = EncryptedJson::from_column(&stored);
        let failing = self.failing.lock().expect("failing lock").clone();
        let mut failed = Vec::new();
        let mut imported = self.imported.lock().expect("imported lock");
        for label in row_labels(&payload) {
            if failing.contains(&(ibkr_account_id.clone(), label.clone())) {
                failed.push(label);
            } else {
                imported.push((ibkr_account_id.clone(), label));
            }
        }
        Ok(failed)
    }
}

/// The options of one window's statement, as Sure's `window_xml` keyword arguments.
#[derive(Debug, Clone)]
pub struct WindowOpts {
    pub trade_id: Option<String>,
    pub nav_date: Option<String>,
    pub total: String,
    pub cash: Option<String>,
    pub cash_transaction: Option<String>,
    pub account_id: String,
}

impl Default for WindowOpts {
    fn default() -> Self {
        Self {
            trade_id: None,
            nav_date: None,
            total: "1000.00".into(),
            cash: None,
            cash_transaction: None,
            account_id: "U1234567".into(),
        }
    }
}

impl WindowOpts {
    pub fn trade(mut self, trade_id: &str, nav_date: &str) -> Self {
        self.trade_id = Some(trade_id.into());
        self.nav_date = Some(nav_date.into());
        self
    }

    pub fn nav(mut self, nav_date: &str) -> Self {
        self.nav_date = Some(nav_date.into());
        self
    }

    pub fn account(mut self, account_id: &str) -> Self {
        self.account_id = account_id.into();
        self
    }

    pub fn cash_row(mut self, xml: &str) -> Self {
        self.cash_transaction = Some(xml.into());
        self
    }
}

/// One Flex response holding one statement for the window, as Sure's `window_xml` builds it.
pub fn window_xml(from: NaiveDate, to: NaiveDate, opts: WindowOpts) -> String {
    let nav_date = opts.nav_date.clone().unwrap_or_default();
    let trade = opts
        .trade_id
        .as_ref()
        .map(|id| {
            format!(
                r#"<Trade assetCategory="STK" tradeID="{id}" transactionID="{id}a" conid="265598" symbol="AAPL" quantity="1" tradePrice="120.00" currency="USD" fxRateToBase="0.90" buySell="BUY" tradeDate="{nav_date}" ibCommission="-1.00" ibCommissionCurrency="USD" />"#
            )
        })
        .unwrap_or_default();
    let nav = opts
        .nav_date
        .as_ref()
        .map(|date| {
            format!(
                r#"<EquitySummaryByReportDateInBase currency="CHF" reportDate="{date}" total="{}" />"#,
                opts.total
            )
        })
        .unwrap_or_default();
    let cash_report = opts
        .cash
        .as_ref()
        .map(|cash| {
            format!(
                r#"<CashReport><CashReportCurrency currency="BASE_SUMMARY" endingCash="{cash}" /><CashReportCurrency currency="CHF" endingCash="{cash}" /></CashReport>"#
            )
        })
        .unwrap_or_default();
    let cash_transaction = opts.cash_transaction.clone().unwrap_or_default();
    let account_id = &opts.account_id;
    format!(
        r#"<FlexQueryResponse queryName="Sure Test" type="AF">
  <FlexStatements count="1">
    <FlexStatement accountId="{account_id}" fromDate="{from}" toDate="{to}">
      <AccountInformation accountId="{account_id}" currency="CHF" />
      {cash_report}
      <EquitySummaryInBase>{nav}</EquitySummaryInBase>
      <OpenPositions />
      <Trades>{trade}</Trades>
      <CashTransactions>{cash_transaction}</CashTransactions>
    </FlexStatement>
  </FlexStatements>
</FlexQueryResponse>
"#
    )
}

/// The `FlexStatement` elements of several windows in one response (sub-accounts of one query).
pub fn combined_xml(first: &str, others: &[&str]) -> String {
    let statements: String = others
        .iter()
        .map(|xml| {
            let start = xml.find("<FlexStatement ").expect("a statement");
            let end =
                xml.find("</FlexStatement>").expect("a statement end") + "</FlexStatement>".len();
            &xml[start..end]
        })
        .collect();
    let joined = first.replacen(
        "</FlexStatements>",
        &format!("{statements}</FlexStatements>"),
        1,
    );
    joined.replacen(
        r#"count="1""#,
        &format!(r#"count="{}""#, others.len() + 1),
        1,
    )
}

/// The `ibkr_accounts` row of an IBKR account id within an item.
pub async fn ibkr_account_row(db: &Db, item_id: Uuid, ibkr_account_id: &str) -> IbkrAccount {
    let mut conn = db.acquire().await.expect("connection");
    find_by_statement_account(&mut conn, item_id, ibkr_account_id)
        .await
        .expect("query")
        .expect("ibkr account exists")
}

/// The item as it is stored now (Sure's `ibkr_item.reload`).
pub async fn reload_item(db: &Db, item_id: Uuid) -> IbkrItem {
    sqlx::query_as("SELECT * FROM ibkr_items WHERE id = $1")
        .bind(item_id)
        .fetch_one(db)
        .await
        .expect("item row")
}

/// Inserts an investment account of a family, as `families(:dylan_family).accounts.create!` does.
pub async fn insert_brokerage_account(
    db: &Db,
    family: &str,
    name: &str,
    currency: &str,
    now: NaiveDateTime,
) -> Uuid {
    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (subtype, created_at, updated_at) VALUES ('brokerage', $1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(db)
    .await
    .expect("investment inserted");
    sqlx::query_scalar(
        "INSERT INTO accounts \
           (family_id, accountable_id, accountable_type, name, currency, balance, cash_balance, \
            status, created_at, updated_at) \
         VALUES ($1, $2, 'Investment', $3, $4, 0, 0, 'active', $5, $5) RETURNING id",
    )
    .bind(identify(family))
    .bind(accountable_id)
    .bind(name)
    .bind(currency)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// Links an IBKR account to an account (`IbkrAccount#ensure_account_provider!`).
pub async fn link(db: &Db, ibkr_account_id: Uuid, account_id: Uuid, now: NaiveDateTime) {
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, ibkr_account_id, Some(account_id), now)
        .await
        .expect("linked");
}

/// Removes the link of an IBKR account (`account_provider.destroy!`).
pub async fn unlink(db: &Db, ibkr_account_id: Uuid) {
    sqlx::query(
        "DELETE FROM account_providers WHERE provider_type = 'IbkrAccount' AND provider_id = $1",
    )
    .bind(ibkr_account_id)
    .execute(db)
    .await
    .expect("unlinked");
}

/// Sets an account's status (`disable!` and `enable!` in Sure).
pub async fn set_account_status(db: &Db, account_id: Uuid, status: &str) {
    sqlx::query("UPDATE accounts SET status = $2 WHERE id = $1")
        .bind(account_id)
        .bind(status)
        .execute(db)
        .await
        .expect("status set");
}

/// `institution_metadata["history"]` of an IBKR account, as stored.
pub async fn history_state(db: &Db, ibkr_account_id: Uuid) -> Value {
    sqlx::query_scalar("SELECT institution_metadata -> 'history' FROM ibkr_accounts WHERE id = $1")
        .bind(ibkr_account_id)
        .fetch_one(db)
        .await
        .expect("metadata read")
}

/// `DebugLogEntry` rows the importer wrote, as `(level, message)`.
pub async fn importer_logs(db: &Db) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT level, message FROM debug_log_entries \
         WHERE source = 'IbkrItem::Importer' AND provider_key = 'ibkr' ORDER BY created_at, id",
    )
    .fetch_all(db)
    .await
    .expect("logs read")
}
