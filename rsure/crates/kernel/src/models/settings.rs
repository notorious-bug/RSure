//! The `settings` table, written by rails-settings-cached in Sure.
//!
//! Each row is one variable whose `value` is YAML (`--- true`, `--- '02:22'`). Declared fields
//! have defaults and typed getters; anything else is a dynamic field, stored under a
//! `dynamic:` prefix. Only the fields RSure uses are declared: Sure's AI, provider and
//! encrypted API-key fields are left out.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::db::Db;

const DYNAMIC_PREFIX: &str = "dynamic:";

const DECLARED: &[&str] = &[
    "syncs_include_pending",
    "auto_sync_enabled",
    "auto_sync_time",
    "auto_sync_timezone",
    "market_data_sync_enabled",
    "market_data_sync_time",
    "market_data_sync_timezone",
    "page_cache_days",
    "page_cache_max_mb",
    "page_cache_cooldown_minutes",
    "onboarding_state",
    "require_invite_for_signup",
    "require_email_confirmation",
    "exchange_rate_provider",
    "securities_provider",
    "securities_providers",
];

pub const ONBOARDING_STATES: [&str; 3] = ["open", "closed", "invite_only"];

/// The three page-cache values: an environment variable wins over the saved setting, and a
/// value out of range from either is ignored in favour of the next source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageCacheSetting {
    Days,
    MaxMb,
    CooldownMinutes,
}

impl PageCacheSetting {
    fn var(self) -> &'static str {
        match self {
            Self::Days => "page_cache_days",
            Self::MaxMb => "page_cache_max_mb",
            Self::CooldownMinutes => "page_cache_cooldown_minutes",
        }
    }

    fn env_var(self) -> &'static str {
        match self {
            Self::Days => "PAGE_CACHE_DAYS",
            Self::MaxMb => "PAGE_CACHE_MAX_MB",
            Self::CooldownMinutes => "PAGE_CACHE_COOLDOWN_MINUTES",
        }
    }

    fn range_and_default(self) -> (std::ops::RangeInclusive<i64>, i64) {
        match self {
            Self::Days => (1..=365, 7),
            Self::MaxMb => (1..=100_000, 100),
            Self::CooldownMinutes => (0..=10_080, 60),
        }
    }
}

fn to_yaml(value: &Value) -> Result<String> {
    let yaml = serde_saphyr::to_string(value)?;
    let yaml = yaml.trim_end();
    Ok(match value {
        Value::Array(_) | Value::Object(_) => format!("---\n{yaml}\n"),
        _ if yaml.contains('\n') => format!("--- {}\n", serde_json::to_string(value)?),
        _ => format!("--- {yaml}\n"),
    })
}

fn from_yaml(text: &str) -> Option<Value> {
    if text.trim().is_empty() {
        return None;
    }
    serde_saphyr::from_str::<Value>(text)
        .ok()
        .filter(|v| !v.is_null())
}

fn is_declared(key: &str) -> bool {
    DECLARED.contains(&key)
}

/// Namespace for reading and writing the `settings` table.
pub struct Settings;

impl Settings {
    async fn read_row(db: &Db, var: &str) -> sqlx::Result<Option<Value>> {
        let stored: Option<Option<String>> =
            sqlx::query_scalar("SELECT value FROM settings WHERE var = $1")
                .bind(var)
                .fetch_optional(db)
                .await?;
        Ok(stored.flatten().as_deref().and_then(from_yaml))
    }

    async fn write_row(db: &Db, var: &str, value: &Value) -> Result<()> {
        sqlx::query(
            "INSERT INTO settings (var, value, created_at, updated_at) \
             VALUES ($1, $2, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
             ON CONFLICT (var) DO UPDATE SET value = EXCLUDED.value, updated_at = EXCLUDED.updated_at",
        )
        .bind(var)
        .bind(to_yaml(value)?)
        .execute(db)
        .await?;
        Ok(())
    }

