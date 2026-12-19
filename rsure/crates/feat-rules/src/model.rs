//! Row structs of Sure's rule tables and the loaders that assemble a rule with its conditions and
//! actions (Sure's `Rule`, `Rule::Condition`, `Rule::Action`, `RuleGroup` and `RuleRun`).

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use sqlx::PgConnection;
use uuid::Uuid;

/// `rules.resource_type` values Sure supports (`Rule::SUPPORTED_RESOURCE_TYPES`).
pub const SUPPORTED_RESOURCE_TYPES: [&str; 1] = ["transaction"];

/// The `rule_runs.execution_type` values.
pub const EXECUTION_TYPES: [&str; 3] = ["manual", "scheduled", "immediate"];

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Rule {
    pub id: Uuid,
    pub family_id: Uuid,
    pub name: Option<String>,
    pub resource_type: String,
    pub active: bool,
    pub effective_date: Option<NaiveDate>,
    pub position: i32,
    pub rule_group_id: Option<Uuid>,
    pub stop_processing: bool,
    pub apply_immediately: bool,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Condition {
    pub id: Uuid,
    pub rule_id: Option<Uuid>,
    pub parent_id: Option<Uuid>,
    pub condition_type: String,
    pub operator: String,
    pub value: Option<String>,
    pub created_at: NaiveDateTime,
}

impl Condition {
    /// `Rule::Condition#compound?`.
    pub fn compound(&self) -> bool {
        self.condition_type == "compound"
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Action {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub action_type: String,
    pub value: Option<String>,
    pub created_at: NaiveDateTime,
}

impl Action {
    /// The value an executor receives: a multi-select value is the comma-separated ids split.
    pub fn values(&self) -> Vec<String> {
        self.value
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RuleGroup {
    pub id: Uuid,
    pub family_id: Uuid,
    pub name: String,
    pub position: i32,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RuleRun {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_name: Option<String>,
    pub execution_type: String,
    pub status: String,
    pub transactions_queued: i32,
    pub transactions_processed: i32,
    pub transactions_modified: i32,
    pub job_transactions_modified: i32,
    pub pending_jobs_count: i32,
    pub transactions_awaiting_ai: i32,
    pub executed_at: NaiveDateTime,
    pub error_message: Option<String>,
}

impl RuleRun {
    pub fn pending(&self) -> bool {
        self.status == "pending"
    }

    pub fn success(&self) -> bool {
        self.status == "success"
    }

    pub fn failed(&self) -> bool {
        self.status == "failed"
    }

    /// `RuleRun#transactions_blocked`.
    pub fn transactions_blocked(&self) -> i32 {
        if self.pending_jobs_count > 0 {
            return 0;
        }
        (self.transactions_processed - self.transactions_modified).max(0)
    }
}

/// A top-level condition with the conditions nested in it (a compound's members, in the order
/// Sure's `sub_conditions` association reads them).
#[derive(Debug, Clone)]
pub struct ConditionNode {
    pub condition: Condition,
    pub subs: Vec<Condition>,
}

/// A rule with everything it runs: its conditions and actions.
#[derive(Debug, Clone)]
pub struct RuleDef {
    pub rule: Rule,
    pub conditions: Vec<ConditionNode>,
    pub actions: Vec<Action>,
}

impl RuleDef {
    /// The leaf conditions: a compound counts as its members.
    pub fn leaf_conditions(&self) -> Vec<&Condition> {
        self.conditions
            .iter()
            .flat_map(|node| {
                if node.condition.compound() {
                    node.subs.iter().collect::<Vec<_>>()
                } else {
                    vec![&node.condition]
                }
            })
            .collect()
    }

    /// `Rule#displayable_conditions`: a compound shows its first member.
    pub fn displayable_conditions(&self) -> Vec<&Condition> {
        self.conditions
            .iter()
            .filter_map(|node| {
                if node.condition.compound() {
                    node.subs.first()
                } else {
                    Some(&node.condition)
                }
            })
            .collect()
    }

    /// `Rule#displayed_action`: the saved action with the lowest id.
    pub fn displayed_action(&self) -> Option<&Action> {
        self.actions.iter().min_by_key(|action| action.id)
    }

    pub fn uses_regex(&self) -> bool {
        self.conditions.iter().any(|node| {
            if node.condition.compound() {
                node.subs.iter().any(|sub| sub.operator == "matches_regex")
            } else {
                node.condition.operator == "matches_regex"
            }
        })
    }
}

/// `family.rules.ordered`: by position, then creation, then id.
pub async fn ordered_rules(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<Vec<Rule>> {
    sqlx::query_as(
        "SELECT * FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(conn)
    .await
}

pub async fn find_rule(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<Option<Rule>> {
    sqlx::query_as("SELECT * FROM rules WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
}

pub async fn find_group(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<Option<RuleGroup>> {
    sqlx::query_as("SELECT * FROM rule_groups WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
}

/// The family's groups ordered by position (the layout's order).
pub async fn groups_by_position(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RuleGroup>> {
    sqlx::query_as(
        "SELECT * FROM rule_groups WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

/// `family.rule_groups.alphabetically`.
pub async fn groups_alphabetically(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<RuleGroup>> {
    sqlx::query_as(
        "SELECT * FROM rule_groups WHERE family_id = $1 ORDER BY LOWER(name), id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

/// Loads the conditions and actions of `rules`, in one query per table.
pub async fn load_defs(db: &Db, rules: Vec<Rule>) -> sqlx::Result<Vec<RuleDef>> {
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rules.iter().map(|rule| rule.id).collect();
    let top: Vec<Condition> = sqlx::query_as(
        "SELECT * FROM rule_conditions WHERE rule_id = ANY($1) ORDER BY created_at, id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    let top_ids: Vec<Uuid> = top.iter().map(|condition| condition.id).collect();
    let subs: Vec<Condition> = sqlx::query_as(
        "SELECT * FROM rule_conditions WHERE parent_id = ANY($1) ORDER BY created_at, id",
    )
    .bind(&top_ids)
    .fetch_all(db)
    .await?;
    let actions: Vec<Action> = sqlx::query_as(
        "SELECT * FROM rule_actions WHERE rule_id = ANY($1) ORDER BY created_at, id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    Ok(rules
        .into_iter()
        .map(|rule| {
            let conditions = top
                .iter()
                .filter(|condition| condition.rule_id == Some(rule.id))
                .map(|condition| ConditionNode {
                    condition: condition.clone(),
                    subs: subs
                        .iter()
                        .filter(|sub| sub.parent_id == Some(condition.id))
                        .cloned()
                        .collect(),
                })
                .collect();
            let actions = actions
                .iter()
                .filter(|action| action.rule_id == rule.id)
                .cloned()
                .collect();
            RuleDef {
                rule,
                conditions,
                actions,
            }
        })
        .collect())
}

pub async fn load_def(db: &Db, rule: Rule) -> sqlx::Result<RuleDef> {
    Ok(load_defs(db, vec![rule])
        .await?
        .into_iter()
        .next()
        .expect("one rule in, one definition out"))
}
