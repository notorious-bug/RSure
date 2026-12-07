//! Logic of the `sessions` row. A session has no expiry column: it expires once it has not been
//! touched for [`INACTIVITY_TIMEOUT`]. Times are passed in so callers and tests control the clock.

use chrono::{Duration, NaiveDateTime};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::rows::Session;
use crate::db::Db;
use crate::encryption::EncryptedText;

pub const INACTIVITY_TIMEOUT: Duration = Duration::days(30);

/// How often an active session's `updated_at` is bumped, so the inactivity clock stays accurate
/// without a write on every request.
pub const SESSION_TOUCH_INTERVAL: Duration = Duration::hours(1);

/// Only keys that `DS::Tabs` renders may be persisted into the session's jsonb.
const ALLOWED_TAB_KEYS: [&str; 1] = ["account_sidebar_tab"];

impl Session {
    pub async fn find(db: &Db, id: Uuid) -> sqlx::Result<Option<Session>> {
        sqlx::query_as("SELECT * FROM sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
    }

    /// Opens a session for the user, records the login and counts the session on the user.
    pub async fn create(
        db: &Db,
        user_id: Uuid,
        user_agent: Option<&str>,
        ip_address: Option<&str>,
        now: NaiveDateTime,
    ) -> sqlx::Result<Session> {
        let ip_address = ip_address.filter(|ip| !ip.is_empty());
        let digest = ip_address.map(|ip| {
            Sha256::digest(ip.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        });

        let mut tx = db.begin().await?;
        let session: Session = sqlx::query_as(
            "INSERT INTO sessions (user_id, user_agent, ip_address, ip_address_digest, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $5) RETURNING *",
        )
        .bind(user_id)
        .bind(user_agent.map(EncryptedText::from))
        .bind(ip_address)
        .bind(digest)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE users SET last_login_at = $1, sessions_count = sessions_count + 1 WHERE id = $2")
            .bind(now)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(session)
    }

    pub async fn destroy(db: &Db, id: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            "WITH deleted AS (DELETE FROM sessions WHERE id = $1 RETURNING user_id) \
             UPDATE users SET sessions_count = greatest(sessions_count - 1, 0) \
             WHERE id IN (SELECT user_id FROM deleted)",
        )
        .bind(id)
        .execute(db)
        .await?;
        Ok(())
    }

    pub fn expired(&self, now: NaiveDateTime) -> bool {
        self.updated_at < now - INACTIVITY_TIMEOUT
    }

    /// Destroys the sessions inactive past the timeout and returns how many there were. A
    /// single `DELETE` re-checks its condition on the locked row, so a session touched
    /// meanwhile survives.
    pub async fn clean(db: &Db, now: NaiveDateTime) -> sqlx::Result<u64> {
        let deleted: i64 = sqlx::query_scalar(
            "WITH deleted AS (DELETE FROM sessions WHERE updated_at < $1 RETURNING user_id), \
             per_user AS (SELECT user_id, count(*) AS n FROM deleted GROUP BY user_id), \
             counted AS (UPDATE users SET sessions_count = greatest(sessions_count - per_user.n, 0) \
                         FROM per_user WHERE users.id = per_user.user_id RETURNING 1) \
             SELECT count(*) FROM deleted",
        )
        .bind(now - INACTIVITY_TIMEOUT)
        .fetch_one(db)
        .await?;
        Ok(u64::try_from(deleted).unwrap_or(0))
    }

    /// Resolves the value of the session cookie to a live session: the shared path for every
    /// way of authenticating, so inactivity expiry can't be bypassed. A session of an expired
    /// or deactivated user is destroyed. An active one has its clock refreshed once per
    /// [`SESSION_TOUCH_INTERVAL`].
    pub async fn find_active_by_cookie(
        db: &Db,
        cookie: Option<&str>,
        now: NaiveDateTime,
    ) -> sqlx::Result<Option<Session>> {
        let Some(id) = cookie.and_then(|c| Uuid::parse_str(c.trim()).ok()) else {
            return Ok(None);
        };
        let Some(session) = Self::find(db, id).await? else {
            return Ok(None);
        };
        let active: Option<bool> = sqlx::query_scalar("SELECT active FROM users WHERE id = $1")
            .bind(session.user_id)
            .fetch_optional(db)
            .await?;

        if active == Some(true) && !session.expired(now) {
            if session.updated_at < now - SESSION_TOUCH_INTERVAL {
                return sqlx::query_as(
                    "UPDATE sessions SET updated_at = $1 WHERE id = $2 RETURNING *",
                )
                .bind(now)
                .bind(id)
                .fetch_optional(db)
                .await;
            }
            Ok(Some(session))
        } else {
            Self::destroy(db, id).await?;
            Ok(None)
        }
    }

    pub fn preferred_tab(&self, tab_key: &str) -> Option<String> {
        self.data
            .as_ref()?
            .get("tab_preferences")?
            .get(tab_key)?
            .as_str()
            .map(str::to_string)
    }

    pub async fn set_preferred_tab(
        db: &Db,
        id: Uuid,
        tab_key: &str,
        tab_value: &str,
    ) -> sqlx::Result<()> {
        if !ALLOWED_TAB_KEYS.contains(&tab_key) {
            return Ok(());
        }
        sqlx::query(
            "UPDATE sessions SET data = jsonb_set(coalesce(data, '{}'::jsonb), '{tab_preferences}', \
               coalesce(data -> 'tab_preferences', '{}'::jsonb) || jsonb_build_object($2::text, $3::text)), \
             updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
        )
        .bind(id)
        .bind(tab_key)
        .bind(tab_value)
        .execute(db)
        .await?;
        Ok(())
    }
}
