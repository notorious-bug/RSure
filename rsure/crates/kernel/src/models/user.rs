//! Logic of the `users` row: names, email and the `preferences` jsonb.
//!
//! Preferences are read through [`Preferences`], a typed view of the stored JSON that tolerates
//! the odd shapes older writers left behind, and written through functions that re-read the row
//! under a lock, so two requests changing different keys never lose each other's update.

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::rows::User;
use crate::db::Db;
use crate::encryption::{EncryptedEmail, EncryptedText};

const DEFAULT_DASHBOARD_ORDER: [&str; 5] = [
    "insights_feed",
    "cashflow_sankey",
    "outflows_donut",
    "net_worth_chart",
    "balance_sheet",
];
const REPORTS_BIGGEST_EXPENSES_LIMITS: [i64; 3] = [5, 10, 25];
const DEFAULT_REPORTS_BIGGEST_EXPENSES_LIMIT: i64 = 10;

/// The pages that keep an order and a collapsed set under `<namespace>_section_order` and
/// `<namespace>_collapsed_sections`. A fixed set, so a request cannot reach other keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionNamespace {
    Reports,
    Portfolio,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown section namespace {0:?}")]
pub struct UnknownSectionNamespace(pub String);

impl SectionNamespace {
    pub fn parse(name: &str) -> Result<Self, UnknownSectionNamespace> {
        match name {
            "reports" => Ok(Self::Reports),
            "portfolio" => Ok(Self::Portfolio),
            other => Err(UnknownSectionNamespace(other.to_string())),
        }
    }

    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Reports => "reports",
            Self::Portfolio => "portfolio",
        }
    }

    fn default_order(self) -> &'static [&'static str] {
        match self {
            Self::Reports => &["trends_insights", "transactions_breakdown"],
            // Portfolio::SectionRegistry::KEYS
            Self::Portfolio => &[
                "kpis",
                "performance",
                "index_chart",
                "value_chart",
                "holdings",
                "accounts",
            ],
        }
    }

    fn order_key(self) -> String {
        format!("{}_section_order", self.prefix())
    }

    fn collapsed_key(self) -> String {
        format!("{}_collapsed_sections", self.prefix())
    }
}

/// `ActiveModel::Type::Boolean#cast(value) == true`.
fn cast_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => {
            let text = text.trim();
            !(text.is_empty()
                || matches!(text, "0" | "f" | "F" | "false" | "FALSE" | "off" | "OFF"))
        }
        _ => false,
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let items = value?.as_array()?;
    Some(
        items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect(),
    )
}

fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = Vec::with_capacity(items.len());
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen
}

