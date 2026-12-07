//! Logic of the `families` row: time zone, preview features, activity range.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use uuid::Uuid;

use super::rails_zones::MAPPING;
use super::rows::Family;
use crate::db::Db;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimeZoneError {
    #[error("is invalid")]
    Invalid,
    #[error("{0}")]
    Database(String),
}

impl From<sqlx::Error> for TimeZoneError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.to_string())
    }
}

/// `ActiveSupport::TimeZone[name]`: an IANA identifier or a Rails friendly name.
fn lookup_zone(name: &str) -> Option<Tz> {
    let name = name.trim();
    let iana = MAPPING
        .iter()
        .find(|(friendly, _)| *friendly == name)
        .map_or(name, |(_, iana)| iana);
    Tz::from_str(iana).ok()
}

impl Family {
    /// The zone requests and syncs run in. A blank or unknown zone falls back to UTC, the app's
    /// zone, instead of failing, since the column is free text.
    pub fn resolved_time_zone(&self) -> Tz {
        self.timezone
            .as_deref()
            .filter(|zone| !zone.trim().is_empty())
            .and_then(lookup_zone)
            .unwrap_or(Tz::UTC)
    }

    /// The calendar date of `at` in the family's zone.
    pub fn local_date(&self, at: DateTime<Utc>) -> NaiveDate {
        self.resolved_time_zone()
            .from_utc_datetime(&at.naive_utc())
            .date_naive()
    }

    /// Stores `input` as the family's time zone: blank becomes NULL, a Rails friendly name its
    /// IANA identifier, anything unknown is refused.
    pub async fn set_timezone(db: &Db, id: Uuid, input: &str) -> Result<(), TimeZoneError> {
        let input = input.trim();
        let stored = if input.is_empty() {
            None
        } else {
            let iana = MAPPING
                .iter()
                .find(|(friendly, _)| *friendly == input)
                .map_or(input, |(_, iana)| iana);
            lookup_zone(iana).ok_or(TimeZoneError::Invalid)?;
            Some(iana)
        };
        sqlx::query("UPDATE families SET timezone = $1, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2")
            .bind(stored)
            .bind(id)
            .execute(db)
            .await?;
        Ok(())
    }

    /// Whether any member opted in to preview features. Preview access is personal, so this is
    /// only for callers that run without a user; never use it to decide what a page shows.
    pub async fn preview_features_enabled(db: &Db, id: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM users WHERE family_id = $1 \
             AND preferences @> '{\"preview_features_enabled\": true}'::jsonb)",
        )
        .bind(id)
        .fetch_one(db)
        .await
    }

    /// Ids of the families where at least one member opted in to preview features.
    pub async fn with_preview_features(db: &Db) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT DISTINCT family_id FROM users \
             WHERE preferences @> '{\"preview_features_enabled\": true}'::jsonb ORDER BY family_id",
        )
        .fetch_all(db)
        .await
    }

    /// Date of the family's oldest entry of any kind, or `today` when it has none.
    pub async fn oldest_entry_date(db: &Db, id: Uuid, today: NaiveDate) -> sqlx::Result<NaiveDate> {
        let oldest: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT min(e.date) FROM entries e JOIN accounts a ON a.id = e.account_id \
             WHERE a.family_id = $1",
        )
        .bind(id)
        .fetch_one(db)
        .await?;
        Ok(oldest.unwrap_or(today))
    }

    /// Date of the family's oldest transaction or trade; valuations don't count.
    pub async fn earliest_activity_date(db: &Db, id: Uuid) -> sqlx::Result<Option<NaiveDate>> {
        sqlx::query_scalar(
            "SELECT min(e.date) FROM entries e JOIN accounts a ON a.id = e.account_id \
             WHERE a.family_id = $1 AND e.entryable_type IN ('Transaction', 'Trade')",
        )
        .bind(id)
        .fetch_one(db)
        .await
    }
}
