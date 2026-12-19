//! Runs a family's rules one after another, top to bottom (Sure's `Rule::Runner` and
//! `Rule#apply`).
//!
//! - Top rule wins: once a rule sets an attribute on a transaction, rules further down leave that
//!   attribute alone in the same run, even when the value was already set or is locked. Tags are
//!   additive and claim nothing.
//! - Stop processing: a transaction matched by a rule with `stop_processing` is not touched by
//!   any rule further down.
//! - The active rules above the requested ones run first, in order, so applying a single rule
//!   gives the result of its turn in the full run. Rules below the last requested rule do not
//!   run, and inactive rules above are skipped.
//! - With `transaction_ids` every rule only looks at those transactions ("apply immediately"
//!   after a change by hand). Rules that match none of them are skipped without a run record.
//!
//! One run per family at a time, guarded by a PostgreSQL advisory lock: a busy lock is
//! [`RunError::LockBusy`] so the calling job can retry instead of dropping the run.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::debug_log::{self, DebugLog, Level};
use md5::{Digest, Md5};
use serde_json::json;
use uuid::Uuid;

use crate::executors::{Ctx, executor_for};
use crate::matching::{self, MatchError};
use crate::model::{self, RuleDef, RuleRun};

pub const SEND_EMAIL_ACTION: &str = "send_email_notification";

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// `Rule::Runner::LockBusy`.
    #[error("Rules are already running for family {0}")]
    LockBusy(Uuid),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `Rule::ApplyFailed`: an action failed after earlier actions had saved their changes.
#[derive(Debug)]
pub struct ApplyFailed {
    pub message: String,
    pub modified_count: i32,
}

/// `Rule::Runner.advisory_lock_key`: `Digest::MD5.hexdigest("rule_runner:<family>").to_i(16) %
/// 2**62`.
pub fn advisory_lock_key(family_id: Uuid) -> i64 {
    let digest = Md5::digest(format!("rule_runner:{family_id}").as_bytes());
    let value = u128::from_be_bytes(digest.into());
    (value % (1u128 << 62)) as i64
}

/// What a run is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionType {
    Manual,
    Scheduled,
    Immediate,
}

impl ExecutionType {
    pub fn as_str(self) -> &'static str {
        match self {
            ExecutionType::Manual => "manual",
            ExecutionType::Scheduled => "scheduled",
            ExecutionType::Immediate => "immediate",
        }
    }
}

pub struct Runner {
    family_id: Uuid,
    rule_ids: HashSet<Uuid>,
    execution_type: ExecutionType,
    ignore_attribute_locks: bool,
    transaction_ids: Option<Vec<Uuid>>,
    claimed_ids: HashMap<String, HashSet<Uuid>>,
    stopped_ids: HashSet<Uuid>,
    errors_by_rule_id: HashMap<Uuid, String>,
    /// Transactions the run changed itself.
    pub changed_now_count: i32,
}

/// `Rule#apply`: the actions in turn on `ids`, each leaving alone the transactions a rule above
/// claimed for an attribute it would set. Returns how many changes the actions made in total.
pub async fn apply(
    ctx: Ctx<'_>,
    def: &RuleDef,
    ids: &[Uuid],
    claimed_ids: &HashMap<String, HashSet<Uuid>>,
    ignore_attribute_locks: bool,
    skip_action_types: &[&str],
) -> Result<i32, ApplyFailed> {
    let mut total_modified = 0;
    for action in &def.actions {
        if skip_action_types.contains(&action.action_type.as_str()) {
            continue;
        }
        let Some(executor) = executor_for(&action.action_type) else {
            return Err(ApplyFailed {
                message: format!("Unsupported action type: {}", action.action_type),
                modified_count: total_modified,
            });
        };
        let excluded: HashSet<Uuid> = executor
            .blocking_attributes()
            .iter()
            .flat_map(|attribute| claimed_ids.get(*attribute).into_iter().flatten().copied())
            .collect();
        let action_ids: Vec<Uuid> = ids
            .iter()
            .filter(|id| !excluded.contains(id))
            .copied()
            .collect();
        match executor
            .execute(ctx, &action_ids, action, ignore_attribute_locks)
            .await
        {
            Ok(count) => total_modified += count,
            Err(error) => {
                return Err(ApplyFailed {
                    message: format!("ActiveRecord::StatementInvalid: {error}"),
                    modified_count: total_modified,
                });
            }
        }
    }
    Ok(total_modified)
}

