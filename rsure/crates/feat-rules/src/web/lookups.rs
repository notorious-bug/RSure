//! The option lists the rules pages read values from, loaded once per condition or action type
//! (Sure's `Rule.share_option_lists`), and `Rule::ListFilter` over them.

use std::collections::{BTreeSet, HashMap};

use kernel::db::Db;
use uuid::Uuid;

use crate::executors::{ExecutorType, executor_for};
use crate::filters::filter_for;
use crate::model::{Action, Condition, RuleDef};

pub(super) type Options = Vec<(String, String)>;

#[derive(Default)]
pub(super) struct Lookups {
    conditions: HashMap<String, Option<Options>>,
    actions: HashMap<String, Option<Options>>,
    saved: HashMap<(String, String), Option<(String, String)>>,
}

impl Lookups {
    /// Reads the option lists the given rules' conditions and actions need.
    pub(super) async fn load(db: &Db, family_id: Uuid, defs: &[RuleDef]) -> sqlx::Result<Self> {
        let mut lookups = Lookups::default();
        for def in defs {
            for condition in def.leaf_conditions() {
                lookups
                    .load_condition(db, family_id, &condition.condition_type)
                    .await?;
            }
            for action in &def.actions {
                lookups.load_action(db, family_id, action).await?;
            }
        }
        Ok(lookups)
    }

    pub(super) async fn load_condition(
        &mut self,
        db: &Db,
        family_id: Uuid,
        condition_type: &str,
    ) -> sqlx::Result<()> {
        if !self.conditions.contains_key(condition_type) {
            let options = filter_for(condition_type).options(db, family_id).await?;
            self.conditions.insert(condition_type.to_string(), options);
        }
        Ok(())
    }

    pub(super) async fn load_action(
        &mut self,
        db: &Db,
        family_id: Uuid,
        action: &Action,
    ) -> sqlx::Result<()> {
        let Some(executor) = executor_for(&action.action_type) else {
            return Ok(());
        };
        if !self.actions.contains_key(&action.action_type) {
            let options = executor.options(db, family_id).await?;
            self.actions.insert(action.action_type.clone(), options);
        }
        if let Some(value) = action.value.as_deref().filter(|value| !value.is_empty()) {
            let listed = self.actions[&action.action_type]
                .as_ref()
                .is_none_or(|options| options.iter().any(|(_, id)| id == value));
            let key = (action.action_type.clone(), value.to_string());
            if !listed && !self.saved.contains_key(&key) {
                let saved = executor.option_for(db, family_id, value).await?;
                self.saved.insert(key, saved);
            }
        }
        Ok(())
    }

    /// `Rule::Condition#options`.
    pub(super) fn condition_options(&self, condition_type: &str) -> Option<&Options> {
        self.conditions.get(condition_type).and_then(Option::as_ref)
    }

    /// `Rule::Action#options`: the executor's options plus the option for a saved value they
    /// leave out.
    pub(super) fn action_options(&self, action: &Action) -> Option<Options> {
        let mut options = self.actions.get(&action.action_type)?.clone()?;
        let value = action.value.as_deref().filter(|value| !value.is_empty())?;
        if options.iter().all(|(_, id)| id != value)
            && let Some(Some(saved)) = self
                .saved
                .get(&(action.action_type.clone(), value.to_string()))
        {
            options.push(saved.clone());
        }
        Some(options)
    }

    pub(super) fn raw_action_options(&self, action_type: &str) -> Option<&Options> {
        self.actions.get(action_type).and_then(Option::as_ref)
    }
}

/// `Rule::Condition#value_display`.
pub(super) fn condition_value_display(lookups: &Lookups, condition: &Condition) -> String {
    let Some(value) = condition.value.as_deref().filter(|value| !value.is_empty()) else {
        return String::new();
    };
    match lookups.condition_options(&condition.condition_type) {
        Some(options) => options
            .iter()
            .find(|(_, option)| option == value)
            .map(|(label, _)| label.clone())
            .unwrap_or_default(),
        None => value.to_string(),
    }
}

