//! Port of `Account::ProviderImportAdapter#import_transaction` with its helpers
//! (`find_duplicate_transaction`, `find_scheduled_transaction`, `detect_activity_label`,
//! `apply_provider_extra`, `keep_name_sources`, `matched_transfer_for`).
//!
//! Not ported, because Interactive Brokers never sends them or Goals are not ported: `category_id`,
//! `merchant`, `notes`, `pending_transaction_id`, the pending reconciliation (incoming pending,
//! auto-excluded pending, `find_pending_transaction*`, fuzzy and low-confidence suggestions,
//! `clear_pending_flags_from_extra`), and GoalPledge reconciliation. An incoming transaction is
//! therefore always booked, as if `incoming_pending` were false.

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate, NaiveDateTime};
use feat_transfers::model::{self as transfers, TransferError, TransferView};
use kernel::models::{
    Account, Entry, ReconciledStatus, Transaction, TransactionKind, TransferStatus,
};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;

use super::{ImportAdapter, ImportError};

/// `Account::ProviderImportAdapter::SCHEDULED_MATCH_WINDOW_DAYS`.
const SCHEDULED_MATCH_WINDOW_DAYS: i64 = 7;
/// `entries.amount` is `numeric(19,4)`; Rails rounds an assigned amount to that scale.
const AMOUNT_SCALE: u32 = 4;
/// `Transaction::INTERNAL_MOVEMENT_LABELS`.
const INTERNAL_MOVEMENT_LABELS: [&str; 4] = ["Transfer", "Sweep In", "Sweep Out", "Exchange"];
/// Set on an entry that was claimed from a pending transaction; its date then stays put on re-import.
const AUTO_CLAIMED_PENDING_IDS: &str = "auto_claimed_pending_ids";
/// The skip reason of an entry the user changed, the only one whose provider namespaces refresh.
const USER_MODIFIED: &str = "user_modified";

/// Whether an incoming transaction may claim an existing manual or CSV entry, or a scheduled one.
/// Sure's `allow_heuristic_matching`, as an enum so call sites read without a bare `bool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeuristicMatching {
    /// Claim likely duplicates by amount, currency and date.
    #[default]
    Allowed,
    /// Only an entry with the same external id and source is considered.
    Disabled,
}

/// The arguments of [`ImportAdapter::import_transaction`].
#[derive(Debug, Clone)]
pub struct ImportTransaction {
    /// The provider's id for the transaction, unique per account and source.
    pub external_id: String,
    pub amount: Decimal,
    pub currency: String,
    pub date: NaiveDate,
    pub name: String,
    pub source: String,
    /// The kind the provider asks for. Account-type rules take precedence over it.
    pub kind: Option<TransactionKind>,
    /// Provider metadata merged into `transactions.extra`.
    pub extra: Option<Value>,
    pub investment_activity_label: Option<String>,
    pub heuristic_matching: HeuristicMatching,
    /// Top-level `extra` keys the provider owns outright: replaced, not deep-merged.
    pub replace_extra_namespaces: Vec<String>,
    /// Keys, per namespace, that `name` was built from. A protected entry keeps their stored values.
    pub name_extra_keys: BTreeMap<String, Vec<String>>,
}

