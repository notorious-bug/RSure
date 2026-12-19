//! The background jobs that run rules (Sure's `ApplyRulesJob`, `ApplyAllRulesJob`, `RuleJob` and
//! `ApplyImmediateRulesJob`) and the calls that enqueue them.
//!
//! A busy family lock fails the job, and the job runner retries it with backoff, as Sure's
//! `retry_on Rule::Runner::LockBusy` does. Any other failure of a rule is recorded on its run and
//! does not fail the job: a retry would run every rule above it again.

use kernel::AppState;
use kernel::db::Db;
use kernel::jobs::{self, JobOptions};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::model;
use crate::runner::{ExecutionType, RunError, Runner};

pub const APPLY_RULES_JOB: &str = "ApplyRulesJob";
pub const APPLY_ALL_RULES_JOB: &str = "ApplyAllRulesJob";
pub const RULE_JOB: &str = "RuleJob";
pub const APPLY_IMMEDIATE_RULES_JOB: &str = "ApplyImmediateRulesJob";

pub fn register(registry: &mut jobs::Registry) {
    registry.register(APPLY_RULES_JOB, |state: AppState, args: Value| async move {
        apply_rules(&state, &args).await
    });
    registry.register(
        APPLY_ALL_RULES_JOB,
        |state: AppState, args: Value| async move { apply_all_rules(&state, &args).await },
    );
    registry.register(RULE_JOB, |state: AppState, args: Value| async move {
        apply_rule(&state, &args).await
    });
    registry.register(
        APPLY_IMMEDIATE_RULES_JOB,
        |state: AppState, args: Value| async move { apply_immediate_rules(&state, &args).await },
    );
}

fn uuid_arg(args: &Value, name: &str) -> anyhow::Result<Uuid> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("the job needs a {name}"))?
        .parse()
        .map_err(Into::into)
}

fn execution_type(args: &Value, default: ExecutionType) -> ExecutionType {
    match args.get("execution_type").and_then(Value::as_str) {
        Some("manual") => ExecutionType::Manual,
        Some("scheduled") => ExecutionType::Scheduled,
        Some("immediate") => ExecutionType::Immediate,
        _ => default,
    }
}

async fn finish(result: Result<(), RunError>) -> anyhow::Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Applies all active rules of a family in order after a sync. A failing rule is recorded as a
/// failed run and the remaining rules still run.
async fn apply_rules(state: &AppState, args: &Value) -> anyhow::Result<()> {
    let family_id = uuid_arg(args, "family_id")?;
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM rules WHERE family_id = $1 AND active = TRUE")
            .bind(family_id)
            .fetch_all(&state.db)
            .await?;
    let mut runner = Runner::new(
        family_id,
        ids,
        execution_type(args, ExecutionType::Scheduled),
    );
    finish(runner.run(&state.db).await.map(|_| ())).await
}

/// "Apply all": every rule, active or not, with the attribute locks ignored.
async fn apply_all_rules(state: &AppState, args: &Value) -> anyhow::Result<()> {
    let family_id = uuid_arg(args, "family_id")?;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM rules WHERE family_id = $1")
        .bind(family_id)
        .fetch_all(&state.db)
        .await?;
    let mut runner = Runner::new(family_id, ids, execution_type(args, ExecutionType::Manual))
        .ignoring_attribute_locks();
    finish(runner.run(&state.db).await.map(|_| ())).await
}

/// "Apply rule": the active rules above it run first, so the result is the same as in the full
/// run.
async fn apply_rule(state: &AppState, args: &Value) -> anyhow::Result<()> {
    let rule_id = uuid_arg(args, "rule_id")?;
    let Some(family_id): Option<Uuid> =
        sqlx::query_scalar("SELECT family_id FROM rules WHERE id = $1")
            .bind(rule_id)
            .fetch_optional(&state.db)
            .await?
    else {
        return Ok(());
    };
    let mut runner = Runner::new(
        family_id,
        [rule_id],
        execution_type(args, ExecutionType::Manual),
    );
    if args
        .get("ignore_attribute_locks")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        runner = runner.ignoring_attribute_locks();
    }
    finish(runner.run(&state.db).await.map(|_| ())).await?;
    if let Some(error) = runner.error_for(rule_id) {
        tracing::warn!(%rule_id, error, "the rule failed; the run records it");
    }
    Ok(())
}

