//! `rules/_form`, `rule/conditions/_condition`, `rule/conditions/_condition_group` and
//! `rule/actions/_action`: the rule form with its nested condition and action fields. Sure's split
//! builder is left out with the split action.

use chrono::NaiveDate;
use feat_taxonomy::pickers::tag_select::TagSelect;
use kernel::db::Db;
use kernel::models::Tag;
use ui::{
    ds::button::Button,
    forms::{Field, FormBuilder},
    html::{Attrs, Html, escape},
    i18n::{t, t_with},
    partials::form_errors,
};
use uuid::Uuid;

use super::lookups::{Lookups, Options};
use crate::executors::{ACTION_KEYS, ExecutorType, executor_for};
use crate::filters::{FILTER_KEYS, FilterType, VALUELESS_OPERATORS, filter_for};
use crate::model::{Action, RuleDef};
use crate::save::{ActionInput, ConditionInput, RuleInput};

const IDX: &str = "IDX_PLACEHOLDER";
const CHILD_IDX: &str = "IDX_CHILD_PLACEHOLDER";

#[derive(Debug, Clone, Default)]
pub(super) struct FormCondition {
    pub id: Option<Uuid>,
    pub condition_type: String,
    pub operator: String,
    pub value: Option<String>,
    pub subs: Vec<FormCondition>,
}

impl FormCondition {
    fn compound(&self) -> bool {
        self.condition_type == "compound"
    }