impl ImportTransaction {
    /// The arguments every import needs. Everything else takes Sure's defaults until a setter
    /// changes it.
    pub fn new(
        external_id: impl Into<String>,
        amount: Decimal,
        currency: impl Into<String>,
        date: NaiveDate,
        name: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        Self {
            external_id: external_id.into(),
            amount,
            currency: currency.into(),
            date,
            name: name.into(),
            source: source.into(),
            kind: None,
            extra: None,
            investment_activity_label: None,
            heuristic_matching: HeuristicMatching::default(),
            replace_extra_namespaces: Vec::new(),
            name_extra_keys: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_kind(mut self, kind: TransactionKind) -> Self {
        self.kind = Some(kind);
        self
    }

    #[must_use]
    pub fn with_extra(mut self, extra: Value) -> Self {
        self.extra = Some(extra);
        self
    }

    #[must_use]
    pub fn with_investment_activity_label(mut self, label: impl Into<String>) -> Self {
        self.investment_activity_label = Some(label.into());
        self
    }

    #[must_use]
    pub fn with_heuristic_matching(mut self, matching: HeuristicMatching) -> Self {
        self.heuristic_matching = matching;
        self
    }

    #[must_use]
    pub fn with_replace_extra_namespaces<I, S>(mut self, namespaces: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.replace_extra_namespaces = namespaces.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_name_extra_keys(mut self, keys: BTreeMap<String, Vec<String>>) -> Self {
        self.name_extra_keys = keys;
        self
    }
}

impl ImportAdapter {
    /// Imports or updates one booked transaction on the adapter's account and returns its entry.
    ///
    /// Runs in the caller's transaction and requests no sync; the provider syncer schedules one
    /// per account. An entry the user or an import lock protects is left as it is and recorded as
    /// skipped, apart from refreshing the provider's own `extra` namespaces when the user modified it.
    ///
    /// # Errors
    ///
    /// `ImportError::Invalid` when `external_id` or `source` is blank, or when an entry with the
    /// same external id and source is not a transaction. `ImportError::Db` when a query fails.
    pub async fn import_transaction(
        &mut self,
        conn: &mut PgConnection,
        args: ImportTransaction,
        now: NaiveDateTime,
    ) -> Result<Entry, ImportError> {
        if args.external_id.trim().is_empty() {
            return Err(ImportError::Invalid("external_id is required".to_string()));
        }
        if args.source.trim().is_empty() {
            return Err(ImportError::Invalid("source is required".to_string()));
        }

        let account = self.account().clone();
        let amount = kernel::money::round(args.amount, AMOUNT_SCALE);

        let mut work =
            match find_by_external_id(conn, account.id, &args.external_id, &args.source).await? {
                Some(entry) => {
                    let transaction = load_transaction(conn, &entry, &args.external_id).await?;
                    let work = Working::stored(entry, transaction);
                    if let Some(reason) = Self::determine_skip_reason(&work.entry) {
                        return self.skip_protected(conn, &args, work, reason, now).await;
                    }
                    work
                }
                None => Working::created(account.id, &args.external_id, &args.source, now),
            };

        if work.is_new() && args.heuristic_matching == HeuristicMatching::Allowed {
            if let Some(entry) =
                find_scheduled(conn, account.id, args.date, amount, &args.currency).await?
            {
                // A booked version of an entry the user entered ahead of time takes the
                // provider's date. The locks below still keep a locked date where it is.
                let transaction = load_transaction(conn, &entry, &args.external_id).await?;
                work = Working::stored(entry, transaction);
                work.entry.external_id = Some(args.external_id.clone());
                work.entry.source = Some(args.source.clone());
                work.entry.date = Some(args.date);
            } else if let Some(entry) =
                find_duplicate(conn, account.id, args.date, amount, &args.currency).await?
            {
                if ImportAdapter::determine_skip_reason(&entry).is_some() {
                    // Link the protected duplicate to this provider so later syncs find it, but
                    // leave its values alone.
                    let mut linked = entry;
                    linked.external_id = Some(args.external_id.clone());
                    linked.source = Some(args.source.clone());
                    linked.updated_at = now;
                    update_entry(conn, &linked).await?;
                    let reason = Self::determine_skip_reason(&linked).unwrap_or("protected");
                    self.record_skip(&linked, reason);
                    return Ok(linked);
                }
                let transaction = load_transaction(conn, &entry, &args.external_id).await?;
                work = Working::stored(entry, transaction);
                work.entry.external_id = Some(args.external_id.clone());
                work.entry.source = Some(args.source.clone());
            }
        }

        let is_new = work.is_new();

        // A claimed entry whose stored extra records an auto-claimed pending keeps the date it
        // was first claimed on, rather than the provider's booking date.
        let effective_date =
            if !is_new && has_key(&work.transaction.extra, AUTO_CLAIMED_PENDING_IDS) {
                work.entry.date
            } else {
                Some(args.date)
            };

        // A date, amount or currency the user changed without marking the entry user_modified is
        // still locked. Amount and currency only make sense together, so a lock on either keeps both.
        let date_locked = !is_new && is_locked(work.entry.locked_attributes.as_ref(), "date");
        let amount_locked = !is_new
            && (is_locked(work.entry.locked_attributes.as_ref(), "amount")
                || is_locked(work.entry.locked_attributes.as_ref(), "currency"));
        if !date_locked {
            work.entry.date = effective_date;
        }
        if !amount_locked {
            work.entry.amount = amount;
            work.entry.currency = Some(args.currency.clone());
        }

        // `enrich_attribute(:name, ...)`: a locked name keeps its value, and a changed one is
        // logged as a provider enrichment once the entry is stored. Sure logs only for an entry
        // that already existed, never for one this import creates.
        let name_enriched = !is_locked(work.entry.locked_attributes.as_ref(), "name")
            && work.entry.name != args.name;
        if name_enriched {
            work.entry.name = args.name.clone();
        }
        let log_name = name_enriched && !is_new;

        if let Some(extra) = apply_provider_extra(
            &work.transaction.extra,
            args.extra.as_ref(),
            &args.replace_extra_namespaces,
        ) {
            work.transaction.extra = extra;
        }

        let detected = match args.investment_activity_label.clone() {
            Some(label) => Some(label),
            None if account.accountable_type.as_deref() == Some("Investment") => {
                detect_activity_label(&args.name).map(str::to_string)
            }
            None => None,
        };

        // Account-type rules and activity labels win over the provider's kind; the provider's kind
        // is the fallback for a standard leg.
        let mut auto_kind = None;
        let mut auto_category = None;
        let label = detected.as_deref();
        if label.is_some_and(|label| INTERNAL_MOVEMENT_LABELS.contains(&label)) {
            auto_kind = Some(TransactionKind::FundsMovement);
        } else if label == Some("Contribution") && is_investment_or_crypto(&account) {
            auto_kind = Some(TransactionKind::InvestmentContribution);
            let category =
                transfers::investment_contributions_category(&mut *conn, account.family_id)
                    .await
                    .map_err(transfer_error)?;
            auto_category = Some(category.id);
        } else if account.accountable_type.as_deref() == Some("Loan")
            && work.entry.amount < Decimal::ZERO
        {
            auto_kind = Some(TransactionKind::LoanPayment);
        }
        let auto_kind = auto_kind.or(args.kind);

        if let Some(label) = label.filter(|label| !label.trim().is_empty())
            && work
                .transaction
                .investment_activity_label
                .as_deref()
                .is_none_or(|stored| stored.trim().is_empty())
        {
            work.transaction.investment_activity_label = Some(label.to_string());
        }

        if let Some(auto_kind) = auto_kind {
            // A leg already matched to a confirmed or unconfirmed transfer takes its kind from the
            // transfer. An unconfirmed auto-match leaves the leg with its own kind.
            let transfer = if is_new {
                None
            } else {
                matched_transfer(conn, work.transaction.id).await?
            }
            .filter(|view| view.transfer.status != TransferStatus::Pending);
            work.transaction.kind = match transfer {
                Some(view) => view.kind_for_leg(work.transaction.id),
                None => auto_kind,
            };
        }

        // The category only belongs to a contribution; a matched transfer can make the leg a plain
        // transfer above, which carries none.
        if let Some(category_id) = auto_category
            && work.transaction.category_id.is_none()
            && work.transaction.kind == TransactionKind::InvestmentContribution
        {
            work.transaction.category_id = Some(category_id);
        }

        save(conn, work, log_name.then_some(args.source.as_str()), now).await
    }

    /// The protected path: an entry the user or an import lock protects is recorded as skipped and
    /// returned unchanged, except that a user-modified entry gets its provider namespaces refreshed.
    async fn skip_protected(
        &mut self,
        conn: &mut PgConnection,
        args: &ImportTransaction,
        mut work: Working,
        reason: &'static str,
        now: NaiveDateTime,
    ) -> Result<Entry, ImportError> {
        // Only the namespaces the provider declares are refreshed. `extra` is not uniformly
        // provider-owned (a user-typed exchange rate lives there too), so the whole payload is never
        // merged. An import lock is the stronger claim and keeps the entry as it is.
        if reason == USER_MODIFIED && !work.entry.import_locked {
            let owned = args
                .extra
                .as_ref()
                .and_then(Value::as_object)
                .map(|extra| slice_namespaces(extra, &args.replace_extra_namespaces));
            let owned = keep_name_sources(&work.transaction.extra, owned, &args.name_extra_keys);
            if let Some(extra) = apply_provider_extra(
                &work.transaction.extra,
                owned.as_ref(),
                &args.replace_extra_namespaces,
            ) && extra != work.transaction.extra
            {
                work.transaction.extra = extra;
                work.transaction.updated_at = now;
                update_transaction(conn, &work.transaction).await?;
            }
        }
        self.record_skip(&work.entry, reason);
        Ok(work.entry)
    }
}

/// The entry an import works on, with its transaction. `stored` keeps the rows as they were read,
/// so a save writes only what changed; it is `None` for an entry this import creates.
struct Working {
    entry: Entry,
    transaction: Transaction,
    stored: Option<(Entry, Transaction)>,
}

impl Working {
    fn stored(entry: Entry, transaction: Transaction) -> Self {
        Self {
            stored: Some((entry.clone(), transaction.clone())),
            entry,
            transaction,
        }
    }

    fn created(account_id: Uuid, external_id: &str, source: &str, now: NaiveDateTime) -> Self {
        let transaction = Transaction {
            id: Uuid::new_v4(),
            category_id: None,
            created_at: now,
            external_id: None,
            extra: json!({}),
            investment_activity_label: None,
            kind: TransactionKind::Standard,
            locked_attributes: Some(json!({})),
            merchant_id: None,
            provider_entry_reference: None,
            transfer_id: None,
            updated_at: now,
        };
        let entry = Entry {
            id: Uuid::new_v4(),
            account_id,
            amount: Decimal::ZERO,
            created_at: now,
            currency: None,
            date: None,
            entryable_id: Some(transaction.id),
            entryable_type: Some("Transaction".to_string()),
            excluded: false,
            external_id: Some(external_id.to_string()),
            idempotency_key: None,
            import_id: None,
            import_locked: false,
            locked_attributes: Some(json!({})),
            name: String::new(),
            notes: None,
            parent_entry_id: None,
            reconciled_status: ReconciledStatus::Unreconciled,
            plaid_id: None,
            reconciled_at: None,
            reconciled_by_import_id: None,
            reconciled_by_statement_id: None,
            source: Some(source.to_string()),
            updated_at: now,
            user_modified: false,
        };
        Self {
            entry,
            transaction,
            stored: None,
        }
    }

    fn is_new(&self) -> bool {
        self.stored.is_none()
    }
}

/// Sure's `find_or_initialize_by(external_id:, source:)` on the account's entries.
async fn find_by_external_id(
    conn: &mut PgConnection,
    account_id: Uuid,
    external_id: &str,
    source: &str,
) -> Result<Option<Entry>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM entries WHERE account_id = $1 AND external_id = $2 AND source = $3 \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(account_id)
    .bind(external_id)
    .bind(source)
    .fetch_optional(&mut *conn)
    .await
}

/// The transaction an entry points at. Any other entry type with this external id is a collision.
async fn load_transaction(
    conn: &mut PgConnection,
    entry: &Entry,
    external_id: &str,
) -> Result<Transaction, ImportError> {
    let transaction = match (entry.entryable_type.as_deref(), entry.entryable_id) {
        (Some("Transaction"), Some(id)) => {
            sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?
        }
        _ => None,
    };
    transaction.ok_or_else(|| {
        ImportError::Invalid(format!(
            "Entry with external_id '{external_id}' already exists with different entryable type: {}",
            entry.entryable_type.as_deref().unwrap_or_default()
        ))
    })
}

/// Sure's `find_scheduled_transaction`: an entry the user entered ahead of its date (created before
/// it), with the same amount and currency, within a week. The closest date wins, then the oldest.
async fn find_scheduled(
    conn: &mut PgConnection,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
) -> Result<Option<Entry>, sqlx::Error> {
    let window = Duration::days(SCHEDULED_MATCH_WINDOW_DAYS);
    let candidates: Vec<Entry> = sqlx::query_as(
        "SELECT * FROM entries \
         WHERE account_id = $1 AND entryable_type = 'Transaction' AND external_id IS NULL \
           AND amount = $2 AND currency = $3 AND date BETWEEN $4 AND $5 \
           AND created_at < date \
         ORDER BY created_at, id",
    )
    .bind(account_id)
    .bind(amount)
    .bind(currency)
    .bind(date - window)
    .bind(date + window)
    .fetch_all(&mut *conn)
    .await?;
    Ok(candidates
        .into_iter()
        .min_by_key(|entry| (day_distance(entry.date, date), entry.created_at)))
}

/// Sure's `find_duplicate_transaction` at an exact date: an unlinked, top-level transaction with the
/// same amount and currency. The oldest wins.
async fn find_duplicate(
    conn: &mut PgConnection,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
) -> Result<Option<Entry>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM entries \
         WHERE account_id = $1 AND entryable_type = 'Transaction' AND amount = $2 \
           AND currency = $3 AND parent_entry_id IS NULL AND date = $4 AND external_id IS NULL \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(account_id)
    .bind(amount)
    .bind(currency)
    .bind(date)
    .fetch_optional(&mut *conn)
    .await
}

fn day_distance(entry_date: Option<NaiveDate>, date: NaiveDate) -> i64 {
    entry_date.map_or(i64::MAX, |entry_date| (entry_date - date).num_days().abs())
}

/// Sure's `matched_transfer_for`: the transfer whose inflow or outflow is this transaction, if any.
async fn matched_transfer(
    conn: &mut PgConnection,
    transaction_id: Uuid,
) -> Result<Option<TransferView>, ImportError> {
    let transfer_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers \
         WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1 \
         ORDER BY id LIMIT 1",
    )
    .bind(transaction_id)
    .fetch_optional(&mut *conn)
    .await?;
    match transfer_id {
        Some(id) => transfers::load(conn, id)
            .await
            .map(Some)
            .map_err(transfer_error),
        None => Ok(None),
    }
}

