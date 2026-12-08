//! Sure's `Account::HealthStatus`, for manual accounts: the problem with the account's latest sync,
//! shown on its page. Negative positions belong to holdings and come with the investment workstream.

use chrono::{Duration, NaiveDateTime};
use kernel::db::Db;
use ui::ds::alert::Alert;
use ui::html::{Html, escape};
use ui::i18n::t;
use uuid::Uuid;

/// `Sync::VISIBLE_FOR`: a sync still pending or syncing after this long has lost its job.
const VISIBLE_FOR: Duration = Duration::minutes(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
    pub hint: String,
}

/// The issues with the account's own latest sync (a later one that went through clears an earlier
/// problem): it failed, it went stale, or it is still pending past the time a sync is shown for.
pub async fn issues(db: &Db, account_id: Uuid, now: NaiveDateTime) -> sqlx::Result<Vec<Issue>> {
    let latest: Option<(String, NaiveDateTime)> = sqlx::query_as(
        "SELECT status, created_at FROM syncs \
          WHERE syncable_type = 'Account' AND syncable_id = $1 \
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    let Some((status, created_at)) = latest else {
        return Ok(Vec::new());
    };

    let unfinished =
        matches!(status.as_str(), "pending" | "syncing") && created_at <= now - VISIBLE_FOR;
    let problem = match status.as_str() {
        "failed" => Some((
            Severity::Error,
            "accounts.health_status.sync_failed.message",
        )),
        "stale" => Some((
            Severity::Warning,
            "accounts.health_status.sync_stale.message",
        )),
        _ if unfinished => Some((
            Severity::Warning,
            "accounts.health_status.sync_stale.message",
        )),
        _ => None,
    };
    Ok(problem
        .map(|(severity, key)| Issue {
            severity,
            message: t(key),
            hint: t("accounts.health_status.sync_hint"),
        })
        .into_iter()
        .collect())
}

/// Sure's `Account#syncing?`: a sync of the account is pending or running and has not lost its job.
pub async fn syncing(db: &Db, account_id: Uuid, now: NaiveDateTime) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM syncs \
          WHERE syncable_type = 'Account' AND syncable_id = $1 \
            AND status IN ('pending', 'syncing') AND created_at > $2)",
    )
    .bind(account_id)
    .bind(now - VISIBLE_FOR)
    .fetch_one(db)
    .await
}

/// `UI::Account::HealthStatus`: each issue as a design-system alert with its hint, under the
/// `data-testid` wrapper. A healthy account renders nothing.
pub fn render(issues: &[Issue]) -> Html {
    if issues.is_empty() {
        return Html::default();
    }
    let alerts: String = issues
        .iter()
        .map(|issue| {
            let variant = match issue.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            let hint = Html::raw(format!(
                "<p class=\"text-secondary\">{}</p>",
                escape(&issue.hint)
            ));
            Alert::new()
                .title(&issue.message)
                .variant(variant)
                .content(hint)
                .render()
                .0
        })
        .collect();
    Html(format!(
        "<div class=\"px-3 space-y-2\" data-testid=\"account-health-status\">{alerts}</div>"
    ))
}