    fn persisted(&self) -> bool {
        self.id.is_some()
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct FormAction {
    pub id: Option<Uuid>,
    pub action_type: String,
    pub value: Option<String>,
}

/// A rule as the form shows it: stored, built from the page's prefill, or as it was submitted.
#[derive(Debug, Clone, Default)]
pub(super) struct FormRule {
    pub id: Option<Uuid>,
    pub resource_type: String,
    pub name: Option<String>,
    pub rule_group_id: Option<Uuid>,
    pub new_rule_group_name: Option<String>,
    pub effective_date: Option<NaiveDate>,
    pub stop_processing: bool,
    pub apply_immediately: bool,
    pub conditions: Vec<FormCondition>,
    pub actions: Vec<FormAction>,
    pub errors: Vec<String>,
}

impl FormRule {
    pub(super) fn from_def(def: &RuleDef) -> Self {
        FormRule {
            id: Some(def.rule.id),
            resource_type: def.rule.resource_type.clone(),
            name: def.rule.name.clone(),
            rule_group_id: def.rule.rule_group_id,
            new_rule_group_name: None,
            effective_date: def.rule.effective_date,
            stop_processing: def.rule.stop_processing,
            apply_immediately: def.rule.apply_immediately,
            conditions: def
                .conditions
                .iter()
                .map(|node| FormCondition {
                    id: Some(node.condition.id),
                    condition_type: node.condition.condition_type.clone(),
                    operator: node.condition.operator.clone(),
                    value: node.condition.value.clone(),
                    subs: node
                        .subs
                        .iter()
                        .map(|sub| FormCondition {
                            id: Some(sub.id),
                            condition_type: sub.condition_type.clone(),
                            operator: sub.operator.clone(),
                            value: sub.value.clone(),
                            subs: Vec::new(),
                        })
                        .collect(),
                })
                .collect(),
            actions: def
                .actions
                .iter()
                .map(|action| FormAction {
                    id: Some(action.id),
                    action_type: action.action_type.clone(),
                    value: action.value.clone(),
                })
                .collect(),
            errors: Vec::new(),
        }
    }

    /// The stored rule (when there is one) with the submitted attributes applied, as Rails'
    /// `assign_attributes` leaves it for the page that shows the errors.
    pub(super) fn from_input(
        stored: Option<&RuleDef>,
        input: &RuleInput,
        errors: Vec<String>,
    ) -> Self {
        let mut rule = stored.map(Self::from_def).unwrap_or_else(|| FormRule {
            resource_type: "transaction".to_string(),
            ..FormRule::default()
        });
        if let Some(value) = &input.resource_type {
            rule.resource_type.clone_from(value);
        }
        if let Some(name) = &input.name {
            rule.name = Some(name.clone());
        }
        if let Some(date) = input.effective_date {
            rule.effective_date = date;
        }
        if let Some(value) = input.stop_processing {
            rule.stop_processing = value;
        }
        if let Some(value) = input.apply_immediately {
            rule.apply_immediately = value;
        }
        if let Some(group) = input.rule_group_id {
            rule.rule_group_id = group;
        }
        if let Some(name) = &input.new_rule_group_name {
            rule.new_rule_group_name = Some(name.clone());
        }
        merge_conditions(&mut rule.conditions, &input.conditions);
        merge_actions(&mut rule.actions, &input.actions);
        rule.errors = errors;
        rule
    }
}

fn merge_conditions(stored: &mut Vec<FormCondition>, inputs: &[ConditionInput]) {
    for input in inputs {
        let position = input
            .id
            .and_then(|id| stored.iter().position(|condition| condition.id == Some(id)));
        match position {
            Some(index) if input.destroy => {
                stored.remove(index);
            }
            Some(index) => {
                let condition = &mut stored[index];
                if let Some(value) = &input.condition_type {
                    condition.condition_type.clone_from(value);
                }
                if let Some(value) = &input.operator {
                    condition.operator.clone_from(value);
                }
                if input.value.is_some() {
                    condition.value.clone_from(&input.value);
                }
                merge_conditions(&mut condition.subs, &input.subs);
            }
            None if input.destroy => {}
            None => {
                let mut condition = FormCondition {
                    id: None,
                    condition_type: input.condition_type.clone().unwrap_or_default(),
                    operator: input.operator.clone().unwrap_or_default(),
                    value: input.value.clone(),
                    subs: Vec::new(),
                };
                merge_conditions(&mut condition.subs, &input.subs);
                stored.push(condition);
            }
        }
    }
}

fn merge_actions(stored: &mut Vec<FormAction>, inputs: &[ActionInput]) {
    for input in inputs {
        let position = input
            .id
            .and_then(|id| stored.iter().position(|action| action.id == Some(id)));
        match position {
            Some(index) if input.destroy => {
                stored.remove(index);
            }
            Some(index) => {
                let action = &mut stored[index];
                if let Some(value) = &input.action_type {
                    action.action_type.clone_from(value);
                }
                if input.value.is_some() {
                    action.value.clone_from(&input.value);
                }
            }
            None if input.destroy => {}
            None => stored.push(FormAction {
                id: None,
                action_type: input.action_type.clone().unwrap_or_default(),
                value: input.value.clone(),
            }),
        }
    }
}

/// What the form reads besides the rule: option lists, the tags and the registry JSON.
pub(super) struct FormContext {
    lookups: Lookups,
    tags: Vec<Tag>,
    groups: Vec<(Uuid, String)>,
    registry_json: String,
    filters_json: String,
    offered: Vec<&'static str>,
}

fn json_options(options: Option<&Options>) -> serde_json::Value {
    match options {
        Some(options) => serde_json::Value::Array(
            options
                .iter()
                .map(|(label, value)| serde_json::json!([label, value]))
                .collect(),
        ),
        None => serde_json::Value::Null,
    }
}

impl FormContext {
    pub(super) async fn load(
        db: &Db,
        family_id: Uuid,
        currency: &str,
        rule: &FormRule,
    ) -> sqlx::Result<Self> {
        let mut lookups = Lookups::default();
        for key in FILTER_KEYS {
            lookups.load_condition(db, family_id, key).await?;
        }
        let mut offered: Vec<&'static str> = ACTION_KEYS
            .iter()
            .copied()
            .filter(|key| executor_for(key).is_some_and(|executor| !executor.inert()))
            .collect();
        for action in &rule.actions {
            if let Some(executor) = executor_for(&action.action_type)
                && !offered.contains(&executor.key())
            {
                offered.push(executor.key());
            }
        }
        for key in &offered {
            lookups
                .load_action(db, family_id, &probe(key, None))
                .await?;
        }
        for action in &rule.actions {
            lookups
                .load_action(
                    db,
                    family_id,
                    &probe(&action.action_type, action.value.clone()),
                )
                .await?;
        }
        let tags = feat_taxonomy::models::tag::list(db, family_id)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let groups = crate::model::groups_alphabetically(db, family_id)
            .await?
            .into_iter()
            .map(|group| (group.id, group.name))
            .collect();

        let step = kernel::money::Currency::find(currency)
            .map(|currency| currency.step().to_string())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .unwrap_or(serde_json::Value::Null);
        let filters: Vec<serde_json::Value> = FILTER_KEYS
            .iter()
            .map(|key| {
                let filter = filter_for(key);
                serde_json::json!({
                    "type": filter.kind().as_str(),
                    "key": key,
                    "label": filter.label(key),
                    "operators": filter
                        .operators()
                        .into_iter()
                        .map(|(label, operator)| serde_json::json!([label, operator]))
                        .collect::<Vec<_>>(),
                    "options": json_options(lookups.condition_options(key)),
                    "number_step": step,
                })
            })
            .collect();
        let executors: Vec<serde_json::Value> = offered
            .iter()
            .filter_map(|key| executor_for(key))
            .map(|executor| {
                serde_json::json!({
                    "type": executor.kind().as_str(),
                    "key": executor.key(),
                    "label": executor.label(),
                    "options": json_options(lookups.raw_action_options(executor.key())),
                })
            })
            .collect();
        let registry_json =
            serde_json::json!({ "filters": filters, "executors": executors }).to_string();
        let filters_json = serde_json::Value::Array(filters).to_string();
        Ok(FormContext {
            lookups,
            tags,
            groups,
            registry_json,
            filters_json,
            offered,
        })
    }

    fn executors_json(&self) -> String {
        let executors: Vec<serde_json::Value> = self
            .offered
            .iter()
            .filter_map(|key| executor_for(key))
            .map(|executor| {
                serde_json::json!({
                    "type": executor.kind().as_str(),
                    "key": executor.key(),
                    "label": executor.label(),
                    "options": json_options(self.lookups.raw_action_options(executor.key())),
                })
            })
            .collect();
        serde_json::Value::Array(executors).to_string()
    }
}

fn probe(action_type: &str, value: Option<String>) -> Action {
    Action {
        id: Uuid::nil(),
        rule_id: Uuid::nil(),
        action_type: action_type.to_string(),
        value,
        created_at: chrono::NaiveDateTime::default(),
    }
}

/// Rails writes ids of nested fields with `]` dropped and `[` as `_`.
fn rails_ids(html: Html) -> Html {
    let mut out = String::with_capacity(html.0.len());
    let mut rest = html.0.as_str();
    while let Some(start) = ["id=\"", "for=\""]
        .iter()
        .filter_map(|needle| {
            rest.find(&format!(" {needle}"))
                .map(|at| (at, needle.len() + 1))
        })
        .min()
    {
        let (at, len) = start;
        let value_start = at + len;
        out.push_str(&rest[..value_start]);
        rest = &rest[value_start..];
        let end = rest.find('"').unwrap_or(rest.len());
        out.push_str(&rest[..end].replace('[', "_").replace(']', ""));
        rest = &rest[end..];
    }
    out.push_str(rest);
    Html(out)
}

fn hidden(form: &FormBuilder, method: &str, value: &str, data: Option<(&str, &str)>) -> Html {
    let attrs = Attrs::new()
        .set("type", "hidden")
        .set("value", value)
        .set("name", form.field_name(method))
        .set("id", form.field_id(method))
        .set("autocomplete", "off");
    let attrs = match data {
        Some((key, value)) => attrs.data(key, value),
        None => attrs,
    };
    rails_ids(Html(format!("<input{attrs} />")))
}

fn choices(options: &[(String, String)]) -> Vec<(&str, &str)> {
    options
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect()
}

fn icon_button(action: &str, destroy_param: Option<(&str, bool)>) -> Html {
    let mut icon = ui::icons::Icon::new("trash-2")
        .size("sm")
        .as_button(true)
        .attrs(Attrs::new().data("action", action));
    if let Some((key, value)) = destroy_param {
        icon = icon.attrs(Attrs::new().data("action", action).data(key, value));
    }
    icon.render()
}

fn condition_value_field(form: &FormBuilder, condition: &FormCondition, ctx: &FormContext) -> Html {
    let filter = filter_for(&condition.condition_type);
    let value = condition.value.as_deref().unwrap_or_default();
    let html = match filter.kind() {
        FilterType::Select => {
            let options = ctx
                .lookups
                .condition_options(&condition.condition_type)
                .cloned()
                .unwrap_or_default();
            form.select("value", &choices(&options), &Field::new().selected(value))
        }
        FilterType::Number => form.number_field(
            "value",
            &Field::new()
                .placeholder("10")
                .attr("step", "0.01")
                .value(value),
        ),
        FilterType::Text => form.text_field(
            "value",
            &Field::new()
                .placeholder(&t("rule.conditions.condition.value_placeholder"))
                .value(value),
        ),
    };
    rails_ids(html)
}

/// `rule/conditions/_condition`.
fn condition_row(
    prefix: &str,
    condition: &FormCondition,
    ctx: &FormContext,
    show_prefix: bool,
) -> Html {
    let form = FormBuilder::new(prefix);
    let filter = filter_for(&condition.condition_type);
    let types: Vec<(String, &str)> = FILTER_KEYS
        .iter()
        .map(|key| (filter_for(key).label(key), *key))
        .collect();
    let types: Vec<(&str, &str)> = types
        .iter()
        .map(|(label, key)| (label.as_str(), *key))
        .collect();
    let operators = filter.operators();
    let operators: Vec<(&str, &str)> = operators
        .iter()
        .map(|(label, operator)| (label.as_str(), *operator))
        .collect();
    let prefix_html = if show_prefix {
        "<div class=\"pl-2\" data-condition-prefix><span class=\"font-medium uppercase text-xs\">and</span></div>"
    } else {
        ""
    };
    let type_select = rails_ids(
        form.select(
            "condition_type",
            &types,
            &Field::new()
                .selected(&condition.condition_type)
                .data("action", "rule--conditions#handleConditionTypeChange"),
        ),
    );
    let operator_select = rails_ids(
        form.select(
            "operator",
            &operators,
            &Field::new()
                .container_class("w-full")
                .selected(&condition.operator)
                .data("rule__conditions_target", "operatorSelect")
                .data("action", "rule--conditions#handleOperatorChange"),
        ),
    );
    let valueless = serde_json::to_string(&VALUELESS_OPERATORS).unwrap_or_default();
    Html(format!(
        "<li data-controller=\"rule--conditions\" data-rule--conditions-condition-filters-value=\"{filters}\" data-rule--conditions-valueless-operators-value=\"{valueless}\" class=\"flex items-center gap-3\">{prefix_html}<div class=\"grid grid-cols-2 gap-2 items-center h-full\">{destroy}<div class=\"w-full\">{type_select}</div>{operator_select}<div data-rule--conditions-target=\"filterValue\" class=\"col-span-2 w-full\">{value}</div></div>{trash}</li>{id}",
        filters = escape(&ctx.filters_json),
        valueless = escape(&valueless),
        destroy = hidden(
            &form,
            "_destroy",
            "false",
            Some(("rule__conditions_target", "destroyField"))
        )
        .0,
        value = condition_value_field(&form, condition, ctx).0,
        trash = icon_button(
            "rule--conditions#remove",
            Some(("rule__conditions_destroy_param", condition.persisted()))
        )
        .0,
        id = persisted_id(&form, condition.id),
    ))
}

/// The hidden `id` field Rails' `fields_for` writes after a saved record's fields.
fn persisted_id(form: &FormBuilder, id: Option<Uuid>) -> String {
    id.map(|id| hidden(form, "id", &id.to_string(), None).0)
        .unwrap_or_default()
}

/// `rule/conditions/_condition_group`.
fn condition_group(prefix: &str, condition: &FormCondition, ctx: &FormContext) -> Html {
    let form = FormBuilder::new(prefix);
    let sub_template = {
        let sub_prefix = format!("{prefix}[sub_conditions_attributes][{CHILD_IDX}]");
        let first = FILTER_KEYS[0];
        let blank = FormCondition {
            condition_type: first.to_string(),
            operator: filter_for(first)
                .operators()
                .first()
                .map(|(_, operator)| (*operator).to_string())
                .unwrap_or_default(),
            ..FormCondition::default()
        };
        condition_row(&sub_prefix, &blank, ctx, false)
    };
    let mut subs = String::new();
    for (index, sub) in condition
        .subs
        .iter()
        .filter(|sub| sub.persisted())
        .enumerate()
    {
        let sub_prefix = format!("{prefix}[sub_conditions_attributes][{index}]");
        subs.push_str(&condition_row(&sub_prefix, sub, ctx, false).0);
    }
    let all_any = [
        (t("rule.conditions.condition_group.all"), "and"),
        (t("rule.conditions.condition_group.any"), "or"),
    ];
    let all_any: Vec<(&str, &str)> = all_any
        .iter()
        .map(|(label, value)| (label.as_str(), *value))
        .collect();
    let operator = rails_ids(
        form.select(
            "operator",
            &all_any,
            &Field::new()
                .container_class("w-fit")
                .selected(&condition.operator)
                .data("rules_target", "operatorField"),
        ),
    );
    let add = Button::new()
        .text(&t("rule.conditions.condition_group.add_condition"))
        .icon("plus")
        .variant("ghost")
        .attr("type", "button")
        .data("action", "rule--conditions#addSubCondition")
        .render();
    Html(format!(
        "<li data-controller=\"rule--conditions\" class=\"border border-secondary rounded-md p-4 space-y-3\">{kind}{destroy}<div class=\"flex items-center justify-between gap-2\"><div class=\"flex items-center gap-2\"><div class=\"pl-2\" data-condition-prefix><span class=\"font-medium uppercase text-xs\">{and}</span></div><p class=\"text-sm text-secondary\">{match_text}</p>{operator}<p class=\"text-sm text-secondary\">{of}</p></div>{trash}</div><template data-rule--conditions-target=\"subConditionTemplate\">{sub_template}</template><ul data-rule--conditions-target=\"subConditionsList\" class=\"space-y-3\">{subs}</ul>{add}</li>{id}",
        kind = hidden(&form, "condition_type", "compound", None).0,
        destroy = hidden(
            &form,
            "_destroy",
            "false",
            Some(("rule__conditions_target", "destroyField"))
        )
        .0,
        and = escape(&t("rule.conditions.condition_group.and_prefix")),
        match_text = escape(&t("rule.conditions.condition_group.match")),
        of = escape(&t(
            "rule.conditions.condition_group.of_the_following_conditions"
        )),
        trash = icon_button(
            "rule--conditions#remove",
            Some(("rule__conditions_destroy_param", condition.persisted()))
        )
        .0,
        sub_template = sub_template.0,
        id = persisted_id(&form, condition.id),
        add = add.0,
    ))
}

/// `rule/actions/_action`.
fn action_row(prefix: &str, action: &FormAction, ctx: &FormContext) -> Html {
    let form = FormBuilder::new(prefix);
    let executor = executor_for(&action.action_type);
    let kind = executor.map_or(ExecutorType::Function, |executor| executor.kind());
    let labels: Vec<(String, &str)> = ctx
        .offered
        .iter()
        .filter_map(|key| executor_for(key))
        .map(|executor| (executor.label(), executor.key()))
        .collect();
    let labels: Vec<(&str, &str)> = labels
        .iter()
        .map(|(label, key)| (label.as_str(), *key))
        .collect();
    let type_select = rails_ids(
        form.select(
            "action_type",
            &labels,
            &Field::new()
                .selected(&action.action_type)
                .data("action", "rule--actions#handleActionTypeChange"),
        ),
    );
    let to = format!(
        "<span class=\"font-medium text-primary uppercase text-xs\">{}</span>",
        escape(&t("rules.actions.to_label"))
    );
    let tag_select = |selected: Vec<Uuid>| {
        rails_ids(
            TagSelect::new(&form, ctx.tags.clone(), selected)
                .attribute("value")
                .show_label(false)
                .render(),
        )
    };
    let value = action.value.clone().unwrap_or_default();
    let current_options = ctx
        .lookups
        .action_options(&probe(&action.action_type, action.value.clone()));
    let value_inner = match kind {
        ExecutorType::Select => {
            let options = current_options.unwrap_or_default();
            format!(
                "{to}{}",
                rails_ids(form.select("value", &choices(&options), &Field::new().selected(&value)))
                    .0
            )
        }
        ExecutorType::MultiSelect => {
            let selected = value
                .split(',')
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            format!("{to}{}", tag_select(selected).0)
        }
        ExecutorType::Text => format!(
            "{to}{}",
            rails_ids(
                form.text_field(
                    "value",
                    &Field::new()
                        .placeholder(&t("rules.actions.value_placeholder"))
                        .value(&value),
                )
            )
            .0
        ),
        ExecutorType::Function | ExecutorType::Split => String::new(),
    };
    let value_class = if kind == ExecutorType::Function {
        "min-w-1/2 flex items-center gap-2 hidden"
    } else {
        "min-w-1/2 flex items-center gap-2"
    };
    let templates = format!(
        "<template data-rule--actions-target=\"selectTemplate\">{to}{select}</template><template data-rule--actions-target=\"multiSelectTemplate\">{to}{multi}</template><template data-rule--actions-target=\"textTemplate\">{to}{text}</template>",
        select = rails_ids(form.select("value", &[], &Field::new())).0,
        multi = tag_select(Vec::new()).0,
        text = rails_ids(form.text_field(
            "value",
            &Field::new().placeholder(&t("rules.actions.value_placeholder")),
        ))
        .0,
    );
    Html(format!(
        "<li data-controller=\"rule--actions\" data-rule--actions-action-executors-value=\"{executors}\" class=\"flex gap-3 items-center\">{destroy}<div class=\"grid grid-cols-1 gap-2 items-center h-full w-full\"><div class=\"grow\">{type_select}</div><div class=\"{value_class}\" data-rule--actions-target=\"actionValue\">{value_inner}</div></div>{trash}{templates}</li>{id}",
        executors = escape(&ctx.executors_json()),
        destroy = hidden(
            &form,
            "_destroy",
            "false",
            Some(("rule__actions_target", "destroyField"))
        )
        .0,
        trash = icon_button(
            "rule--actions#remove",
            Some(("rule__actions_destroy_param", action.id.is_some()))
        )
        .0,
        id = persisted_id(&form, action.id),
    ))
}

fn section_heading(label: &str) -> String {
    format!(
        "<div class=\"flex items-center gap-1 text-secondary\"><h3 class=\"text-sm font-medium text-primary\">{}</h3></div>",
        escape(label)
    )
}

/// `rules/_form.html.erb`.
pub(super) fn form_body(rule: &FormRule, ctx: &FormContext) -> Html {
    let form = FormBuilder::new("rule");
    let (url, method) = match rule.id {
        Some(id) => (format!("/rules/{id}"), "patch"),
        None => ("/rules".to_string(), "post"),
    };
    let attrs = Attrs::new()
        .set("class", "space-y-6")
        .data("controller", "rules")
        .data("rule_registry_value", &ctx.registry_json);
    let resource = format!("{}s", rule.resource_type);

    let errors = if rule.errors.is_empty() {
        String::new()
    } else {
        form_errors(&rule.errors).0
    };
    let group_options: Vec<(&str, String)> = ctx
        .groups
        .iter()
        .map(|(id, name)| (name.as_str(), id.to_string()))
        .collect();
    let group_choices: Vec<(&str, &str)> = group_options
        .iter()
        .map(|(name, id)| (*name, id.as_str()))
        .collect();
    let mut group_field = Field::new()
        .label(&t("rules.form.group_select_label"))
        .include_blank_text(&t("rules.form.no_group"));
    if let Some(group) = rule.rule_group_id {
        group_field = group_field.selected(group);
    }
    let new_group_field = Field::new()
        .label(&t("rules.form.new_group_label"))
        .placeholder(&t("rules.form.new_group_placeholder"))
        .value(rule.new_rule_group_name.as_deref().unwrap_or_default());

    let first_filter = FILTER_KEYS[0];
    let blank_condition = FormCondition {
        condition_type: first_filter.to_string(),
        operator: filter_for(first_filter)
            .operators()
            .first()
            .map(|(_, operator)| (*operator).to_string())
            .unwrap_or_default(),
        ..FormCondition::default()
    };
    let blank_group = FormCondition {
        condition_type: "compound".to_string(),
        operator: "and".to_string(),
        ..FormCondition::default()
    };
    let placeholder_prefix = format!("rule[conditions_attributes][{IDX}]");
    let mut condition_rows = String::new();
    for (index, condition) in rule.conditions.iter().enumerate() {
        let prefix = format!("rule[conditions_attributes][{index}]");
        if condition.compound() {
            condition_rows.push_str(&condition_group(&prefix, condition, ctx).0);
        } else {
            condition_rows.push_str(&condition_row(&prefix, condition, ctx, true).0);
        }
    }
    let default_action = ctx.offered.first().copied().unwrap_or(ACTION_KEYS[0]);
    let blank_action = FormAction {
        id: None,
        action_type: default_action.to_string(),
        value: None,
    };
    let action_placeholder = format!("rule[actions_attributes][{IDX}]");
    let mut action_rows = String::new();
    for (index, action) in rule.actions.iter().enumerate() {
        let prefix = format!("rule[actions_attributes][{index}]");
        action_rows.push_str(&action_row(&prefix, action, ctx).0);
    }

    let button = |text: String, icon: &str, action: &str| {
        Button::new()
            .text(&text)
            .icon(icon)
            .variant("ghost")
            .attr("type", "button")
            .data("action", action)
            .render()
            .0
    };
    let date_enabled = rule.effective_date.is_some();
    let date_value = rule
        .effective_date
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let radio_all = rails_ids(form.radio_button("effective_date_enabled", "false", &{
        let field = Field::new().data("action", "rules#clearEffectiveDate");
        if date_enabled {
            field
        } else {
            field.flag("checked")
        }
    }));
    let radio_from = rails_ids(form.radio_button("effective_date_enabled", "true", &{
        let field = Field::new();
        if date_enabled {
            field.flag("checked")
        } else {
            field
        }
    }));
    let date_field = rails_ids(
        form.date_field(
            "effective_date",
            &Field::new()
                .container_class("w-fit")
                .data("rules_target", "effectiveDateInput")
                .value(&date_value),
        ),
    );
    let toggle_section = |label_key: &str, description_key: &str, method: &str, on: bool| {
        format!(
            "<section class=\"flex items-center gap-4 justify-between\"><div class=\"text-sm space-y-1\"><h3 class=\"font-medium text-primary\">{}</h3><p class=\"text-secondary\">{}</p></div>{}</section>",
            escape(&t(label_key)),
            escape(&t(description_key)),
            form.toggle(method, on).render().0
        )
    };
    let submit_key = if rule.id.is_some() {
        "helpers.submit.update"
    } else {
        "helpers.submit.create"
    };

    let fields = format!(
        "{resource_type}{errors}<section class=\"space-y-4\"><div class=\"flex items-center gap-1 text-secondary\">{tag_icon}<h3 class=\"text-sm font-medium text-primary\">{name_label}</h3></div><div class=\"ml-6\">{name}</div></section><section class=\"space-y-4\"><div class=\"flex items-center gap-1 text-secondary\">{folder_icon}<h3 class=\"text-sm font-medium text-primary\">{group_label}</h3></div><div class=\"ml-6 grid grid-cols-1 sm:grid-cols-2 gap-2\">{group_select}{new_group}</div><p class=\"ml-6 text-xs text-secondary\">{group_hint}</p></section><section class=\"space-y-4\"><div class=\"flex items-center gap-1 text-secondary\"><h3 class=\"text-sm font-medium text-primary\">IF</h3></div><template data-rules-target=\"conditionGroupTemplate\">{group_template}</template><template data-rules-target=\"conditionTemplate\">{condition_template}</template><div class=\"ml-6 space-y-4\"><ul data-rules-target=\"conditionsList\" class=\"space-y-3\">{condition_rows}</ul><div class=\"flex items-center gap-2\">{add_condition}{add_group}</div></div></section><section class=\"space-y-4\">{then}<template data-rules-target=\"actionTemplate\">{action_template}</template><div class=\"ml-6 space-y-4\"><ul data-rules-target=\"actionsList\" class=\"space-y-3\">{action_rows}</ul>{add_action}</div></section><section class=\"space-y-4\"><div class=\"flex items-center gap-1 text-secondary\"><h3 class=\"text-sm font-medium text-primary\">FOR</h3></div><div class=\"ml-6 space-y-3\"><div class=\"flex items-center gap-2\">{radio_all}<label class=\"text-sm text-primary\" for=\"rule_effective_date_enabled_false\">{all_past}</label></div><div class=\"flex items-center gap-2\"><div class=\"flex items-center gap-2\">{radio_from}<label class=\"text-sm text-primary\" for=\"rule_effective_date_enabled_true\">{starting}</label></div>{date_field}</div></div></section>{stop}{immediately}{submit}",
        resource_type = hidden(&form, "resource_type", &rule.resource_type, None).0,
        tag_icon = ui::icons::Icon::new("tag").size("sm").render().0,
        folder_icon = ui::icons::Icon::new("folder").size("sm").render().0,
        name_label = escape(&t("rules.form.rule_name_label")),
        name = form
            .text_field(
                "name",
                &Field::new()
                    .placeholder(&t("rules.form.rule_name_placeholder"))
                    .class("form-field__input")
                    .value(rule.name.as_deref().unwrap_or_default()),
            )
            .0,
        group_label = escape(&t("rules.form.group_label")),
        group_select = form.select("rule_group_id", &group_choices, &group_field).0,
        new_group = form.text_field("new_rule_group_name", &new_group_field).0,
        group_hint = escape(&t("rules.form.group_hint")),
        group_template = condition_group(&placeholder_prefix, &blank_group, ctx).0,
        condition_template = condition_row(&placeholder_prefix, &blank_condition, ctx, true).0,
        add_condition = button(t("rules.form.add_condition"), "plus", "rules#addCondition"),
        add_group = button(
            t("rules.form.add_condition_group"),
            "copy-plus",
            "rules#addConditionGroup"
        ),
        then = section_heading(&t("rules.form.then")),
        action_template = action_row(&action_placeholder, &blank_action, ctx).0,
        add_action = button(t("rules.form.add_action"), "plus", "rules#addAction"),
        all_past = escape(&t_with(
            "rules.form.all_past_and_future",
            &[("resource", &resource)]
        )),
        starting = escape(&t("rules.form.starting_from")),
        stop = toggle_section(
            "rules.form.stop_processing_label",
            "rules.form.stop_processing_description",
            "stop_processing",
            rule.stop_processing,
        ),
        immediately = toggle_section(
            "rules.form.apply_immediately_label",
            "rules.form.apply_immediately_description",
            "apply_immediately",
            rule.apply_immediately,
        ),
        submit = form.submit(&t_with(submit_key, &[("model", &"Rule")])).0,
    );
    form.form_with(&url, method, &attrs, |_| Html(fields))
}
