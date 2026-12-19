//! The actions behind the household pages: inviting by email or link, bulk invitations and
//! removing a member. Each is one service function; the handlers stay thin.

use std::future::Future;

use chrono::NaiveDateTime;
use kernel::AppState;
use kernel::mail::{self, Email};
use kernel::models::{Family, Invitation, InvitationError, NewInvitation, Role, User};
use ui::html::escape;
use ui::i18n::{t, t_or, t_with};
use uuid::Uuid;

/// What a single invitation needs to reach its recipient.
fn invite_email(
    invitation: &Invitation,
    family: &Family,
    inviter: &User,
    accept_url: &str,
) -> Email {
    let product = ui::layouts::Layout::new().product_name;
    let moniker = family.moniker.to_lowercase();
    let family_name = family.name.clone().unwrap_or_default();
    let inviter_name = inviter.display_name();
    let greeting = t_with(
        "invitation_mailer.invite_email.greeting",
        &[("product_name", &product)],
    );
    let body_args: [(&str, &dyn std::fmt::Display); 4] = [
        ("inviter", &inviter_name),
        ("family", &family_name),
        ("moniker", &moniker),
        ("product_name", &product),
    ];
    let body = t_with("invitation_mailer.invite_email.body", &body_args);
    let cta = t("invitation_mailer.invite_email.accept_button");
    let expiry = t_with(
        "invitation_mailer.invite_email.expiry_notice",
        &[("days", &kernel::models::INVITATION_EXPIRES_AFTER_DAYS)],
    );
    let subject = t_with(
        "invitation_mailer.invite_email.subject",
        &[("inviter", &inviter_name), ("product_name", &product)],
    );
    let html = format!(
        "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\"></head>\
         <body style=\"background-color:#f8fafc;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;line-height:1.5;margin:0;padding:0;\">\
         <div style=\"background-color:#ffffff;border-radius:8px;margin:20px auto;max-width:600px;padding:32px;text-align:center;\">\
         <h1 style=\"color:#1e293b;font-size:24px;margin-bottom:24px;\">{greeting}</h1>\
         <p style=\"color:#475569;font-size:16px;margin-bottom:16px;\">{body}</p>\
         <p><a href=\"{url}\" style=\"background-color:#3b82f6;border-radius:6px;color:#ffffff;display:inline-block;font-weight:600;margin:16px 0;padding:12px 24px;text-decoration:none;\">{cta}</a></p>\
         <p style=\"color:#64748b;font-size:14px;margin-top:32px;text-align:center;\">{expiry}</p>\
         </div></body></html>",
        greeting = escape(&greeting),
        body = escape(&body),
        url = escape(accept_url),
        cta = escape(&cta),
        expiry = escape(&expiry),
    );
    let text = format!("{greeting}\n\n{body}\n\n{cta}: {accept_url}\n\n{expiry}\n");
    Email {
        to: invitation.email().to_string(),
        subject,
        text,
        html,
    }
}

/// `InvitationMailer.invite_email(invitation).deliver_later`: queues the message. Without mail
/// settings there is nothing to queue and the admin shares the link by hand.
pub async fn deliver_invitation(
    state: &AppState,
    invitation: &Invitation,
    family: &Family,
    inviter: &User,
) -> anyhow::Result<()> {
    let Some(settings) = mail::settings() else {
        return Ok(());
    };
    let url = settings.url(&format!("/invitations/{}/accept", invitation.token()));
    mail::enqueue(&state.db, &invite_email(invitation, family, inviter, &url)).await?;
    Ok(())
}

/// `InvitationsController#create`: saves the invitation and mails it when SMTP is set up. A mail
/// that cannot be queued is logged; the invitation stays and its link can be copied.
pub async fn invite(
    state: &AppState,
    family: &Family,
    inviter: &User,
    email: &str,
    role: &str,
    now: NaiveDateTime,
) -> Result<Invitation, InvitationError> {
    let invitation = Invitation::create(
        &state.db,
        &NewInvitation {
            family_id: family.id,
            inviter_id: inviter.id,
            email,
            role,
        },
        now,
    )
    .await?;
    if kernel::models::invitations_emailable()
        && let Err(error) = deliver_invitation(state, &invitation, family, inviter).await
    {
        tracing::error!(%error, "queueing an invitation email failed");
    }
    Ok(invitation)
}

/// Roles a bulk invitation may grant: admin is left out because granting it to many accounts at
/// once is a privilege-escalation risk.
pub const BULK_INVITE_ROLES: [&str; 2] = ["member", "guest"];

/// One submission may hold this many addresses.
pub const MAX_BULK_INVITES: usize = 50;

/// An oversized raw blob is rejected before it is split: room for the maximum number of maximum
/// length (RFC 5321) addresses plus separators.
pub const MAX_RAW_INPUT_LENGTH: usize = MAX_BULK_INVITES * 320;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkStatus {
    Sent,
    LinkOnly,
    Invalid,
}

