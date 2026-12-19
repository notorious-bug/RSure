//! Port of `IbkrItem::Importer` (`app/models/ibkr_item/importer.rb`): the latest statement of the
//! Flex query, then the history walk.
//!
//! A Flex request covers at most 365 days, so older history is fetched one window at a time,
//! walking back up to the four previous calendar years. Each window's progress is kept per linked
//! account in `ibkr_accounts.institution_metadata["history"]`, in Sure's JSON shape, so either app
//! can resume the other's walk.
//!
//! Where Sure calls `ibkr_provider.download_statement` and `IbkrAccount::ActivitiesProcessor`, this
//! takes a [`StatementSource`] and a [`HistoryActivities`], so tests can script both.

use std::fmt;
use std::future::Future;

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, Utc};
use kernel::db::Db;
use kernel::models::{Account, AccountStatus};
use provider_core::account_provider;
use provider_core::debug_log::{self, DebugLog, Level};
use provider_core::encrypted::EncryptedJson;
use serde_json::{Map, Value, json};

use crate::activities_processor;
use crate::flex::{FlexError, StatementRange, StatementSource};
use crate::models::account::{self as ibkr_account_model, AccountError};
use crate::models::item as item_model;
use crate::models::{IbkrAccount, IbkrItem, ItemStatus, PROVIDER_TYPE};
use crate::report_parser::{self, ParseError};

/// A new history window is started only this long into the import: IBKR's pacing makes each one
/// slow, and the next sync resumes where this one stopped.
pub const HISTORY_TIME_BUDGET: TimeDelta = TimeDelta::minutes(1);
/// Syncs a window is tried before it is given up (IBKR refuses it or has no statements for it), or
/// its failing rows are skipped.
pub const MAX_HISTORY_FAILURES: i64 = 3;
/// XML that does not parse is more often a cut-off transfer, so it gets more tries before the
/// window is skipped.
pub const MAX_PARSE_FAILURES: i64 = MAX_HISTORY_FAILURES * 2;

/// `DebugLogEntry` source of everything the importer writes.
const SOURCE: &str = "IbkrItem::Importer";
const PROVIDER_KEY: &str = "ibkr";
const SYNC_ERROR: &str = "provider_sync_error";
/// A request window spans this many days after its first day (365 days in all, both ends inclusive).
const WINDOW_LAST_OFFSET_DAYS: u64 = 364;

/// The time the importer reads. The instant drives the time budget and the timestamps; the date is
/// the family's calendar day, which bounds the history walk.
pub trait Clock: Send + Sync {
    /// The current instant.
    fn now(&self) -> DateTime<Utc>;
    /// Today in the family's time zone (`Date.current`).
    fn today(&self) -> NaiveDate;
}

/// The system clock. Its date is the UTC date, so the sync job should pass a clock that reads the
/// family's time zone instead.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn today(&self) -> NaiveDate {
        Utc::now().date_naive()
    }
}

/// Writes one history window's trades and cash transactions onto the account they belong to, as
/// `IbkrAccount::ActivitiesProcessor` does with the payload it is given.
pub trait HistoryActivities: Send + Sync {
    /// Imports the rows of `ibkr_account`'s payload onto `account` and returns the labels of the
    /// rows that failed. The others are imported.
    ///
    /// # Errors
    ///
    /// Any failure that stops the window; the importer retries it on a later sync.
    fn import_rows(
        &self,
        db: &Db,
        ibkr_account: &IbkrAccount,
        account: &Account,
        now: NaiveDateTime,
    ) -> impl Future<Output = anyhow::Result<Vec<String>>> + Send;
}

/// The production [`HistoryActivities`]: [`activities_processor::process`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessorActivities;

impl HistoryActivities for ProcessorActivities {
    async fn import_rows(
        &self,
        db: &Db,
        ibkr_account: &IbkrAccount,
        account: &Account,
        now: NaiveDateTime,
    ) -> anyhow::Result<Vec<String>> {
        activities_processor::process(db, ibkr_account, account, now).await?;
        // The processor does not report failed rows yet, so until it does, every row of a window
        // counts as imported.
        Ok(Vec::new())
    }
}

/// What a finished import reports (`IbkrItem::Importer#import`'s result hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    pub success: bool,
    /// Statement accounts written by the latest statement import.
    pub accounts_imported: usize,
}