fn transfer_error(error: TransferError) -> ImportError {
    match error {
        TransferError::Db(error) => ImportError::Db(error),
        other => ImportError::Invalid(other.to_string()),
    }
}

/// Sure's `apply_provider_extra`: the new `extra` for a transaction whose stored value is
/// `existing`, or `None` when the provider sent nothing. Namespaces the provider replaces are dropped
/// first, then the rest is deep-merged over the stored value.
fn apply_provider_extra(
    existing: &Value,
    extra: Option<&Value>,
    replace_extra_namespaces: &[String],
) -> Option<Value> {
    let extra = extra.filter(|value| is_present(value))?;
    let incoming = extra.as_object().cloned().unwrap_or_default();
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    for namespace in replace_extra_namespaces {
        if incoming.contains_key(namespace) {
            merged.remove(namespace);
        }
    }
    deep_merge(&mut merged, incoming);
    Some(Value::Object(merged))
}

/// ActiveSupport's `deep_merge`: objects merge key by key, anything else is replaced.
fn deep_merge(into: &mut Map<String, Value>, from: Map<String, Value>) {
    for (key, value) in from {
        match (into.get_mut(&key), value) {
            (Some(Value::Object(stored)), Value::Object(incoming)) => {
                deep_merge(stored, incoming);
            }
            (_, value) => {
                into.insert(key, value);
            }
        }
    }
}