impl BulkStatus {
    /// The translation key suffix and `DS::Pill` tone lookup key.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::LinkOnly => "link_only",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkResult {
    pub email: String,
    pub status: BulkStatus,
    pub detail: Option<String>,
}

/// `BulkInvitation`: a batch of addresses turned into invitations one by one, with a per-address
/// report.
#[derive(Debug, Clone)]
pub struct BulkInvitation {
    role: String,
    emails: Vec<String>,
    over_limit: bool,
    results: Vec<BulkResult>,
}

impl BulkInvitation {
    /// Splits the raw text on commas, semicolons and whitespace, lowercases it, drops blanks and
    /// de-duplicates the batch. The cap counts the submitted addresses before de-duplication, so a
    /// long list cannot slip through by collapsing to a few.
    #[must_use]
    pub fn new(role: &str, raw: &str) -> Self {
        let raw_too_long = raw.chars().count() > MAX_RAW_INPUT_LENGTH;
        let parsed: Vec<String> = if raw_too_long {
            Vec::new()
        } else {
            raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
                .map(|email| email.trim().to_lowercase())
                .filter(|email| !email.is_empty())
                .collect()
        };
        let submitted = parsed.len();
        let mut emails: Vec<String> = Vec::new();
        for email in parsed {
            if !emails.contains(&email) {
                emails.push(email);
            }
        }
        Self {
            role: role.to_string(),
            emails,
            over_limit: raw_too_long || submitted > MAX_BULK_INVITES,
            results: Vec::new(),
        }
    }

    #[must_use]
    pub fn over_limit(&self) -> bool {
        self.over_limit
    }

    #[must_use]
    pub fn emails(&self) -> &[String] {
        &self.emails
    }

    #[must_use]
    pub fn results(&self) -> &[BulkResult] {
        &self.results
    }

    fn count(&self, status: BulkStatus) -> usize {
        self.results
            .iter()
            .filter(|result| result.status == status)
            .count()
    }

    #[must_use]
    pub fn sent(&self) -> usize {
        self.count(BulkStatus::Sent)
    }

    #[must_use]
    pub fn link_only(&self) -> usize {
        self.count(BulkStatus::LinkOnly)
    }

    #[must_use]
    pub fn invalid(&self) -> usize {
        self.count(BulkStatus::Invalid)
    }

    /// Creates and mails an invitation for every address.
    pub async fn process(
        &mut self,
        state: &AppState,
        family: &Family,
        inviter: &User,
        now: NaiveDateTime,
    ) {
        let emailable = kernel::models::invitations_emailable();
        self.process_with(state, family, inviter, now, emailable, |invitation| async move {
            deliver_invitation(state, &invitation, family, inviter).await
        })
        .await;
    }

    /// [`process`](Self::process) with the delivery supplied. An address that fails does not
    /// abort the batch: invitations already saved stay, and the failure is reported for its row.
    pub async fn process_with<F, Fut>(
        &mut self,
        state: &AppState,
        family: &Family,
        inviter: &User,
        now: NaiveDateTime,
        emailable: bool,
        deliver: F,
    ) where
        F: Fn(Invitation) -> Fut,
        Fut: Future<Output = anyhow::Result<()>>,
    {
        let mut results = Vec::with_capacity(self.emails.len());
        for email in &self.emails {
            let created = Invitation::create(
                &state.db,
                &NewInvitation {
                    family_id: family.id,
                    inviter_id: inviter.id,
                    email,
                    role: &self.role,
                },
                now,
            )
            .await;
            let invitation = match created {
                Ok(invitation) => invitation,
                Err(InvitationError::Db(error)) => {
                    tracing::error!(%error, "bulk invitation failed to process {email}");
                    results.push(BulkResult {
                        email: email.clone(),
                        status: BulkStatus::Invalid,
                        detail: Some(t("invitations.bulk_create.errors.processing_failed")),
                    });
                    continue;
                }
                Err(error) => {
                    results.push(BulkResult {
                        email: email.clone(),
                        status: BulkStatus::Invalid,
                        detail: Some(error.to_string()),
                    });
                    continue;
                }
            };
            // Without mail nothing is queued, so "sent" would be a lie: the admin has to share
            // the link.
            if !emailable {
                results.push(BulkResult {
                    email: email.clone(),
                    status: BulkStatus::LinkOnly,
                    detail: None,
                });
                continue;
            }
            results.push(match deliver(invitation).await {
                Ok(()) => BulkResult {
                    email: email.clone(),
                    status: BulkStatus::Sent,
                    detail: None,
                },
                Err(error) => {
                    tracing::error!(%error, "bulk invitation failed to enqueue for {email}");
                    BulkResult {
                        email: email.clone(),
                        status: BulkStatus::Invalid,
                        detail: Some(t("invitations.bulk_create.errors.email_not_queued")),
                    }
                }
            });
        }
        self.results = results;
    }

