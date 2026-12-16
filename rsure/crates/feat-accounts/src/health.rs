//! Sure's `Account::HealthStatus`, shown on the account's page: the problem with the account's latest
//! sync, and for an investment account the securities whose calculated position went below zero.

use std::fmt::Display;

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::ds::link::Link;
use ui::helpers::{format_date, format_quantity};
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};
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
    /// The lines the alert lists under its title, already formatted for the family (one per
    /// negative position).
    pub details: Vec<String>,
    pub hint: String,
    pub link: Option<IssueLink>,
}

/// Sure's `link: { text:, href: }` on an issue: a link the alert ends with, opened in the whole page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueLink {
    pub text: String,
    pub href: String,
}

/// Sure's `Account::NegativePosition`: a standard security whose calculated position dropped below
/// zero on some day, with the first such day and the lowest quantity reached.
#[derive(Debug, Clone, PartialEq)]
pub struct NegativePosition {
    pub security_id: Uuid,
    pub security_name: Option<String>,
    pub ticker: String,
    pub first_date: NaiveDate,
    pub lowest_qty: Decimal,
}

impl NegativePosition {
    /// `UI::Account::HealthStatus#detail_text`: the name (the ticker when it has none), the ticker,
    /// the first date and the lowest quantity, in the family's date format.
    fn detail_text(&self, family_date_format: Option<&str>) -> String {
        let name = self
            .security_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.ticker);
        let date = format_date(self.first_date, "default", family_date_format);
        let qty = format_quantity(self.lowest_qty, true);
        let args: [(&str, &dyn Display); 4] = [
            ("name", &name),
            ("ticker", &self.ticker),
            ("date", &date),
            ("qty", &qty),
        ];
        t_with("accounts.health_status.negative_positions.detail", &args)
    }
}

/// The issues with the account's own latest sync (a later one that went through clears an earlier
/// problem) and its negative positions.
pub async fn issues(db: &Db, account_id: Uuid, now: NaiveDateTime) -> sqlx::Result<Vec<Issue>> {
    let mut issues: Vec<Issue> = sync_issue(db, account_id, now).await?.into_iter().collect();
    if let Some(issue) = negative_positions_issue(db, account_id).await? {
        issues.push(issue);
    }
    Ok(issues)
}

/// The account's latest sync: it failed, it went stale, or it is still pending past the time a sync
/// is shown for.
async fn sync_issue(db: &Db, account_id: Uuid, now: NaiveDateTime) -> sqlx::Result<Option<Issue>> {
    let latest: Option<(String, NaiveDateTime)> = sqlx::query_as(
        "SELECT status, created_at FROM syncs \
          WHERE syncable_type = 'Account' AND syncable_id = $1 \
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    let Some((status, created_at)) = latest else {
        return Ok(None);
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
    Ok(problem.map(|(severity, key)| Issue {
        severity,
        message: t(key),
        details: Vec::new(),
        hint: t("accounts.health_status.sync_hint"),
        link: None,
    }))
}

/// Sure's `Account#negative_positions`: the standard securities whose holdings went below zero on
/// some day, from the calculated holdings (not a provider's), ordered by first date, ticker and id.
/// Only investment and crypto accounts hold positions, and a linked account is left out entirely:
/// its provider's holdings are the truth, so a negative quantity there is a short position.
async fn negative_positions(db: &Db, account_id: Uuid) -> sqlx::Result<Vec<NegativePosition>> {
    let rows: Vec<(Uuid, Option<String>, String, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT s.id, s.name, s.ticker, MIN(h.date), MIN(h.qty) \
           FROM holdings h \
           JOIN securities s ON s.id = h.security_id \
          WHERE h.account_id = $1 AND h.account_provider_id IS NULL \
            AND h.qty < 0 AND s.kind = 'standard' \
            AND EXISTS (SELECT 1 FROM accounts a \
                         WHERE a.id = $1 AND a.accountable_type IN ('Investment', 'Crypto') \
                           AND NOT EXISTS (SELECT 1 FROM account_providers ap \
                                            WHERE ap.account_id = a.id)) \
          GROUP BY s.id, s.name, s.ticker",
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;

    let mut positions: Vec<NegativePosition> = rows
        .into_iter()
        .map(
            |(security_id, security_name, ticker, first_date, lowest_qty)| NegativePosition {
                security_id,
                security_name,
                ticker,
                first_date,
                lowest_qty,
            },
        )
        .collect();
    positions.sort_by(|a, b| {
        (a.first_date, &a.ticker, a.security_id).cmp(&(b.first_date, &b.ticker, b.security_id))
    });
    Ok(positions)
}

/// Sure's `Account::HealthStatus#negative_positions_issue`: a warning that lists each position and
/// links to the account's holdings tab.
async fn negative_positions_issue(db: &Db, account_id: Uuid) -> sqlx::Result<Option<Issue>> {
    let positions = negative_positions(db, account_id).await?;
    if positions.is_empty() {
        return Ok(None);
    }
    let date_format: Option<Option<String>> = sqlx::query_scalar(
        "SELECT f.date_format FROM accounts a JOIN families f ON f.id = a.family_id \
          WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    let date_format = date_format.flatten();

    Ok(Some(Issue {
        severity: Severity::Warning,
        message: t("accounts.health_status.negative_positions.message"),
        details: positions
            .iter()
            .map(|position| position.detail_text(date_format.as_deref()))
            .collect(),
        hint: t("accounts.health_status.negative_positions.hint"),
        link: Some(IssueLink {
            text: t("accounts.health_status.negative_positions.link"),
            href: format!("/accounts/{account_id}?tab=holdings"),
        }),
    }))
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

/// `UI::Account::HealthStatus`: each issue as a design-system alert with its details, its hint and
/// its link, under the `data-testid` wrapper. A healthy account renders nothing.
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
            let mut content = String::new();
            for detail in &issue.details {
                content.push_str(&format!(
                    "<p class=\"privacy-sensitive\">{}</p>",
                    escape(detail)
                ));
            }
            content.push_str(&format!(
                "<p class=\"text-secondary\">{}</p>",
                escape(&issue.hint)
            ));
            if let Some(link) = &issue.link {
                let link = Link::new()
                    .text(&link.text)
                    .href(&link.href)
                    .variant("default")
                    .frame("_top")
                    .render();
                content.push_str(&format!("<p>{}</p>", link.0));
            }
            Alert::new()
                .title(&issue.message)
                .variant(variant)
                .content(Html::raw(content))
                .render()
                .0
        })
        .collect();
    Html(format!(
        "<div class=\"px-3 space-y-2\" data-testid=\"account-health-status\">{alerts}</div>"
    ))
}