/// Sure's `keep_name_sources`: a protected entry keeps the stored values of the keys its name was
/// built from, so the name and the data it came from cannot drift apart. A key with nothing stored
/// yet takes the incoming value.
fn keep_name_sources(
    stored: &Value,
    owned: Option<Value>,
    name_extra_keys: &BTreeMap<String, Vec<String>>,
) -> Option<Value> {
    let mut owned = owned?;
    if name_extra_keys.is_empty() {
        return Some(owned);
    }
    if let (Value::Object(owned_map), Some(stored_map)) = (&mut owned, stored.as_object()) {
        for (namespace, keys) in name_extra_keys {
            let (Some(Value::Object(owned_namespace)), Some(Value::Object(stored_namespace))) =
                (owned_map.get_mut(namespace), stored_map.get(namespace))
            else {
                continue;
            };
            for key in keys {
                if let Some(value) = stored_namespace.get(key) {
                    owned_namespace.insert(key.clone(), value.clone());
                }
            }
        }
    }
    Some(owned)
}

/// The top-level keys of `extra` that are among `namespaces`, as an object.
fn slice_namespaces(extra: &Map<String, Value>, namespaces: &[String]) -> Value {
    let sliced = extra
        .iter()
        .filter(|(key, _)| namespaces.contains(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Value::Object(sliced)
}

/// Sure's `detect_activity_label`: the few obvious patterns, kept conservative on purpose.
fn detect_activity_label(name: &str) -> Option<&'static str> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    if starts_with_word(&name, "dividend")
        || contains_word(&name, "dividend payment")
        || contains_word(&name, "qualified dividend")
        || contains_word(&name, "ordinary dividend")
    {
        Some("Dividend")
    } else if starts_with_word(&name, "interest")
        || contains_word(&name, "interest income")
        || contains_word(&name, "interest payment")
    {
        Some("Interest")
    } else if starts_with_word(&name, "fee")
        || contains_word(&name, "management fee")
        || contains_word(&name, "advisory fee")
        || contains_word(&name, "transaction fee")
    {
        Some("Fee")
    } else if contains_word(&name, "employer match")
        || contains_word(&name, "employer contribution")
        || contains_401(&name)
        || contains_word(&name, "ira contribution")
        || contains_word(&name, "roth contribution")
    {
        Some("Contribution")
    } else {
        None
    }
}

/// Regex `\w`, which Ruby matches as ASCII.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn at_word_start(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c))
}