/// Errors that stop [`Importer::import`]. Failures inside the history walk never reach here: they
/// are logged and the walk stops, as Sure's `import_history_window` rescues them.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Flex(#[from] FlexError),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// A failure inside one history window. Each one is logged and stops the walk for this sync.
#[derive(Debug, thiserror::Error)]
enum WindowError {
    #[error(transparent)]
    Flex(#[from] FlexError),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0:#}")]
    Activities(anyhow::Error),
    #[error("{0}")]
    State(String),
}

impl WindowError {
    /// The class name Sure's log message names.
    fn class_name(&self) -> &'static str {
        match self {
            Self::Flex(FlexError::Api { .. }) => "Provider::IbkrFlex::ApiError",
            Self::Flex(_) => "Provider::IbkrFlex::Error",
            Self::Parse(_) => "IbkrItem::ReportParser::ParseError",
            Self::Database(_) => "ActiveRecord::StatementInvalid",
            Self::Activities(_) | Self::State(_) => "StandardError",
        }
    }

    /// Sure's `no_statements_error?`: IBKR refused the window (1003), or it answered with well-formed
    /// XML that holds no statements. Other failures only stop this sync.
    fn is_no_statements(&self) -> bool {
        match self {
            Self::Flex(FlexError::Api { error_code, .. }) => error_code.as_deref() == Some("1003"),
            Self::Flex(_) => false,
            Self::Parse(_) => true,
            Self::Database(_) | Self::Activities(_) | Self::State(_) => false,
        }
    }
}

/// One linked account whose history is still to be walked.
#[derive(Debug, Clone)]
struct Pending {
    /// The `ibkr_accounts` row, as loaded before the window was fetched.
    account: IbkrAccount,
    /// The Sure account the IBKR account feeds.
    linked: Account,
    /// The saved `history` state, with its `account_id`.
    state: Map<String, Value>,
    /// The `from` of the state: the first day of the history not yet imported.
    from: NaiveDate,
}

/// `IbkrItem::Importer`: imports one item's latest statement and walks its history.
pub struct Importer<'a, S, A, C> {
    db: &'a Db,
    item: &'a IbkrItem,
    source: &'a S,
    activities: &'a A,
    clock: &'a C,
}

impl<S, A, C> fmt::Debug for Importer<'_, S, A, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Importer")
            .field("item_id", &self.item.id)
            .finish_non_exhaustive()
    }
}