fn deep_merge(into: &mut Map<String, Value>, from: &Map<String, Value>) {
    for (key, value) in from {
        match (into.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                deep_merge(existing, incoming)
            }
            _ => {
                into.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Read-only view of `users.preferences`.
#[derive(Debug, Clone, Copy)]
pub struct Preferences<'a>(&'a Value);

impl Preferences<'_> {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    fn flag(&self, key: &str) -> bool {
        self.get(key) == Some(&Value::Bool(true))
    }

    pub fn dashboard_section_collapsed(&self, section: &str) -> bool {
        self.get("collapsed_sections")
            .and_then(|sections| sections.get(section))
            == Some(&Value::Bool(true))
    }

    pub fn dashboard_section_order(&self) -> Vec<String> {
        string_list(self.get("section_order")).unwrap_or_else(|| {
            DEFAULT_DASHBOARD_ORDER
                .iter()
                .map(|s| s.to_string())
                .collect()
        })
    }

    pub fn dashboard_hidden_sections(&self) -> Vec<String> {
        string_list(self.get("hidden_sections")).unwrap_or_default()
    }

    fn layout(&self, section: &str, key: &str) -> Option<String> {
        self.get("dashboard_section_layout")?
            .get(section)?
            .get(key)?
            .as_str()
            .map(str::to_string)
    }

    /// Per-widget height preset ("compact", "auto" or "tall").
    pub fn dashboard_section_height(&self, section: &str) -> Option<String> {
        self.layout(section, "height")
    }

    /// Per-widget column span ("single" or "full").
    pub fn dashboard_section_width(&self, section: &str) -> Option<String> {
        self.layout(section, "col_span")
    }

    /// A stored order that is not an array, or repeats a key, reads as the default or once.
    pub fn section_order(&self, namespace: SectionNamespace) -> Vec<String> {
        match string_list(self.get(&namespace.order_key())) {
            Some(order) => unique(order),
            None => namespace
                .default_order()
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    pub fn section_collapsed(&self, namespace: SectionNamespace, section: &str) -> bool {
        self.get(&namespace.collapsed_key())
            .and_then(|collapsed| collapsed.get(section))
            == Some(&Value::Bool(true))
    }

    pub fn reports_section_order(&self) -> Vec<String> {
        self.section_order(SectionNamespace::Reports)
    }

    pub fn reports_section_collapsed(&self, section: &str) -> bool {
        self.section_collapsed(SectionNamespace::Reports, section)
    }

    pub fn reports_biggest_expenses_limit(&self) -> i64 {
        self.get("reports_biggest_expenses_limit")
            .and_then(Value::as_i64)
            .filter(|limit| REPORTS_BIGGEST_EXPENSES_LIMITS.contains(limit))
            .unwrap_or(DEFAULT_REPORTS_BIGGEST_EXPENSES_LIMIT)
    }

    pub fn show_balance_updates(&self) -> bool {
        self.flag("show_balance_updates")
    }

    /// Defaults to true: only an explicit `false` turns it off.
    pub fn show_split_grouped(&self) -> bool {
        self.get("show_split_grouped") != Some(&Value::Bool(false))
    }

    pub fn dashboard_two_column(&self) -> bool {
        self.flag("dashboard_two_column")
    }

    /// The accounts the dashboard's net cash line counts, once the user has picked them (`None`:
    /// the default selection).
    pub fn net_cash_account_ids(&self) -> Option<Vec<String>> {
        string_list(self.get("net_cash_account_ids"))
    }

    pub fn always_expanded_account_groups(&self) -> Vec<String> {
        string_list(self.get("always_expanded_account_groups")).unwrap_or_default()
    }

    pub fn always_expanded_account_group(&self, group: &str) -> bool {
        self.always_expanded_account_groups()
            .iter()
            .any(|g| g == group)
    }

    pub fn disable_modal_click_outside(&self) -> bool {
        self.flag("disable_modal_click_outside")
    }

    pub fn push_budget_warnings_enabled(&self) -> bool {
        self.flag("push_budget_warnings_enabled")
    }

    pub fn preview_features_enabled(&self) -> bool {
        self.flag("preview_features_enabled")
    }

    pub fn cashflow_preview_enabled(&self) -> bool {
        self.flag("cashflow_preview_enabled")
    }

    /// Account ids per account group, in the order the user dragged them.
    pub fn manual_account_order(&self) -> Map<String, Value> {
        self.get("manual_account_order")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn normalize_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

impl User {
    pub fn preferences(&self) -> Preferences<'_> {
        Preferences(&self.preferences)
    }

    pub fn display_name(&self) -> String {
        let name = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() {
            self.email.as_deref().unwrap_or_default().to_string()
        } else {
            name
        }
    }

    pub fn initial(&self) -> String {
        self.display_name()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default()
    }

    pub fn initials(&self) -> String {
        match (self.first_name.as_deref(), self.last_name.as_deref()) {
            (Some(first), Some(last)) if !first.is_empty() && !last.is_empty() => first
                .chars()
                .take(1)
                .chain(last.chars().take(1))
                .collect::<String>()
                .to_uppercase(),
            _ => self.initial(),
        }
    }

    /// The user with this email, matched after the same normalization writes apply.
    pub async fn find_by_email(db: &Db, email: &str) -> sqlx::Result<Option<User>> {
        let lookup = EncryptedEmail::new(normalize_email(email));
        sqlx::query_as("SELECT * FROM users WHERE email = ANY($1)")
            .bind(lookup.lookup_values())
            .fetch_optional(db)
            .await
    }

    pub async fn update_email(db: &Db, id: Uuid, email: &str) -> Result<()> {
        let email = normalize_email(email);
        if email.is_empty() {
            bail!("email can't be blank");
        }
        sqlx::query(
            "UPDATE users SET email = $1, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
        )
        .bind(EncryptedEmail::new(email))
        .bind(id)
        .execute(db)
        .await?;
        Ok(())
    }

    pub async fn update_names(
        db: &Db,
        id: Uuid,
        first: Option<&str>,
        last: Option<&str>,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE users SET first_name = $1, last_name = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $3",
        )
        .bind(normalize_name(first).map(EncryptedText::from))
        .bind(normalize_name(last).map(EncryptedText::from))
        .bind(id)
        .execute(db)
        .await?;
        Ok(())
    }

    /// Read-modify-write of the preferences under a row lock.
    pub async fn with_locked_preferences<R>(
        db: &Db,
        id: Uuid,
        change: impl FnOnce(&mut Map<String, Value>) -> R,
    ) -> sqlx::Result<R> {
        let mut tx = db.begin().await?;
        let current: Value =
            sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        let mut preferences = match current {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let result = change(&mut preferences);
        sqlx::query("UPDATE users SET preferences = $1, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2")
            .bind(Value::Object(preferences))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(result)
    }

    /// `update_column(:locale, ...)`: no validations, no `updated_at`.
    pub async fn set_locale(db: &Db, id: Uuid, locale: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE users SET locale = $2 WHERE id = $1")
            .bind(id)
            .bind(locale)
            .execute(db)
            .await
            .map(|_| ())
    }

    /// The period the user last picked, restored on their next visit.
    pub async fn set_default_period(db: &Db, id: Uuid, key: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE users SET default_period = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
        )
        .bind(id)
        .bind(key)
        .execute(db)
        .await
        .map(|_| ())
    }

    pub async fn update_show_balance_updates(db: &Db, id: Uuid, value: &str) -> sqlx::Result<()> {
        let shown = cast_boolean(&Value::String(value.to_string()));
        Self::with_locked_preferences(db, id, |prefs| {
            prefs.insert("show_balance_updates".into(), Value::Bool(shown));
        })
        .await
    }

    /// Adds or removes one key, so a stale tab hiding one widget can't bring back another.
    pub async fn update_dashboard_section_hidden(
        db: &Db,
        id: Uuid,
        section: &str,
        hidden: bool,
    ) -> sqlx::Result<()> {
        Self::with_locked_preferences(db, id, |prefs| {
            let mut keys = Preferences(&Value::Object(prefs.clone())).dashboard_hidden_sections();
            keys.retain(|key| key != section);
            if hidden {
                keys.push(section.to_string());
            }
            prefs.insert("hidden_sections".into(), json!(keys));
        })
        .await
    }

    /// `laid_out_order` is the order the dashboard laid its widgets out in, which also places
    /// widgets the saved order doesn't list yet.
    pub async fn update_dashboard_preferences(
        db: &Db,
        id: Uuid,
        prefs: &Value,
        laid_out_order: Option<&[String]>,
    ) -> sqlx::Result<()> {
        let Some(incoming) = prefs.as_object() else {
            return Ok(());
        };
        Self::with_locked_preferences(db, id, |stored| {
            let mut incoming = incoming.clone();
            if let Some(new_order) = string_list(incoming.get("section_order")) {
                let view = Value::Object(stored.clone());
                let view = Preferences(&view);
                let old_order = laid_out_order
                    .map(<[String]>::to_vec)
                    .unwrap_or_else(|| view.dashboard_section_order());
                let kept = keep_hidden_sections_in_order(
                    new_order,
                    &old_order,
                    &view.dashboard_hidden_sections(),
                );
                incoming.insert("section_order".into(), json!(kept));
            }
            for (key, value) in incoming {
                match value {
                    Value::Object(nested) => {
                        let slot = stored.entry(key).or_insert_with(|| json!({}));
                        match slot {
                            Value::Object(existing) => deep_merge(existing, &nested),
                            other => *other = Value::Object(nested),
                        }
                    }
                    other => {
                        stored.insert(key, other);
                    }
                }
            }
        })
        .await
    }

    /// `order` replaces the namespace's order; `collapsed` merges into its collapsed set. Only an
    /// array of keys (deduplicated) and a hash of key => flag are stored; any other shape is
    /// dropped, since the readers index into them.
    pub async fn update_section_preferences(
        db: &Db,
        id: Uuid,
        namespace: SectionNamespace,
        order: Option<&Value>,
        collapsed: Option<&Value>,
    ) -> sqlx::Result<()> {
        let mut changes: Vec<(String, Value)> = Vec::new();
        if let Some(order) = string_list(order) {
            changes.push((namespace.order_key(), json!(unique(order))));
        }
        if let Some(Value::Object(collapsed)) = collapsed {
            let flags: Map<String, Value> = collapsed
                .iter()
                .map(|(key, flag)| (key.clone(), Value::Bool(cast_boolean(flag))))
                .collect();
            changes.push((namespace.collapsed_key(), Value::Object(flags)));
        }
        if changes.is_empty() {
            return Ok(());
        }
        Self::with_locked_preferences(db, id, |stored| {
            for (key, value) in changes {
                match value {
                    Value::Object(flags) => {
                        let mut merged = match stored.get(&key) {
                            Some(Value::Object(existing)) => existing.clone(),
                            _ => Map::new(),
                        };
                        merged.extend(flags);
                        stored.insert(key, Value::Object(merged));
                    }
                    other => {
                        stored.insert(key, other);
                    }
                }
            }
        })
        .await
    }

    pub async fn update_reports_preferences(db: &Db, id: Uuid, prefs: &Value) -> sqlx::Result<()> {
        Self::update_section_preferences(
            db,
            id,
            SectionNamespace::Reports,
            prefs.get("reports_section_order"),
            prefs.get("reports_collapsed_sections"),
        )
        .await?;

        // A limit outside the offered choices is dropped, like any other bad value.
        let limit = match prefs.get("reports_biggest_expenses_limit") {
            Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
            Some(Value::Number(number)) => number.as_i64(),
            _ => None,
        };
        if let Some(limit) = limit.filter(|l| REPORTS_BIGGEST_EXPENSES_LIMITS.contains(l)) {
            Self::with_locked_preferences(db, id, |stored| {
                stored.insert("reports_biggest_expenses_limit".into(), json!(limit));
            })
            .await?;
        }
        Ok(())
    }
}

/// Places the hidden sections of `old_order` back after their nearest surviving predecessor.
fn keep_hidden_sections_in_order(
    new_order: Vec<String>,
    old_order: &[String],
    hidden: &[String],
) -> Vec<String> {
    let mut order: Vec<String> = new_order
        .into_iter()
        .filter(|key| !hidden.contains(key))
        .collect();
    let mut hidden_in_old: Vec<&String> = Vec::new();
    for key in old_order {
        if hidden.contains(key) && !hidden_in_old.contains(&key) {
            hidden_in_old.push(key);
        }
    }
    for key in hidden_in_old {
        let position = old_order.iter().position(|k| k == key).unwrap_or(0);
        let predecessor = old_order[..position]
            .iter()
            .rev()
            .find(|k| order.contains(k));
        let at = predecessor
            .and_then(|p| order.iter().position(|k| k == p))
            .map_or(0, |index| index + 1);
        order.insert(at, key.clone());
    }
    order
}