fn at_word_end(text: &str, index: usize) -> bool {
    text[index..]
        .chars()
        .next()
        .is_none_or(|c| !is_word_char(c))
}

/// `/^word\b/`
fn starts_with_word(text: &str, word: &str) -> bool {
    text.starts_with(word) && at_word_end(text, word.len())
}

/// `/\bphrase\b/`
fn contains_word(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(index, matched)| {
        at_word_start(text, index) && at_word_end(text, index + matched.len())
    })
}

/// `/\b401[k\(]/`
fn contains_401(text: &str) -> bool {
    text.match_indices("401").any(|(index, _)| {
        at_word_start(text, index)
            && text[index + 3..]
                .chars()
                .next()
                .is_some_and(|c| c == 'k' || c == '(')
    })
}

/// Sure's `Transaction.pending_extra?`-style check for a key holding a value.
fn is_present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Number(_) => true,
    }
}

fn has_key(extra: &Value, key: &str) -> bool {
    extra.as_object().is_some_and(|map| map.contains_key(key))
}

/// Whether an attribute holds a lock (`locked?`: the key is present with a timestamp).
fn is_locked(locks: Option<&Value>, attribute: &str) -> bool {
    locks
        .and_then(|locks| locks.get(attribute))
        .is_some_and(is_present)
}