/// `Rule::Action#value_display`.
pub(super) fn action_value_display(lookups: &Lookups, action: &Action) -> String {
    if action.value.as_deref().is_none_or(str::is_empty) {
        return String::new();
    }
    let Some(options) = lookups
        .action_options(action)
        .filter(|options| !options.is_empty())
    else {
        return String::new();
    };
    action
        .values()
        .iter()
        .filter_map(|value| {
            options
                .iter()
                .find(|(_, id)| id == value)
                .map(|(label, _)| label.clone())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn condition_label(condition: &Condition) -> String {
    filter_for(&condition.condition_type).label(&condition.condition_type)
}

pub(super) fn action_label(action_type: &str) -> String {
    executor_for(action_type).map_or_else(|| action_type.to_string(), |executor| executor.label())
}

/// `Rule#primary_condition_title`.
pub(super) fn primary_condition_title(lookups: &Lookups, def: &RuleDef) -> String {
    match def.displayable_conditions().first() {
        None => ui::i18n::t("rules.no_condition"),
        Some(condition) => format!(
            "If {} {} {}",
            condition_label(condition).to_lowercase(),
            condition.operator,
            condition_value_display(lookups, condition)
        ),
    }
}

/// `Rule::ListFilter`: what the page needs to search and filter the list in the browser.
pub(super) struct ListFilter<'a> {
    defs: &'a [RuleDef],
    lookups: &'a Lookups,
}

impl<'a> ListFilter<'a> {
    pub(super) fn new(defs: &'a [RuleDef], lookups: &'a Lookups) -> Self {
        ListFilter { defs, lookups }
    }

    fn condition_value(&self, condition: &Condition) -> Option<String> {
        let value = condition
            .value
            .as_deref()
            .filter(|value| !value.is_empty())?;
        match self.lookups.condition_options(&condition.condition_type) {
            None => Some(value.to_string()),
            Some(options) => options
                .iter()
                .find(|(_, id)| id == value)
                .map(|(label, _)| label.clone()),
        }
    }

    fn action_value(&self, action: &Action) -> Option<String> {
        let value = action.value.as_deref().filter(|value| !value.is_empty())?;
        let Some(options) = self.lookups.action_options(action) else {
            return Some(value.to_string());
        };
        if options.is_empty() {
            return None;
        }
        let values: Vec<String> = match executor_for(&action.action_type).map(|e| e.kind()) {
            Some(ExecutorType::MultiSelect) => action.values(),
            _ => vec![value.to_string()],
        };
        Some(
            values
                .iter()
                .filter_map(|value| {
                    options
                        .iter()
                        .find(|(_, id)| id == value)
                        .map(|(label, _)| label.clone())
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// The rule's name with the labels and values of its conditions and actions.
    pub(super) fn search_text(&self, def: &RuleDef) -> String {
        let mut parts: Vec<String> = vec![def.rule.name.clone().unwrap_or_default()];
        for condition in def.leaf_conditions() {
            parts.push(condition_label(condition));
            parts.push(self.condition_value(condition).unwrap_or_default());
        }
        for action in &def.actions {
            parts.push(action_label(&action.action_type));
            parts.push(self.action_value(action).unwrap_or_default());
        }
        parts
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(super) fn action_types(def: &RuleDef) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for action in &def.actions {
            if !types.contains(&action.action_type) {
                types.push(action.action_type.clone());
            }
        }
        types
    }

    pub(super) fn condition_types(def: &RuleDef) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for condition in def.leaf_conditions() {
            if !types.contains(&condition.condition_type) {
                types.push(condition.condition_type.clone());
            }
        }
        types
    }

    fn condition_account_ids(def: &RuleDef) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for condition in def.leaf_conditions() {
            if condition.condition_type == "transaction_account"
                && let Some(value) = condition.value.as_deref().filter(|v| !v.trim().is_empty())
                && !ids.iter().any(|id| id == value)
            {
                ids.push(value.to_string());
            }
        }
        ids
    }

    /// `[name, id]` pairs for the accounts the rules' conditions name.
    pub(super) fn account_options(&self) -> Options {
        let ids: BTreeSet<String> = self
            .defs
            .iter()
            .flat_map(Self::condition_account_ids)
            .collect();
        match self.lookups.condition_options("transaction_account") {
            Some(options) => options
                .iter()
                .filter(|(_, id)| ids.contains(id))
                .cloned()
                .collect(),
            None => Vec::new(),
        }
    }

    /// Only accounts the user can see, so the page holds no ids of others.
    pub(super) fn account_ids(&self, def: &RuleDef) -> Vec<String> {
        let visible: Vec<String> = self
            .lookups
            .condition_options("transaction_account")
            .map(|options| options.iter().map(|(_, id)| id.clone()).collect())
            .unwrap_or_default();
        Self::condition_account_ids(def)
            .into_iter()
            .filter(|id| visible.contains(id))
            .collect()
    }

    fn type_options(entries: impl Iterator<Item = (String, String)>) -> Options {
        let mut seen: Vec<(String, String)> = Vec::new();
        for (label, key) in entries {
            if !seen.iter().any(|(_, existing)| *existing == key) {
                seen.push((label, key));
            }
        }
        seen.sort_by_key(|(label, _)| label.to_lowercase());
        seen
    }

    /// `[label, key]` pairs for the action types the family's rules use.
    pub(super) fn action_type_options(&self) -> Options {
        Self::type_options(self.defs.iter().flat_map(|def| &def.actions).map(|action| {
            (
                action_label(&action.action_type),
                action.action_type.clone(),
            )
        }))
    }

    pub(super) fn condition_type_options(&self) -> Options {
        Self::type_options(
            self.defs
                .iter()
                .flat_map(RuleDef::leaf_conditions)
                .map(|condition| (condition_label(condition), condition.condition_type.clone())),
        )
    }
}