impl Runner {
    pub fn new(
        family_id: Uuid,
        rule_ids: impl IntoIterator<Item = Uuid>,
        execution_type: ExecutionType,
    ) -> Self {
        Self {
            family_id,
            rule_ids: rule_ids.into_iter().collect(),
            execution_type,
            ignore_attribute_locks: false,
            transaction_ids: None,
            claimed_ids: HashMap::new(),
            stopped_ids: HashSet::new(),
            errors_by_rule_id: HashMap::new(),
            changed_now_count: 0,
        }
    }

    /// Runs the requested rules with the attribute locks ignored ("Apply rule", "Apply all").
    pub fn ignoring_attribute_locks(mut self) -> Self {
        self.ignore_attribute_locks = true;
        self
    }

    /// Restricts every rule to these transactions.
    pub fn for_transactions(mut self, ids: Vec<Uuid>) -> Self {
        self.transaction_ids = Some(ids);
        self
    }

    /// The error the rule raised in this run, if any.
    pub fn error_for(&self, rule_id: Uuid) -> Option<&str> {
        self.errors_by_rule_id.get(&rule_id).map(String::as_str)
    }

    pub fn errors(&self) -> impl Iterator<Item = &str> {
        self.errors_by_rule_id.values().map(String::as_str)
    }