impl<'a, S, A, C> Importer<'a, S, A, C>
where
    S: StatementSource,
    A: HistoryActivities,
    C: Clock,
{
    pub fn new(
        db: &'a Db,
        item: &'a IbkrItem,
        source: &'a S,
        activities: &'a A,
        clock: &'a C,
    ) -> Self {
        Self {
            db,
            item,
            source,
            activities,
            clock,
        }
    }

    /// Downloads the latest statement, writes it, then walks the history for up to
    /// [`HISTORY_TIME_BUDGET`].
    ///
    /// # Errors
    ///
    /// [`ImportError::Flex`] when the statement cannot be downloaded, including credential errors
    /// (the caller marks the item as needing an update), [`ImportError::Parse`] when it does not
    /// parse, and [`ImportError::Account`] or [`ImportError::Database`] when a write fails. The
    /// statement's writes roll back together.
    pub async fn import(&self) -> Result<ImportResult, ImportError> {
        let deadline = self.clock.now() + HISTORY_TIME_BUDGET;
        let xml = self.source.download_statement(None).await?;
        let parsed = report_parser::parse_on(&xml, self.clock.today())?;

        let accounts_imported = self.write_statement(&parsed).await?;

        while self.clock.now() < deadline && self.import_history_window().await? {}

        Ok(ImportResult {
            success: true,
            accounts_imported,
        })
    }

    /// Writes the statement's snapshot and accounts in one transaction and marks the item good.
    /// Returns the number of accounts written.
    async fn write_statement(&self, parsed: &Value) -> Result<usize, ImportError> {
        let now = self.now();
        let mut metadata = parsed["metadata"].as_object().cloned().unwrap_or_default();
        metadata.insert(
            "fetched_at".into(),
            json!(self.clock.now().to_rfc3339_opts(SecondsFormat::Secs, true)),
        );

        let mut tx = self.db.begin().await?;
        item_model::upsert_ibkr_snapshot(&mut tx, self.item.id, &Value::Object(metadata), now)
            .await?;

        let mut accounts_imported = 0;
        for account_data in parsed["accounts"].as_array().into_iter().flatten() {
            if text(account_data, "ibkr_account_id").is_none() {
                continue;
            }
            ibkr_account_model::upsert_from_ibkr_statement(
                &mut tx,
                self.item.id,
                account_data,
                now,
            )
            .await?;
            accounts_imported += 1;
        }

        item_model::set_status(&mut tx, self.item.id, ItemStatus::Good, now).await?;
        tx.commit().await?;
        Ok(accounts_imported)
    }

    /// Runs one history window. Returns whether the walk can go on in this sync. Failures are
    /// logged and stop the walk; an error while recording the failure propagates, as Sure's
    /// `rescue` body does.
    async fn import_history_window(&self) -> Result<bool, ImportError> {
        let mut pending = Vec::new();
        let mut range = None;
        match self.walk_window(&mut pending, &mut range).await {
            Ok(complete) => Ok(complete),
            Err(error) => self.stop_history(error, &pending, range).await,
        }
    }

    /// Fetches the most recent missing window (so an account linked later catches up without a
    /// hole) and imports it like the regular statement. A window is recorded only once all its rows
    /// are imported, so one cut short or with a failed row is fetched again, up to
    /// [`MAX_HISTORY_FAILURES`] syncs for the row.
    ///
    /// `pending` and `range` are filled in as the window runs, so the caller can recover from a
    /// failure at any step.
    async fn walk_window(
        &self,
        pending: &mut Vec<Pending>,
        range: &mut Option<(NaiveDate, NaiveDate)>,
    ) -> Result<bool, WindowError> {
        *pending = self.pending_windows().await?;
        let Some(latest_from) = pending.iter().map(|entry| entry.from).max() else {
            return Ok(false);
        };

        let to_date = minus_days(latest_from, 1);
        let oldest = self.oldest_available_date();
        let from_date = minus_days(to_date, WINDOW_LAST_OFFSET_DAYS).max(oldest);
        pending.retain(|entry| entry.from > to_date);

        *range = Some((from_date, to_date));
        let xml = self
            .source
            .download_statement(Some(StatementRange {
                from: from_date,
                to: to_date,
            }))
            .await?;
        let parsed = report_parser::parse_on(&xml, self.clock.today())?;
        let statements = parsed["accounts"].as_array().cloned().unwrap_or_default();

        let now = self.now();
        let mut complete = true;
        while let Some(entry) = pending.first().cloned() {
            let data = statements.iter().find(|row| {
                row.get("ibkr_account_id").and_then(Value::as_str)
                    == entry.account.ibkr_account_id.as_deref()
            });
            // Done once IBKR's reach is covered, the account did not exist yet, or IBKR answered
            // for another range than the one asked (it ignored fd/td).
            let done = from_date == oldest
                || data.is_none_or(|row| statement_from(row) != Some(from_date));
            let failed_rows = match data {
                Some(row) => self.import_history_rows(&entry, row, now).await?,
                None => Vec::new(),
            };
            if failed_rows.is_empty() || self.rows_skipped(&entry, &failed_rows).await? {
                let state = merged(
                    &entry.state,
                    [
                        ("from", json!(from_date.to_string())),
                        ("done", json!(done)),
                        ("failures", json!(0)),
                        ("row_failures", json!(0)),
                        ("parse_failures", json!(0)),
                    ],
                );
                self.save_state(&entry.account, state).await?;
            } else {
                complete = false;
            }
            pending.remove(0);
        }
        Ok(complete)
    }

    /// Records a failed window and returns whether the walk can go on (never, here).
    async fn stop_history(
        &self,
        error: WindowError,
        pending: &[Pending],
        range: Option<(NaiveDate, NaiveDate)>,
    ) -> Result<bool, ImportError> {
        let mut metadata = Map::new();
        if let WindowError::Flex(FlexError::Api {
            error_code: Some(code),
            ..
        }) = &error
        {
            metadata.insert("error_code".into(), json!(code));
        }
        self.capture(
            Level::Warn,
            format!(
                "IBKR history import stopped: {}: {error}",
                error.class_name()
            ),
            Value::Object(metadata),
            None,
        )
        .await?;

        // A window whose XML is malformed is more often a cut-off transfer, so it is retried more
        // times before it is skipped.
        if matches!(&error, WindowError::Parse(parse) if parse.is_malformed()) {
            return match range {
                Some((from, to)) => self.skip_unparseable_window(pending, from, to).await,
                None => Ok(false),
            };
        }
        if !error.is_no_statements() {
            return Ok(false);
        }

        for entry in pending {
            let failures = count(&entry.state, "failures") + 1;
            let state = merged(
                &entry.state,
                [
                    ("failures", json!(failures)),
                    ("done", json!(failures >= MAX_HISTORY_FAILURES)),
                ],
            );
            self.save_state(&entry.account, state).await?;
        }
        Ok(false)
    }

    /// Counts a row failure. Rows that keep failing are given up after [`MAX_HISTORY_FAILURES`]
    /// syncs, so they do not hold back the rest of the window or the older ones. Until then the
    /// account keeps the window, and the next sync fetches it again. Returns whether the rows are
    /// skipped.
    async fn rows_skipped(
        &self,
        entry: &Pending,
        failed_rows: &[String],
    ) -> Result<bool, WindowError> {
        let row_failures = count(&entry.state, "row_failures") + 1;
        let skipped = row_failures >= MAX_HISTORY_FAILURES;
        if !skipped {
            let state = merged(&entry.state, [("row_failures", json!(row_failures))]);
            self.save_state(&entry.account, state).await?;
        }

        self.capture(
            if skipped { Level::Error } else { Level::Warn },
            format!(
                "IBKR history rows {} after {row_failures} failed imports: {}",
                if skipped { "skipped" } else { "to retry" },
                failed_rows.join(", ")
            ),
            json!({
                "ibkr_account_id": entry.account.ibkr_account_id,
                "failed_rows": failed_rows,
            }),
            Some(&entry.account),
        )
        .await?;
        Ok(skipped)
    }

    /// Counts a window whose XML does not parse. After [`MAX_PARSE_FAILURES`] syncs it is skipped,
    /// and the walk goes on with the older windows. Always returns `false`: the walk stops here.
    async fn skip_unparseable_window(
        &self,
        pending: &[Pending],
        from_date: NaiveDate,
        to_date: NaiveDate,
    ) -> Result<bool, ImportError> {
        for entry in pending {
            let parse_failures = count(&entry.state, "parse_failures") + 1;
            if parse_failures < MAX_PARSE_FAILURES {
                let state = merged(&entry.state, [("parse_failures", json!(parse_failures))]);
                self.save_state(&entry.account, state).await?;
                continue;
            }

            self.capture(
                Level::Error,
                format!(
                    "IBKR history window {from_date}..{to_date} skipped: its XML did not parse in {parse_failures} syncs"
                ),
                json!({ "ibkr_account_id": entry.account.ibkr_account_id }),
                Some(&entry.account),
            )
            .await?;
            let state = merged(
                &entry.state,
                [
                    ("from", json!(from_date.to_string())),
                    ("done", json!(from_date == self.oldest_available_date())),
                    ("failures", json!(0)),
                    ("row_failures", json!(0)),
                    ("parse_failures", json!(0)),
                ],
            );
            self.save_state(&entry.account, state).await?;
        }
        Ok(false)
    }

    /// The linked accounts that still have history to walk.
    async fn pending_windows(&self) -> Result<Vec<Pending>, WindowError> {
        let mut conn = self.db.acquire().await?;
        let accounts = item_model::linked_ibkr_accounts(&mut conn, self.item.id).await?;
        let mut pending = Vec::new();
        for account in accounts {
            if let Some(entry) = self.history_state(&mut conn, account).await? {
                pending.push(entry);
            }
        }
        Ok(pending)
    }

    /// The walk state of one linked account, or `None` when there is nothing left to fetch or the
    /// account is not synced. The state is kept per linked Sure account, so linking another one
    /// walks back again.
    async fn history_state(
        &self,
        conn: &mut sqlx::PgConnection,
        account: IbkrAccount,
    ) -> Result<Option<Pending>, WindowError> {
        let Some(linked) = ibkr_account_model::current_account(&mut *conn, account.id).await?
        else {
            return Ok(None);
        };
        if matches!(
            linked.status,
            Some(AccountStatus::Disabled | AccountStatus::PendingDeletion)
        ) {
            return Ok(None);
        }

        let metadata = account
            .institution_metadata
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let linked_id = linked.id.to_string();
        let mut state = metadata
            .get("history")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if state.get("account_id").and_then(Value::as_str) != Some(linked_id.as_str()) {
            state = Map::new();
            state.insert("account_id".into(), json!(linked_id));
            state.insert(
                "from".into(),
                metadata
                    .get("statement_from_date")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }

        let Some(from) = state
            .get("from")
            .and_then(Value::as_str)
            .filter(|from| !from.trim().is_empty())
        else {
            return Ok(None);
        };
        if is_truthy(state.get("done")) {
            return Ok(None);
        }
        let from = parse_date(from).ok_or_else(|| {
            WindowError::State(format!("the history start {from:?} is not a date"))
        })?;
        if from <= self.oldest_available_date() {
            return Ok(None);
        }

        Ok(Some(Pending {
            account,
            linked,
            state,
            from,
        }))
    }

    /// Imports one window's trades and cash transactions onto the linked account, through a copy of
    /// the account whose stored payload is the window's. The stored payload stays the current
    /// statement's. Returns the labels of the rows that failed.
    async fn import_history_rows(
        &self,
        entry: &Pending,
        data: &Value,
        now: NaiveDateTime,
    ) -> Result<Vec<String>, WindowError> {
        let payload = json!({
            "trades": data.get("trades").cloned().unwrap_or(Value::Null),
            "cash_transactions": data.get("cash_transactions").cloned().unwrap_or(Value::Null),
        });
        let mut window_account = entry.account.clone();
        window_account.raw_activities_payload = Some(EncryptedJson::to_column(&payload));
        self.activities
            .import_rows(self.db, &window_account, &entry.linked, now)
            .await
            .map_err(WindowError::Activities)
    }

    /// Stores one account's history state, keeping the rest of its institution metadata.
    async fn save_state(
        &self,
        account: &IbkrAccount,
        state: Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE ibkr_accounts \
             SET institution_metadata = COALESCE(institution_metadata, '{}'::jsonb) \
                   || jsonb_build_object('history', $2::jsonb), \
                 updated_at = $3 \
             WHERE id = $1",
        )
        .bind(account.id)
        .bind(Value::Object(state))
        .bind(self.now())
        .execute(self.db)
        .await?;
        Ok(())
    }

    /// Writes a `DebugLogEntry` for the item, attached to the account's provider link when one is
    /// given.
    async fn capture(
        &self,
        level: Level,
        message: String,
        metadata: Value,
        account: Option<&IbkrAccount>,
    ) -> Result<(), sqlx::Error> {
        let mut entry = DebugLog::new(SYNC_ERROR, level, message, SOURCE)
            .with_metadata(metadata)
            .with_family_id(self.item.family_id)
            .with_provider_key(PROVIDER_KEY);
        if let Some(account) = account {
            let mut conn = self.db.acquire().await?;
            if let Some(link) =
                account_provider::find_for_provider(&mut conn, PROVIDER_TYPE, account.id).await?
            {
                entry = entry.with_account_provider_id(link.id);
            }
        }
        debug_log::capture(self.db, entry).await;
        Ok(())
    }

    /// The earliest statement IBKR keeps: January 1 of the year four years back (`Date.current`
    /// minus four years, at the start of the year).
    fn oldest_available_date(&self) -> NaiveDate {
        let today = self.clock.today();
        NaiveDate::from_ymd_opt(today.year() - 4, 1, 1).unwrap_or(today)
    }

    fn now(&self) -> NaiveDateTime {
        self.clock.now().naive_utc()
    }
}

/// `ibkr_accounts.institution_metadata["history"]` with `updated` values set.
fn merged<const N: usize>(
    state: &Map<String, Value>,
    changes: [(&str, Value); N],
) -> Map<String, Value> {
    let mut next = state.clone();
    for (key, value) in changes {
        next.insert(key.to_string(), value);
    }
    next
}

/// A string field of a statement row, when it is not blank.
fn text<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

/// The `from_date` of a row's statement, when it is a date.
fn statement_from(row: &Value) -> Option<NaiveDate> {
    row.get("statement")
        .and_then(|statement| statement.get("from_date"))
        .and_then(Value::as_str)
        .and_then(parse_date)
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// A counter kept in the history state; a missing or non-numeric value counts as zero.
fn count(state: &Map<String, Value>, key: &str) -> i64 {
    state.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Ruby truthiness of a stored value: anything but absent, null or false.
fn is_truthy(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Null) | Some(Value::Bool(false)))
}

fn minus_days(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_sub_days(Days::new(days))
        .unwrap_or(NaiveDate::MIN)
}