fn is_investment_or_crypto(account: &Account) -> bool {
    matches!(
        account.accountable_type.as_deref(),
        Some("Investment" | "Crypto")
    )
}

/// Sure's `Enrichable#enrich_attribute` for a provider's name: writes the provenance row for an
/// existing entry, one per (entry, source, attribute).
async fn log_name_enrichment(
    conn: &mut PgConnection,
    entry_id: Uuid,
    name: &str,
    source: &str,
    now: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO data_enrichments \
         (enrichable_type, enrichable_id, attribute_name, value, source, metadata, created_at, updated_at) \
         VALUES ('Entry', $1, 'name', $2, $3, '{}', $4, $4) \
         ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name) \
         DO UPDATE SET value = EXCLUDED.value, metadata = EXCLUDED.metadata, updated_at = EXCLUDED.updated_at",
    )
    .bind(entry_id)
    .bind(Json(Value::String(name.to_string())))
    .bind(source)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Writes what changed: a new entry is inserted with its transaction, a stored one is updated
/// only where its rows differ from what was read.
async fn save(
    conn: &mut PgConnection,
    mut work: Working,
    name_source: Option<&str>,
    now: NaiveDateTime,
) -> Result<Entry, ImportError> {
    match work.stored.take() {
        None => {
            insert_transaction(conn, &work.transaction).await?;
            insert_entry(conn, &work.entry).await?;
        }
        Some((stored_entry, stored_transaction)) => {
            if work.transaction != stored_transaction {
                work.transaction.updated_at = now;
                update_transaction(conn, &work.transaction).await?;
            }
            if work.entry != stored_entry {
                work.entry.updated_at = now;
                update_entry(conn, &work.entry).await?;
            }
        }
    }
    if let Some(source) = name_source {
        log_name_enrichment(conn, work.entry.id, &work.entry.name, source, now).await?;
    }
    Ok(work.entry)
}