    /// The run records created, one per executed rule.
    pub async fn run(&mut self, db: &Db) -> Result<Vec<RuleRun>, RunError> {
        if self.rule_ids.is_empty() {
            return Ok(Vec::new());
        }
        // One leased connection for lock and unlock: the unlock must run on the PostgreSQL
        // session that took the lock.
        let mut lock = db.acquire().await?;
        let key = advisory_lock_key(self.family_id);
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *lock)
            .await?;
        if !acquired {
            return Err(RunError::LockBusy(self.family_id));
        }
        let result = self.run_rules(db).await;
        let released = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .execute(&mut *lock)
            .await;
        let runs = result?;
        released?;
        Ok(runs)
    }

    async fn run_rules(&mut self, db: &Db) -> Result<Vec<RuleRun>, RunError> {
        let mut conn = db.acquire().await?;
        let rules = model::ordered_rules(&mut conn, self.family_id).await?;
        drop(conn);
        let defs = model::load_defs(db, rules).await?;

        let mut runs = Vec::new();
        let mut remaining = self.rule_ids.clone();
        for def in &defs {
            if remaining.is_empty() {
                break;
            }
            let run = if remaining.remove(&def.rule.id) {
                self.execute(db, def, self.ignore_attribute_locks, &[])
                    .await?
            } else if def.rule.active {
                let skip = self.deferred_action_types();
                self.execute(db, def, false, &skip).await?
            } else {
                continue;
            };
            runs.extend(run);
        }
        Ok(runs)
    }

    /// In an immediate run the active rules above don't send their emails: only rules marked
    /// "apply immediately" email right away, the others keep emailing from the nightly run.
    fn deferred_action_types(&self) -> Vec<&'static str> {
        if self.transaction_ids.is_some() {
            vec![SEND_EMAIL_ACTION]
        } else {
            Vec::new()
        }
    }

    fn record_claims(&mut self, def: &RuleDef, matched_ids: &[Uuid], reserved: &[&'static str]) {
        for attribute in reserved {
            self.claimed_ids
                .entry((*attribute).to_string())
                .or_default()
                .extend(matched_ids.iter().copied());
        }
        if def.rule.stop_processing {
            self.stopped_ids.extend(matched_ids.iter().copied());
        }
    }

    /// The attributes the rule's actions reserve. An action that cannot be resolved (an unknown
    /// action type from an import) sets nothing, so it claims nothing and does not abort the run.
    async fn reserved_attributes(&self, db: &Db, def: &RuleDef) -> Vec<&'static str> {
        let ctx = Ctx {
            db,
            family_id: self.family_id,
            now: Utc::now().naive_utc(),
        };
        let mut reserved = Vec::new();
        for action in &def.actions {
            let Some(executor) = executor_for(&action.action_type) else {
                continue;
            };
            if !executor.reserves_claimed_attributes() {
                continue;
            }
            match executor.actionable(ctx, action.value.as_deref()).await {
                Ok(true) => reserved.extend_from_slice(executor.claimed_attributes()),
                Ok(false) => {}
                Err(error) => tracing::error!(
                    %error,
                    action_id = %action.id,
                    "Rule::Runner could not read claims of an action"
                ),
            }
        }
        reserved
    }

    async fn execute(
        &mut self,
        db: &Db,
        def: &RuleDef,
        ignore_attribute_locks: bool,
        skip_action_types: &[&str],
    ) -> Result<Option<RuleRun>, RunError> {
        let executed_at = Utc::now().naive_utc();
        let mut matched_ids: Vec<Uuid> = Vec::new();
        let outcome = self
            .execute_inner(
                db,
                def,
                ignore_attribute_locks,
                skip_action_types,
                executed_at,
                &mut matched_ids,
            )
            .await;
        // Claims hold even when the rule failed halfway, so a rule further down never overwrites
        // what this rule may already have set.
        let reserved = self.reserved_attributes(db, def).await;
        self.record_claims(def, &matched_ids, &reserved);
        outcome
    }

    async fn execute_inner(
        &mut self,
        db: &Db,
        def: &RuleDef,
        ignore_attribute_locks: bool,
        skip_action_types: &[&str],
        executed_at: NaiveDateTime,
        matched_ids: &mut Vec<Uuid>,
    ) -> Result<Option<RuleRun>, RunError> {
        let rule = &def.rule;
        let matched = match matching::matching_ids(db, def, self.transaction_ids.as_deref()).await {
            Ok(ids) => ids
                .into_iter()
                .filter(|id| !self.stopped_ids.contains(id))
                .collect::<Vec<_>>(),
            Err(error) => {
                return self
                    .record_failure(db, def, None, &error, executed_at, 0)
                    .await;
            }
        };
        *matched_ids = matched.clone();
        if self.transaction_ids.is_some() && matched.is_empty() {
            return Ok(None);
        }
        // Nothing left to run, but stop_processing still holds.
        if !skip_action_types.is_empty()
            && def
                .actions
                .iter()
                .all(|action| skip_action_types.contains(&action.action_type.as_str()))
        {
            return Ok(None);
        }

        let queued = i32::try_from(matched.len()).unwrap_or(i32::MAX);
        let run = create_run(
            db,
            def,
            self.execution_type,
            "pending",
            queued,
            executed_at,
            None,
        )
        .await?;

        // Every action works on the transactions matched now, not on a scope that re-checks the
        // conditions: otherwise an action that changes a matched field (the name) would hide the
        // transactions from the actions after it, while the claims above still reserve them.
        let ctx = Ctx {
            db,
            family_id: rule.family_id,
            now: Utc::now().naive_utc(),
        };
        match apply(
            ctx,
            def,
            &matched,
            &self.claimed_ids,
            ignore_attribute_locks,
            skip_action_types,
        )
        .await
        {
            Ok(result) => {
                let modified = result.min(queued);
                let run: RuleRun = sqlx::query_as(
                    "UPDATE rule_runs SET status = 'success', transactions_processed = $2, \
                     transactions_modified = $3, updated_at = $4 WHERE id = $1 RETURNING *",
                )
                .bind(run.id)
                .bind(queued)
                .bind(modified)
                .bind(Utc::now().naive_utc())
                .fetch_one(db)
                .await?;
                self.changed_now_count += modified;
                Ok(Some(run))
            }
            Err(failed) => {
                // The actions before the failure saved their changes, so the run counts them.
                let message = failed.message.clone();
                let run = self
                    .fail_run(db, def, Some(run), &message, executed_at, queued)
                    .await?;
                if let Some(run) = &run {
                    self.changed_now_count +=
                        record_partial_counts(db, run.id, failed.modified_count, queued).await;
                    let reloaded: RuleRun = sqlx::query_as("SELECT * FROM rule_runs WHERE id = $1")
                        .bind(run.id)
                        .fetch_one(db)
                        .await?;
                    return Ok(Some(reloaded));
                }
                Ok(run)
            }
        }
    }

    async fn record_failure(
        &mut self,
        db: &Db,
        def: &RuleDef,
        run: Option<RuleRun>,
        error: &MatchError,
        executed_at: NaiveDateTime,
        queued: i32,
    ) -> Result<Option<RuleRun>, RunError> {
        let message = error.to_string();
        self.fail_run(db, def, run, &message, executed_at, queued)
            .await
    }

    /// Records the failure on the run, creating one when the rule failed before it had one.
    async fn fail_run(
        &mut self,
        db: &Db,
        def: &RuleDef,
        run: Option<RuleRun>,
        message: &str,
        executed_at: NaiveDateTime,
        queued: i32,
    ) -> Result<Option<RuleRun>, RunError> {
        self.errors_by_rule_id
            .insert(def.rule.id, message.to_string());
        tracing::error!(rule_id = %def.rule.id, error = message, "Rule::Runner failed for a rule");
        // A failed rule, such as a pattern that timed out, is the user's to fix, so support sees
        // it in the debug log.
        debug_log::capture(
            db,
            DebugLog::new(
                "rule_run",
                Level::Error,
                format!("Rule run failed: {message}"),
                "Rule::Runner",
            )
            .with_family_id(def.rule.family_id)
            .with_metadata(json!({
                "rule_id": def.rule.id,
                "rule_name": def.rule.name,
                "execution_type": self.execution_type.as_str(),
                "error_message": message,
            })),
        )
        .await;

        let now = Utc::now().naive_utc();
        let run =
            match run {
                Some(run) => sqlx::query_as(
                    "UPDATE rule_runs SET status = 'failed', error_message = $2, updated_at = $3 \
                     WHERE id = $1 RETURNING *",
                )
                .bind(run.id)
                .bind(message)
                .bind(now)
                .fetch_one(db)
                .await?,
                None => {
                    create_run(
                        db,
                        def,
                        self.execution_type,
                        "failed",
                        queued,
                        executed_at,
                        Some(message),
                    )
                    .await?
                }
            };
        Ok(Some(run))
    }
}

