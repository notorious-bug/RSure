//! Saving a rule with its conditions and actions (Sure's `Rule`, `Rule::Condition` and
//! `Rule::Action` validations and `accepts_nested_attributes_for`).
//!
//! A save reads the submitted attributes the way Rails' nested attributes do: an item with an
//! `id` updates that row, one without creates a row, `_destroy` removes one, and rows the
//! submission does not mention stay. The rule is validated as a whole, in memory, before anything
//! is written, and every write happens in one transaction.

use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::executors::{ACTION_KEYS, executor_for};
use crate::filters::{FILTER_KEYS, VALUELESS_OPERATORS};
use crate::groups::{self, GroupError};
use crate::layout;
use crate::model::{self, Rule, RuleDef, SUPPORTED_RESOURCE_TYPES};
use crate::params::{self, Param};
use crate::safe_regex::{self, PatternError};

/// `Rule::Condition::LEGACY_CONDITION_TYPE_ALIASES`.
const LEGACY_CONDITION_TYPE_ALIASES: [(&str, &str); 1] = [("name", "transaction_name")];

/// The submitted attributes of one condition (`conditions_attributes` or
/// `sub_conditions_attributes`). `None` is a key the form did not send.
#[derive(Debug, Clone, Default)]
pub struct ConditionInput {
    pub id: Option<Uuid>,
    pub condition_type: Option<String>,
    pub operator: Option<String>,
    pub value: Option<String>,
    pub destroy: bool,
    pub subs: Vec<ConditionInput>,
}

/// The submitted attributes of one action.
#[derive(Debug, Clone, Default)]
pub struct ActionInput {
    pub id: Option<Uuid>,
    pub action_type: Option<String>,
    pub value: Option<String>,
    pub destroy: bool,
}

/// The submitted attributes of a rule (`rule_params`).
#[derive(Debug, Clone, Default)]
pub struct RuleInput {
    pub resource_type: Option<String>,
    pub effective_date: Option<Option<NaiveDate>>,
    pub active: Option<bool>,
    pub name: Option<String>,
    pub stop_processing: Option<bool>,
    pub apply_immediately: Option<bool>,
    pub rule_group_id: Option<Option<Uuid>>,
    /// A `rule_group_id` that was sent but names no group (not a UUID).
    pub malformed_group_id: bool,
    pub new_rule_group_name: Option<String>,
    pub conditions: Vec<ConditionInput>,
    pub actions: Vec<ActionInput>,
}

fn uuid_of(value: Option<&str>) -> Option<Uuid> {
    value.and_then(|text| Uuid::parse_str(text.trim()).ok())
}