async fn insert_transaction(
    conn: &mut PgConnection,
    transaction: &Transaction,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO transactions (id, category_id, created_at, external_id, extra, \
           investment_activity_label, kind, locked_attributes, merchant_id, \
           provider_entry_reference, transfer_id, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(transaction.id)
    .bind(transaction.category_id)
    .bind(transaction.created_at)
    .bind(&transaction.external_id)
    .bind(&transaction.extra)
    .bind(&transaction.investment_activity_label)
    .bind(transaction.kind)
    .bind(&transaction.locked_attributes)
    .bind(transaction.merchant_id)
    .bind(&transaction.provider_entry_reference)
    .bind(transaction.transfer_id)
    .bind(transaction.updated_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn update_transaction(
    conn: &mut PgConnection,
    transaction: &Transaction,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE transactions SET category_id = $2, extra = $3, investment_activity_label = $4, \
           kind = $5, updated_at = $6 WHERE id = $1",
    )
    .bind(transaction.id)
    .bind(transaction.category_id)
    .bind(&transaction.extra)
    .bind(&transaction.investment_activity_label)
    .bind(transaction.kind)
    .bind(transaction.updated_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn insert_entry(conn: &mut PgConnection, entry: &Entry) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, created_at, currency, date, entryable_id, \
           entryable_type, excluded, external_id, import_locked, locked_attributes, name, \
           reconciled_status, source, updated_at, user_modified) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
    )
    .bind(entry.id)
    .bind(entry.account_id)
    .bind(entry.amount)
    .bind(entry.created_at)
    .bind(&entry.currency)
    .bind(entry.date)
    .bind(entry.entryable_id)
    .bind(&entry.entryable_type)
    .bind(entry.excluded)
    .bind(&entry.external_id)
    .bind(entry.import_locked)
    .bind(&entry.locked_attributes)
    .bind(&entry.name)
    .bind(entry.reconciled_status)
    .bind(&entry.source)
    .bind(entry.updated_at)
    .bind(entry.user_modified)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Writes the fields an import can change. Identity fields are included because a claimed entry
/// gets its provider's external id and source.
async fn update_entry(conn: &mut PgConnection, entry: &Entry) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE entries SET external_id = $2, source = $3, amount = $4, currency = $5, date = $6, \
           name = $7, updated_at = $8 WHERE id = $1",
    )
    .bind(entry.id)
    .bind(&entry.external_id)
    .bind(&entry.source)
    .bind(entry.amount)
    .bind(&entry.currency)
    .bind(entry.date)
    .bind(&entry.name)
    .bind(entry.updated_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