async fn create_run(
    db: &Db,
    def: &RuleDef,
    execution_type: ExecutionType,
    status: &str,
    queued: i32,
    executed_at: NaiveDateTime,
    error_message: Option<&str>,
) -> sqlx::Result<RuleRun> {
    let now = Utc::now().naive_utc();
    sqlx::query_as(
        "INSERT INTO rule_runs (rule_id, rule_name, execution_type, status, transactions_queued, \
         transactions_processed, transactions_modified, pending_jobs_count, executed_at, \
         error_message, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, 0, $6, $7, $8, $8) RETURNING *",
    )
    .bind(def.rule.id)
    .bind(&def.rule.name)
    .bind(execution_type.as_str())
    .bind(status)
    .bind(queued)
    .bind(executed_at)
    .bind(error_message)
    .bind(now)
    .fetch_one(db)
    .await
}

/// Added to the stored count in one statement: an AI job queued before the failure may already
/// have reported its own changes.
async fn record_partial_counts(db: &Db, run_id: Uuid, modified: i32, queued: i32) -> i32 {
    let modified = modified.min(queued);
    if modified <= 0 {
        return 0;
    }
    let result = sqlx::query(
        "UPDATE rule_runs SET transactions_processed = $2, \
         transactions_modified = LEAST(transactions_modified + $3, transactions_queued) \
         WHERE id = $1",
    )
    .bind(run_id)
    .bind(queued)
    .bind(modified)
    .execute(db)
    .await;
    match result {
        Ok(_) => modified,
        Err(error) => {
            tracing::error!(%error, %run_id, "Rule::Runner failed to record partial counts");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::advisory_lock_key;
    use uuid::Uuid;

    #[test]
    fn the_lock_key_fits_in_62_bits_and_is_stable() {
        let id = Uuid::nil();
        let key = advisory_lock_key(id);
        assert!((0..(1i64 << 62)).contains(&key));
        assert_eq!(key, advisory_lock_key(id));
    }
}