/// Applies the "apply immediately" rules to transactions a person just created or changed. Like
/// "Apply rule", the active rules above them run first on the same transactions.
async fn apply_immediate_rules(state: &AppState, args: &Value) -> anyhow::Result<()> {
    let family_id = uuid_arg(args, "family_id")?;
    let transaction_ids: Vec<Uuid> = args
        .get("transaction_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().and_then(|text| text.parse().ok()))
                .collect()
        })
        .unwrap_or_default();
    let rule_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE family_id = $1 AND active = TRUE AND apply_immediately = TRUE",
    )
    .bind(family_id)
    .fetch_all(&state.db)
    .await?;
    if rule_ids.is_empty() {
        return Ok(());
    }
    let mut runner = Runner::new(family_id, rule_ids, ExecutionType::Immediate)
        .for_transactions(transaction_ids);
    finish(runner.run(&state.db).await.map(|_| ())).await
}

/// `ApplyRulesJob.perform_later(family)` after a family sync.
pub async fn enqueue_apply_rules(db: &Db, family_id: Uuid) -> sqlx::Result<()> {
    jobs::enqueue(
        db,
        APPLY_RULES_JOB,
        &json!({ "family_id": family_id, "execution_type": "scheduled", "warm_reports": true }),
    )
    .await?;
    Ok(())
}

/// `ApplyAllRulesJob.perform_later(family)` ("Apply all").
pub async fn enqueue_apply_all(db: &Db, family_id: Uuid) -> sqlx::Result<()> {
    jobs::enqueue(
        db,
        APPLY_ALL_RULES_JOB,
        &json!({ "family_id": family_id, "execution_type": "manual" }),
    )
    .await?;
    Ok(())
}

/// `rule.apply_later(ignore_attribute_locks:)` ("Apply rule").
pub async fn enqueue_rule(
    db: &Db,
    rule_id: Uuid,
    ignore_attribute_locks: bool,
) -> sqlx::Result<()> {
    jobs::enqueue(
        db,
        RULE_JOB,
        &json!({
            "rule_id": rule_id,
            "ignore_attribute_locks": ignore_attribute_locks,
            "execution_type": "manual",
        }),
    )
    .await?;
    Ok(())
}

/// `Rule.apply_immediately_later`: runs the "apply immediately" rules for transactions a person
/// just created or changed. Families without such rules enqueue nothing. Best effort: the change
/// is already saved and the nightly run applies the rules anyway, so a failed enqueue must not
/// fail the request.
pub async fn apply_immediately_later(db: &Db, family_id: Uuid, transaction_ids: &[Uuid]) {
    let mut ids: Vec<Uuid> = transaction_ids.to_vec();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return;
    }
    let outcome: sqlx::Result<()> = async {
        let any: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM rules WHERE family_id = $1 AND active = TRUE AND apply_immediately = TRUE)",
        )
        .bind(family_id)
        .fetch_one(db)
        .await?;
        if !any {
            return Ok(());
        }
        jobs::enqueue_with(
            db,
            APPLY_IMMEDIATE_RULES_JOB,
            &json!({ "family_id": family_id, "transaction_ids": ids }),
            &JobOptions::default(),
        )
        .await?;
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        tracing::error!(%error, %family_id, "Rule.apply_immediately_later failed");
    }
}

/// Whether the family has rules, for callers that only want to offer the rules page.
pub async fn any_rules(db: &Db, family_id: Uuid) -> sqlx::Result<bool> {
    let rules = model::ordered_rules(&mut *db.acquire().await?, family_id).await?;
    Ok(!rules.is_empty())
}