    /// The downloadable report: a summary line, a blank line, then one line per address.
    #[must_use]
    pub fn report_text(&self) -> String {
        let header = t_with(
            "invitations.bulk_create.summary",
            &[
                ("sent", &self.sent()),
                ("link_only", &self.link_only()),
                ("invalid", &self.invalid()),
            ],
        );
        let mut lines = vec![header, String::new()];
        for result in &self.results {
            let label = t(&format!(
                "invitations.bulk_create.status.{}",
                result.status.as_str()
            ));
            let detail = result
                .detail
                .as_deref()
                .filter(|detail| !detail.is_empty())
                .map(|detail| format!(" ({detail})"))
                .unwrap_or_default();
            lines.push(format!("{} - {label}{detail}", result.email));
        }
        lines.join("\n")
    }
}

/// Why a member could not be removed.
#[derive(Debug, PartialEq, Eq)]
pub enum RemoveMemberError {
    /// Not a member of this family.
    NotFound,
    /// The member still owns accounts of another family.
    OwnsOtherFamilyData,
    /// Sure refuses to remove the last active super admin (`ensure_not_last_super_admin_on_destroy`).
    LastSuperAdmin,
}

/// Rows that point at a user and go with them (`dependent: :destroy`), or are detached
/// (`dependent: :nullify`), before the user itself is removed. Tables whose foreign key already
/// cascades or nulls are left to the database.
const DEPENDENT_DELETES: &[(&str, &str)] = &[
    ("sessions", "user_id"),
    ("api_keys", "user_id"),
    ("push_subscriptions", "user_id"),
    ("web_push_subscriptions", "user_id"),
    ("webauthn_credentials", "user_id"),
    ("mobile_devices", "user_id"),
    ("oidc_identities", "user_id"),
    ("invitations", "inviter_id"),
    ("account_shares", "user_id"),
    ("budget_shares", "owner_id"),
    ("budget_shares", "viewer_id"),
    ("impersonation_sessions", "impersonator_id"),
    ("impersonation_sessions", "impersonated_id"),
    ("chats", "user_id"),
    ("financekit_items", "user_id"),
];

/// `Settings::ProfilesController#destroy` for an admin removing another member: the user and what
/// hangs off them go, and so does the invitation that brought them in.
///
/// The last active super admin is protected under a row lock on every active super admin, taken in
/// id order so two removals cannot deadlock. A removal the database refuses (rows of the user's
/// that this list does not know) surfaces as `Ok(false)` and changes nothing.
pub async fn remove_member(
    state: &AppState,
    family_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Result<bool, RemoveMemberError>> {
    let mut tx = state.db.begin().await?;
    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE id = $1 AND family_id = $2")
        .bind(user_id)
        .bind(family_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(user) = user else {
        return Ok(Err(RemoveMemberError::NotFound));
    };
    let owns_elsewhere: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts WHERE owner_id = $1 AND family_id <> $2)",
    )
    .bind(user_id)
    .bind(family_id)
    .fetch_one(&mut *tx)
    .await?;
    if owns_elsewhere {
        return Ok(Err(RemoveMemberError::OwnsOtherFamilyData));
    }
    if user.role == Role::SuperAdmin && user.active {
        let locked: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM users WHERE role = 'super_admin' AND active ORDER BY id FOR UPDATE",
        )
        .fetch_all(&mut *tx)
        .await?;
        if locked.len() <= 1 && locked.contains(&user_id) {
            return Ok(Err(RemoveMemberError::LastSuperAdmin));
        }
    }
    for (table, column) in DEPENDENT_DELETES {
        let statement = format!("DELETE FROM {table} WHERE {column} = $1");
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(user_id)
            .execute(&mut *tx)
            .await
        {
            tracing::warn!(%error, table, "removing a member's rows failed");
            return Ok(Ok(false));
        }
    }
    if let Some(email) = user.email.as_ref() {
        sqlx::query("DELETE FROM invitations WHERE family_id = $1 AND email = ANY($2)")
            .bind(family_id)
            .bind(email.lookup_values())
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE sso_audit_logs SET user_id = NULL WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    match sqlx::query("DELETE FROM users WHERE id = $1 AND family_id = $2")
        .bind(user_id)
        .bind(family_id)
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {
            tx.commit().await?;
            Ok(Ok(true))
        }
        Err(error) => {
            tracing::warn!(%error, "removing a member failed");
            Ok(Ok(false))
        }
    }
}

/// The role as the profile page and the accept page name it, falling back to the humanized role.
#[must_use]
pub fn role_label(role: &str) -> String {
    let fallback = {
        let spaced = role.replace('_', " ");
        let mut chars = spaced.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
            .unwrap_or_default()
    };
    t_or(&format!("users.roles.{role}"), &fallback)
}