fn condition_input(param: &Param) -> ConditionInput {
    ConditionInput {
        id: uuid_of(param.scalar("id")),
        condition_type: param.scalar("condition_type").map(str::to_string),
        operator: param.scalar("operator").map(str::to_string),
        value: param.scalar("value").map(str::to_string),
        destroy: param.scalar("_destroy").is_some_and(params::boolean),
        subs: param
            .get("sub_conditions_attributes")
            .map(|subs| {
                subs.entries()
                    .iter()
                    .map(|(_, sub)| condition_input(sub))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn action_input(param: &Param) -> ActionInput {
    // `value[]` (a multi-select) is stored as a comma-separated string, blanks dropped.
    let value = match param.get("value") {
        Some(Param::List(items)) => Some(
            items
                .iter()
                .filter(|item| !item.trim().is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(","),
        ),
        Some(Param::Scalar(text)) => Some(text.clone()),
        _ => None,
    };
    ActionInput {
        id: uuid_of(param.scalar("id")),
        action_type: param.scalar("action_type").map(str::to_string),
        value,
        destroy: param.scalar("_destroy").is_some_and(params::boolean),
    }
}

impl RuleInput {
    /// `params.require(:rule).permit(...)` from the submission's `rule` map.
    pub fn from_param(rule: &Param) -> Self {
        let group = rule.scalar("rule_group_id");
        RuleInput {
            resource_type: rule.scalar("resource_type").map(str::to_string),
            effective_date: rule
                .scalar("effective_date")
                .map(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()),
            active: rule.scalar("active").map(params::boolean),
            name: rule.scalar("name").map(str::to_string),
            stop_processing: rule.scalar("stop_processing").map(params::boolean),
            apply_immediately: rule.scalar("apply_immediately").map(params::boolean),
            rule_group_id: group.map(|text| uuid_of(Some(text))),
            malformed_group_id: group
                .is_some_and(|text| !text.trim().is_empty() && uuid_of(Some(text)).is_none()),
            new_rule_group_name: rule.scalar("new_rule_group_name").map(str::to_string),
            conditions: rule
                .get("conditions_attributes")
                .map(|items| {
                    items
                        .entries()
                        .iter()
                        .map(|(_, item)| condition_input(item))
                        .collect()
                })
                .unwrap_or_default(),
            actions: rule
                .get("actions_attributes")
                .map(|items| {
                    items
                        .entries()
                        .iter()
                        .map(|(_, item)| action_input(item))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// Why a save did not go through.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The validation messages, as `errors.full_messages`. The submitted values are the caller's
    /// to render again.
    #[error("{}", .0.join(", "))]
    Invalid(Vec<String>),
    /// A nested id that is not this rule's (Sure's `ActiveRecord::RecordNotFound`), or a rule
    /// that is not the family's.
    #[error("record not found")]
    NotFound,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A condition as the rule will hold it after the save.
#[derive(Debug, Clone)]
struct CondState {
    id: Option<Uuid>,
    condition_type: String,
    operator: String,
    value: Option<String>,
    subs: Vec<CondState>,
    /// A change that can alter what the condition matches and so needs a regex probe.
    probe_regex: bool,
}

#[derive(Debug, Clone)]
struct ActionState {
    id: Option<Uuid>,
    action_type: String,
    value: Option<String>,
    value_changed: bool,
}

fn acceptable(text: &str) -> bool {
    !text.contains('\0')
}

fn map_legacy(condition_type: &str) -> String {
    LEGACY_CONDITION_TYPE_ALIASES
        .iter()
        .find(|(legacy, _)| *legacy == condition_type)
        .map_or_else(
            || condition_type.to_string(),
            |(_, current)| (*current).to_string(),
        )
}

/// The conditions as they stand after applying the inputs over the stored ones.
fn merged_conditions(
    stored: &[model::ConditionNode],
    inputs: &[ConditionInput],
) -> Result<Vec<CondState>, SaveError> {
    let mut result: Vec<CondState> = stored
        .iter()
        .map(|node| CondState {
            id: Some(node.condition.id),
            condition_type: node.condition.condition_type.clone(),
            operator: node.condition.operator.clone(),
            value: node.condition.value.clone(),
            subs: node
                .subs
                .iter()
                .map(|sub| CondState {
                    id: Some(sub.id),
                    condition_type: sub.condition_type.clone(),
                    operator: sub.operator.clone(),
                    value: sub.value.clone(),
                    subs: Vec::new(),
                    probe_regex: false,
                })
                .collect(),
            probe_regex: false,
        })
        .collect();

    for input in inputs {
        match input.id {
            Some(id) => {
                let Some(position) = result.iter().position(|state| state.id == Some(id)) else {
                    return Err(SaveError::NotFound);
                };
                if input.destroy {
                    result.remove(position);
                    continue;
                }
                let sub_inputs = &input.subs;
                let state = &mut result[position];
                apply_condition_input(state, input);
                state.subs = merged_subs(&state.subs, sub_inputs)?;
            }
            None if input.destroy => {}
            None => {
                let mut state = CondState {
                    id: None,
                    condition_type: String::new(),
                    operator: String::new(),
                    value: None,
                    subs: Vec::new(),
                    probe_regex: true,
                };
                apply_condition_input(&mut state, input);
                state.subs = merged_subs(&[], &input.subs)?;
                result.push(state);
            }
        }
    }
    Ok(result)
}

fn merged_subs(
    stored: &[CondState],
    inputs: &[ConditionInput],
) -> Result<Vec<CondState>, SaveError> {
    let mut result: Vec<CondState> = stored.to_vec();
    for input in inputs {
        match input.id {
            Some(id) => {
                let Some(position) = result.iter().position(|state| state.id == Some(id)) else {
                    return Err(SaveError::NotFound);
                };
                if input.destroy {
                    result.remove(position);
                } else {
                    apply_condition_input(&mut result[position], input);
                }
            }
            None if input.destroy => {}
            None => {
                let mut state = CondState {
                    id: None,
                    condition_type: String::new(),
                    operator: String::new(),
                    value: None,
                    subs: Vec::new(),
                    probe_regex: true,
                };
                apply_condition_input(&mut state, input);
                result.push(state);
            }
        }
    }
    Ok(result)
}

fn apply_condition_input(state: &mut CondState, input: &ConditionInput) {
    let operator_before = state.operator.clone();
    let value_before = state.value.clone();
    if let Some(condition_type) = &input.condition_type {
        state.condition_type = map_legacy(condition_type);
    }
    if let Some(operator) = &input.operator {
        state.operator = operator.clone();
    }
    if let Some(value) = &input.value {
        state.value = Some(value.clone());
    }
    if state.operator != operator_before || state.value != value_before {
        state.probe_regex = true;
    }
}

fn merged_actions(
    stored: &[crate::model::Action],
    inputs: &[ActionInput],
) -> Result<Vec<ActionState>, SaveError> {
    let mut result: Vec<ActionState> = stored
        .iter()
        .map(|action| ActionState {
            id: Some(action.id),
            action_type: action.action_type.clone(),
            value: action.value.clone(),
            value_changed: false,
        })
        .collect();
    for input in inputs {
        match input.id {
            Some(id) => {
                let Some(position) = result.iter().position(|state| state.id == Some(id)) else {
                    return Err(SaveError::NotFound);
                };
                if input.destroy {
                    result.remove(position);
                    continue;
                }
                let state = &mut result[position];
                if let Some(action_type) = &input.action_type {
                    if *action_type != state.action_type {
                        state.value_changed = true;
                    }
                    state.action_type = action_type.clone();
                }
                if let Some(value) = &input.value {
                    if state.value.as_deref() != Some(value.as_str()) {
                        state.value_changed = true;
                    }
                    state.value = Some(value.clone());
                }
            }
            None if input.destroy => {}
            None => result.push(ActionState {
                id: None,
                action_type: input.action_type.clone().unwrap_or_default(),
                value: input.value.clone(),
                value_changed: true,
            }),
        }
    }
    Ok(result)
}

/// How a save is checked beyond the rule's own data.
#[derive(Debug, Clone, Copy, Default)]
pub struct SaveOptions {
    /// Check that a merchant a person sets is one the family can assign (Sure checks it when
    /// there is a current user).
    pub check_merchants: bool,
}

/// `Rule::Condition` validations for one condition, with Rails' full-message prefix.
async fn condition_errors(
    db: &Db,
    prefix: &str,
    state: &CondState,
    errors: &mut Vec<String>,
) -> sqlx::Result<()> {
    let compound = state.condition_type == "compound";
    let operator = state.operator.as_str();
    let text_ok = acceptable(&state.condition_type)
        && acceptable(&state.operator)
        && state.value.as_deref().is_none_or(acceptable);
    if !text_ok {
        if !acceptable(&state.condition_type) {
            errors.push(format!("{prefix} condition type is invalid"));
        }
        if !acceptable(&state.operator) {
            errors.push(format!("{prefix} operator is invalid"));
        }
        if !state.value.as_deref().is_none_or(acceptable) {
            errors.push(format!("{prefix} value is invalid"));
        }
        return Ok(());
    }
    if state.condition_type.is_empty() {
        errors.push(format!("{prefix} condition type can't be blank"));
    } else if state.condition_type != "compound"
        && !FILTER_KEYS.contains(&state.condition_type.as_str())
    {
        errors.push(format!(
            "{prefix} condition type is not included in the list"
        ));
    }
    if operator.is_empty() {
        errors.push(format!("{prefix} operator can't be blank"));
    }
    let value = state.value.as_deref().unwrap_or_default();
    if !compound && !VALUELESS_OPERATORS.contains(&operator) && value.trim().is_empty() {
        errors.push(format!("{prefix} value can't be blank"));
    }
    if operator == "matches_regex"
        && state.probe_regex
        && !value.trim().is_empty()
        && let Some(error) = safe_regex::error_for(db, value).await?
    {
        errors.push(format!("{prefix} value {}", regex_message(error)));
    }
    Ok(())
}

fn regex_message(error: PatternError) -> String {
    let key = format!(
        "activerecord.errors.models.rule/condition.attributes.value.regex_{}",
        error.locale_key()
    );
    if error == PatternError::TooLong {
        kernel::i18n::t_with(&key, &[("count", &safe_regex::MAX_LENGTH)])
    } else {
        ui::i18n::t(&key)
    }
}

fn action_type_list(actions: &[ActionState]) -> String {
    let quoted: Vec<String> = actions
        .iter()
        .map(|action| format!("{:?}", action.action_type))
        .collect();
    format!("[{}]", quoted.join(", "))
}

fn model_error(key: &str) -> String {
    ui::i18n::t(&format!("activerecord.errors.models.rule.{key}"))
}

async fn merchant_assignable(db: &Db, family_id: Uuid, value: &str) -> sqlx::Result<bool> {
    let Ok(id) = Uuid::parse_str(value) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM merchants m WHERE m.id = $1 AND (m.family_id = $2 OR ( \
           m.type = 'ProviderMerchant' AND EXISTS ( \
             SELECT 1 FROM transactions t \
             JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
             JOIN accounts a ON a.id = e.account_id \
             WHERE a.family_id = $2 AND t.merchant_id = m.id))))",
    )
    .bind(id)
    .bind(family_id)
    .fetch_one(db)
    .await
}

/// Everything a rule save is validated against, after the inputs are merged over the stored rule.
struct Merged {
    name: Option<String>,
    resource_type: String,
    conditions: Vec<CondState>,
    actions: Vec<ActionState>,
}

async fn validate(
    db: &Db,
    family_id: Uuid,
    merged: &Merged,
    options: SaveOptions,
    group_errors: Vec<String>,
) -> sqlx::Result<Vec<String>> {
    let mut errors = group_errors;
    if let Some(name) = &merged.name
        && !acceptable(name)
    {
        errors.push("Name is invalid".to_string());
    }
    if !acceptable(&merged.resource_type) {
        errors.push("Resource type is invalid".to_string());
    } else if merged.resource_type.is_empty() {
        errors.push("Resource type can't be blank".to_string());
    } else if !SUPPORTED_RESOURCE_TYPES.contains(&merged.resource_type.as_str()) {
        errors.push("Resource type is not included in the list".to_string());
    }

    // Compound conditions cannot be nested.
    for node in &merged.conditions {
        if node.condition_type == "compound"
            && node.subs.iter().any(|sub| sub.condition_type == "compound")
        {
            errors.push(model_error("nested_conditions"));
        }
    }
    for node in &merged.conditions {
        condition_errors(db, "Conditions", node, &mut errors).await?;
        for sub in &node.subs {
            condition_errors(db, "Conditions sub conditions", sub, &mut errors).await?;
        }
    }

    // Every rule must have at least one action.
    if merged.actions.is_empty() {
        errors.push(model_error("min_actions"));
    }
    for action in &merged.actions {
        if !acceptable(&action.action_type) {
            errors.push("Actions action type is invalid".to_string());
        } else if action.action_type.is_empty() {
            errors.push("Actions action type can't be blank".to_string());
        } else if !ACTION_KEYS.contains(&action.action_type.as_str()) {
            errors.push("Actions action type is not included in the list".to_string());
        }
        if action
            .value
            .as_deref()
            .is_some_and(|value| !acceptable(value))
        {
            errors.push("Actions value is invalid".to_string());
        }
        if options.check_merchants
            && action.action_type == "set_transaction_merchant"
            && action.value_changed
            && let Some(value) = action.value.as_deref().filter(|value| !value.is_empty())
            && !merchant_assignable(db, family_id, value).await?
        {
            errors.push("Actions value is invalid".to_string());
        }
    }
    let types: Vec<&str> = merged
        .actions
        .iter()
        .map(|action| action.action_type.as_str())
        .collect();
    let mut unique = types.clone();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() != types.len() {
        errors.push(kernel::i18n::t_with(
            "activerecord.errors.models.rule.duplicate_actions",
            &[("types", &action_type_list(&merged.actions))],
        ));
    }
    // Replacing and appending the notes in one rule would rewrite them on every run.
    if types.contains(&"set_transaction_notes") && types.contains(&"append_transaction_notes") {
        errors.push(model_error("conflicting_note_actions"));
    }
    // Actions after a split find the parent hidden, so a split rule can't do anything else.
    if types.contains(&"split_transaction") && types.len() > 1 {
        errors.push(model_error("split_not_alone"));
    }
    Ok(errors)
}

/// Resolves the group the submission names, and its validation messages.
enum GroupChoice {
    Unchanged,
    Ungrouped,
    Existing(Uuid),
    New(String),
}

async fn choose_group(
    db: &Db,
    family_id: Uuid,
    input: &RuleInput,
    errors: &mut Vec<String>,
) -> sqlx::Result<GroupChoice> {
    if let Some(name) = &input.new_rule_group_name {
        let normalized = groups::normalize_name(name);
        if !normalized.is_empty() || name.contains('\0') {
            // The rule joins that group, which is created unless the family already has one.
            let existing: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM rule_groups WHERE family_id = $1 AND name = $2")
                    .bind(family_id)
                    .bind(&normalized)
                    .fetch_optional(db)
                    .await?;
            if let Some(id) = existing {
                return Ok(GroupChoice::Existing(id));
            }
            let problems = groups::name_errors(&normalized, &[]);
            for problem in &problems {
                let message = problem.strip_prefix("Name ").unwrap_or(problem);
                errors.push(format!("New group {message}"));
            }
            return Ok(GroupChoice::New(normalized));
        }
    }
    match (&input.rule_group_id, input.malformed_group_id) {
        (_, true) => Ok(GroupChoice::Unchanged),
        (None, _) => Ok(GroupChoice::Unchanged),
        (Some(None), _) => Ok(GroupChoice::Ungrouped),
        (Some(Some(id)), _) => {
            let found: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM rule_groups WHERE id = $1 AND family_id = $2")
                    .bind(id)
                    .bind(family_id)
                    .fetch_optional(db)
                    .await?;
            match found {
                Some(id) => Ok(GroupChoice::Existing(id)),
                None => {
                    errors.push("Group is invalid".to_string());
                    Ok(GroupChoice::Unchanged)
                }
            }
        }
    }
}

/// Saves a rule: creates it when `existing` is `None`, else updates that rule of the family.
/// Returns the saved rule.
pub async fn save_rule(
    db: &Db,
    family_id: Uuid,
    existing: Option<Uuid>,
    input: &RuleInput,
    options: SaveOptions,
) -> Result<Rule, SaveError> {
    let stored: Option<RuleDef> = match existing {
        Some(id) => {
            let rule = model::find_rule(db, family_id, id)
                .await?
                .ok_or(SaveError::NotFound)?;
            Some(model::load_def(db, rule).await?)
        }
        None => None,
    };

    let name = match &input.name {
        Some(name) if acceptable(name) => {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(name) => Some(name.clone()),
        None => stored.as_ref().and_then(|def| def.rule.name.clone()),
    };
    let merged = Merged {
        name: name.clone(),
        resource_type: input
            .resource_type
            .clone()
            .or_else(|| stored.as_ref().map(|def| def.rule.resource_type.clone()))
            .unwrap_or_default(),
        conditions: merged_conditions(
            stored.as_ref().map_or(&[][..], |def| &def.conditions),
            &input.conditions,
        )?,
        actions: merged_actions(
            stored.as_ref().map_or(&[][..], |def| &def.actions),
            &input.actions,
        )?,
    };

    let mut group_errors = Vec::new();
    let group_choice = choose_group(db, family_id, input, &mut group_errors).await?;
    let errors = validate(db, family_id, &merged, options, group_errors).await?;
    if !errors.is_empty() {
        return Err(SaveError::Invalid(errors));
    }

    let mut tx = db.begin().await?;
    let now = Utc::now().naive_utc();
    let previous_group = stored.as_ref().and_then(|def| def.rule.rule_group_id);
    let group_id: Option<Uuid> = match &group_choice {
        GroupChoice::Unchanged => previous_group,
        GroupChoice::Ungrouped => None,
        GroupChoice::Existing(id) => Some(*id),
        GroupChoice::New(name) => {
            match groups::find_or_create_named(&mut tx, family_id, name).await {
                Ok(group) => Some(group.id),
                Err(GroupError::Invalid(messages)) => return Err(SaveError::Invalid(messages)),
                Err(GroupError::NotFound) => return Err(SaveError::NotFound),
                Err(GroupError::Db(error)) => return Err(error.into()),
            }
        }
    };
    let group_changed = group_id != previous_group;
    // The family's position lock is taken before the rule's row is written, in the order every
    // other position writer takes them, so a concurrent reorder cannot deadlock against this save.
    if group_changed {
        layout::lock_positions(&mut tx, family_id).await?;
    }

    let rule_id = match &stored {
        Some(def) => {
            let rule = &def.rule;
            sqlx::query(
                "UPDATE rules SET name = $2, resource_type = $3, active = $4, effective_date = $5, \
                 stop_processing = $6, apply_immediately = $7, rule_group_id = $8, updated_at = $9 \
                 WHERE id = $1",
            )
            .bind(rule.id)
            .bind(&name)
            .bind(&merged.resource_type)
            .bind(input.active.unwrap_or(rule.active))
            .bind(input.effective_date.unwrap_or(rule.effective_date))
            .bind(input.stop_processing.unwrap_or(rule.stop_processing))
            .bind(input.apply_immediately.unwrap_or(rule.apply_immediately))
            .bind(group_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            rule.id
        }
        None => {
            // The position is taken inside the transaction, so the lock is held until the new row
            // commits.
            let position = layout::next_position(&mut tx, family_id).await?;
            sqlx::query_scalar(
                "INSERT INTO rules (family_id, name, resource_type, active, effective_date, \
                 stop_processing, apply_immediately, rule_group_id, position, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10) RETURNING id",
            )
            .bind(family_id)
            .bind(&name)
            .bind(&merged.resource_type)
            .bind(input.active.unwrap_or(false))
            .bind(input.effective_date.flatten())
            .bind(input.stop_processing.unwrap_or(false))
            .bind(input.apply_immediately.unwrap_or(false))
            .bind(group_id)
            .bind(position)
            .bind(now)
            .fetch_one(&mut *tx)
            .await?
        }
    };

    write_conditions(&mut tx, rule_id, &input.conditions, now).await?;
    write_actions(&mut tx, rule_id, &input.actions, now).await?;

    // Joining a group puts the rule at the end of that group; leaving one keeps it right below
    // the group.
    if group_changed {
        let anchor_group = group_id.or(previous_group);
        if let Some(anchor_group) = anchor_group {
            layout::place_after_group(&mut tx, family_id, rule_id, anchor_group).await?;
        }
    }
    let rule: Rule = sqlx::query_as("SELECT * FROM rules WHERE id = $1")
        .bind(rule_id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(rule)
}

async fn write_conditions(
    conn: &mut PgConnection,
    rule_id: Uuid,
    inputs: &[ConditionInput],
    now: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    for input in inputs {
        match input.id {
            Some(id) if input.destroy => {
                sqlx::query("DELETE FROM rule_conditions WHERE parent_id = $1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
                sqlx::query("DELETE FROM rule_conditions WHERE id = $1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
            Some(id) => {
                update_condition(conn, id, input, now).await?;
                write_sub_conditions(conn, id, &input.subs, now).await?;
            }
            None if input.destroy => {}
            None => {
                let id = insert_condition(conn, Some(rule_id), None, input, now).await?;
                write_sub_conditions(conn, id, &input.subs, now).await?;
            }
        }
    }
    Ok(())
}

async fn write_sub_conditions(
    conn: &mut PgConnection,
    parent_id: Uuid,
    inputs: &[ConditionInput],
    now: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    for input in inputs {
        match input.id {
            Some(id) if input.destroy => {
                sqlx::query("DELETE FROM rule_conditions WHERE id = $1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
            Some(id) => update_condition(conn, id, input, now).await?,
            None if input.destroy => {}
            None => {
                insert_condition(conn, None, Some(parent_id), input, now).await?;
            }
        }
    }
    Ok(())
}

async fn insert_condition(
    conn: &mut PgConnection,
    rule_id: Option<Uuid>,
    parent_id: Option<Uuid>,
    input: &ConditionInput,
    now: chrono::NaiveDateTime,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO rule_conditions (rule_id, parent_id, condition_type, operator, value, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(rule_id)
    .bind(parent_id)
    .bind(map_legacy(input.condition_type.as_deref().unwrap_or_default()))
    .bind(input.operator.clone().unwrap_or_default())
    .bind(&input.value)
    .bind(now)
    .fetch_one(conn)
    .await
}

async fn update_condition(
    conn: &mut PgConnection,
    id: Uuid,
    input: &ConditionInput,
    now: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE rule_conditions SET \
           condition_type = COALESCE($2, condition_type), operator = COALESCE($3, operator), \
           value = CASE WHEN $4 THEN $5 ELSE value END, updated_at = $6 \
         WHERE id = $1",
    )
    .bind(id)
    .bind(input.condition_type.as_deref().map(map_legacy))
    .bind(&input.operator)
    .bind(input.value.is_some())
    .bind(&input.value)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

async fn write_actions(
    conn: &mut PgConnection,
    rule_id: Uuid,
    inputs: &[ActionInput],
    now: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    for input in inputs {
        match input.id {
            Some(id) if input.destroy => {
                sqlx::query("DELETE FROM rule_actions WHERE id = $1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
            Some(id) => {
                sqlx::query(
                    "UPDATE rule_actions SET action_type = COALESCE($2, action_type), \
                     value = CASE WHEN $3 THEN $4 ELSE value END, updated_at = $5 WHERE id = $1",
                )
                .bind(id)
                .bind(&input.action_type)
                .bind(input.value.is_some())
                .bind(&input.value)
                .bind(now)
                .execute(&mut *conn)
                .await?;
            }
            None if input.destroy => {}
            None => {
                sqlx::query(
                    "INSERT INTO rule_actions (rule_id, action_type, value, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $4)",
                )
                .bind(rule_id)
                .bind(input.action_type.clone().unwrap_or_default())
                .bind(&input.value)
                .bind(now)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}

/// `rule.update(active:)`: the stored rule is validated as it is, so an invalid one stays as it
/// was. Returns whether the rule was updated.
pub async fn set_active(db: &Db, rule: Rule, active: bool) -> sqlx::Result<bool> {
    let def = model::load_def(db, rule).await?;
    let merged = Merged {
        name: def.rule.name.clone(),
        resource_type: def.rule.resource_type.clone(),
        conditions: def
            .conditions
            .iter()
            .map(|node| CondState {
                id: Some(node.condition.id),
                condition_type: node.condition.condition_type.clone(),
                operator: node.condition.operator.clone(),
                value: node.condition.value.clone(),
                subs: node
                    .subs
                    .iter()
                    .map(|sub| CondState {
                        id: Some(sub.id),
                        condition_type: sub.condition_type.clone(),
                        operator: sub.operator.clone(),
                        value: sub.value.clone(),
                        subs: Vec::new(),
                        probe_regex: false,
                    })
                    .collect(),
                probe_regex: false,
            })
            .collect(),
        actions: def
            .actions
            .iter()
            .map(|action| ActionState {
                id: Some(action.id),
                action_type: action.action_type.clone(),
                value: action.value.clone(),
                value_changed: false,
            })
            .collect(),
    };
    let errors = validate(
        db,
        def.rule.family_id,
        &merged,
        SaveOptions::default(),
        Vec::new(),
    )
    .await?;
    if !errors.is_empty() {
        return Ok(false);
    }
    sqlx::query("UPDATE rules SET active = $2, updated_at = $3 WHERE id = $1")
        .bind(def.rule.id)
        .bind(active)
        .bind(Utc::now().naive_utc())
        .execute(db)
        .await?;
    Ok(true)
}

/// The action executor offered first for a new action (`rule.action_executors.first`).
pub fn default_action_type() -> &'static str {
    executor_for(ACTION_KEYS[0]).map_or(ACTION_KEYS[0], |executor| executor.key())
}

/// `Rule#destroy`: its conditions, actions and runs go with it.
pub async fn destroy_rule(db: &Db, family_id: Uuid, id: Uuid) -> Result<(), SaveError> {
    let mut tx = db.begin().await?;
    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM rules WHERE id = $1 AND family_id = $2 FOR UPDATE")
            .bind(id)
            .bind(family_id)
            .fetch_optional(&mut *tx)
            .await?;
    if owned.is_none() {
        return Err(SaveError::NotFound);
    }
    delete_rule_rows(&mut tx, &[id]).await?;
    tx.commit().await?;
    Ok(())
}

/// `family.rules.destroy_all` and `family.rule_groups.destroy_all`.
pub async fn destroy_all(db: &Db, family_id: Uuid) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM rules WHERE family_id = $1")
        .bind(family_id)
        .fetch_all(&mut *tx)
        .await?;
    delete_rule_rows(&mut tx, &ids).await?;
    sqlx::query("DELETE FROM rule_groups WHERE family_id = $1")
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn delete_rule_rows(conn: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM rule_runs WHERE rule_id = ANY($1)")
        .bind(ids)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM rule_actions WHERE rule_id = ANY($1)")
        .bind(ids)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "DELETE FROM rule_conditions WHERE parent_id IN \
         (SELECT id FROM rule_conditions WHERE rule_id = ANY($1))",
    )
    .bind(ids)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM rule_conditions WHERE rule_id = ANY($1)")
        .bind(ids)
        .execute(&mut *conn)
        .await?;
    // notification_deliveries cascade on the rule's deletion.
    sqlx::query("DELETE FROM rules WHERE id = ANY($1)")
        .bind(ids)
        .execute(conn)
        .await?;
    Ok(())
}

/// `Rule.create_from_grouping`: a categorization rule for the Quick Categorize Wizard. Returns
/// the saved rule, or `None` when the rule would not be valid.
pub async fn create_from_grouping(
    db: &Db,
    family_id: Uuid,
    grouping_key: &str,
    category_id: Uuid,
    transaction_type: Option<&str>,
) -> sqlx::Result<Option<Rule>> {
    let mut conditions = vec![ConditionInput {
        condition_type: Some("transaction_name".into()),
        operator: Some("like".into()),
        value: Some(grouping_key.to_string()),
        ..ConditionInput::default()
    }];
    if let Some(kind) = transaction_type.filter(|kind| !kind.is_empty()) {
        conditions.push(ConditionInput {
            condition_type: Some("transaction_type".into()),
            operator: Some("=".into()),
            value: Some(kind.to_string()),
            ..ConditionInput::default()
        });
    }
    let input = RuleInput {
        name: Some(grouping_key.to_string()),
        resource_type: Some("transaction".into()),
        active: Some(true),
        conditions,
        actions: vec![ActionInput {
            action_type: Some("set_transaction_category".into()),
            value: Some(category_id.to_string()),
            ..ActionInput::default()
        }],
        ..RuleInput::default()
    };
    match save_rule(db, family_id, None, &input, SaveOptions::default()).await {
        Ok(rule) => Ok(Some(rule)),
        Err(SaveError::Invalid(_) | SaveError::NotFound) => Ok(None),
        Err(SaveError::Db(error)) => Err(error),
    }
}