    async fn delete_row(db: &Db, var: &str) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM settings WHERE var = $1")
            .bind(var)
            .execute(db)
            .await?;
        Ok(())
    }

    /// `Setting[key]`: a declared field's stored value, or a dynamic field's. `None` when unset,
    /// without applying defaults; use the typed getters for those.
    pub async fn get(db: &Db, key: &str) -> sqlx::Result<Option<Value>> {
        if is_declared(key) {
            Self::read_row(db, key).await
        } else {
            Self::read_row(db, &format!("{DYNAMIC_PREFIX}{key}")).await
        }
    }

    /// `Setting[key] = value`; null clears the field.
    pub async fn set(db: &Db, key: &str, value: Value) -> Result<()> {
        let var = if is_declared(key) {
            key.to_string()
        } else {
            format!("{DYNAMIC_PREFIX}{key}")
        };
        if value.is_null() {
            Self::delete_row(db, &var).await?;
        } else {
            Self::write_row(db, &var, &value).await?;
        }
        Ok(())
    }

    pub async fn key_exists(db: &Db, key: &str) -> sqlx::Result<bool> {
        if is_declared(key) {
            return Ok(true);
        }
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM settings WHERE var = $1)")
            .bind(format!("{DYNAMIC_PREFIX}{key}"))
            .fetch_one(db)
            .await
    }

    /// Deletes a dynamic field and returns its value. Declared fields can't be deleted.
    pub async fn delete(db: &Db, key: &str) -> sqlx::Result<Option<Value>> {
        if is_declared(key) {
            return Ok(None);
        }
        let value = Self::get(db, key).await?;
        Self::delete_row(db, &format!("{DYNAMIC_PREFIX}{key}")).await?;
        Ok(value)
    }

    pub async fn dynamic_keys(db: &Db) -> sqlx::Result<Vec<String>> {
        let vars: Vec<String> =
            sqlx::query_scalar("SELECT var FROM settings WHERE var LIKE 'dynamic:%' ORDER BY var")
                .fetch_all(db)
                .await?;
        Ok(vars
            .into_iter()
            .map(|var| var.trim_start_matches(DYNAMIC_PREFIX).to_string())
            .collect())
    }

    async fn string_or(db: &Db, key: &str, default: &str) -> sqlx::Result<String> {
        Ok(match Self::read_row(db, key).await? {
            Some(Value::String(text)) if !text.is_empty() => text,
            _ => default.to_string(),
        })
    }

    async fn bool_or(db: &Db, key: &str, default: bool) -> sqlx::Result<bool> {
        Ok(match Self::read_row(db, key).await? {
            Some(Value::Bool(flag)) => flag,
            _ => default,
        })
    }

    pub async fn syncs_include_pending(db: &Db) -> sqlx::Result<bool> {
        Self::bool_or(db, "syncs_include_pending", true).await
    }

    pub async fn auto_sync_enabled(db: &Db) -> sqlx::Result<bool> {
        Self::bool_or(db, "auto_sync_enabled", true).await
    }

    pub async fn auto_sync_time(db: &Db) -> sqlx::Result<String> {
        Self::string_or(db, "auto_sync_time", "02:22").await
    }

    pub async fn auto_sync_timezone(db: &Db) -> sqlx::Result<String> {
        Self::string_or(db, "auto_sync_timezone", "UTC").await
    }

    pub async fn market_data_sync_enabled(db: &Db) -> sqlx::Result<bool> {
        Self::bool_or(db, "market_data_sync_enabled", true).await
    }

    pub async fn market_data_sync_time(db: &Db) -> sqlx::Result<String> {
        Self::string_or(db, "market_data_sync_time", "22:00").await
    }

    pub async fn market_data_sync_timezone(db: &Db) -> sqlx::Result<String> {
        Self::string_or(db, "market_data_sync_timezone", "UTC").await
    }

    pub async fn require_invite_for_signup(db: &Db) -> sqlx::Result<bool> {
        Self::bool_or(db, "require_invite_for_signup", false).await
    }

    /// Whether a changed email address must be confirmed from the new inbox first. Sure's default
    /// comes from `REQUIRE_EMAIL_CONFIRMATION` and is on unless that says otherwise.
    pub async fn require_email_confirmation(db: &Db) -> sqlx::Result<bool> {
        let default = std::env::var("REQUIRE_EMAIL_CONFIRMATION").map_or(true, |v| v == "true");
        Self::bool_or(db, "require_email_confirmation", default).await
    }

    /// A blank stored state reads as `invite_only` when invites are required, else `open`.
    pub async fn onboarding_state(db: &Db) -> sqlx::Result<String> {
        let stored = Self::string_or(db, "onboarding_state", "").await?;
        if stored.is_empty() && Self::require_invite_for_signup(db).await? {
            return Ok("invite_only".into());
        }
        Ok(if stored.is_empty() {
            "open".into()
        } else {
            stored
        })
    }

    pub async fn set_onboarding_state(db: &Db, state: &str) -> Result<()> {
        if !ONBOARDING_STATES.contains(&state) {
            bail!("invalid onboarding state {state:?}");
        }
        Self::set(
            db,
            "require_invite_for_signup",
            Value::Bool(state == "invite_only"),
        )
        .await?;
        Self::set(db, "onboarding_state", Value::String(state.into())).await
    }

    /// The page-cache value in effect: environment first, then the saved setting, then the
    /// default. `env` reads an environment variable by name.
    pub async fn page_cache_value(
        db: &Db,
        setting: PageCacheSetting,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> sqlx::Result<i64> {
        let (range, default) = setting.range_and_default();
        let from_env = env(setting.env_var())
            .and_then(|text| text.trim().parse::<i64>().ok())
            .filter(|value| range.contains(value));
        if let Some(value) = from_env {
            return Ok(value);
        }
        let saved = Self::read_row(db, setting.var())
            .await?
            .and_then(|value| value.as_i64())
            .filter(|value| range.contains(value));
        Ok(saved.unwrap_or(default))
    }
}
