//! `invitations`: Sure's `Invitation` model. An admin invites an email address to the family with a
//! role; the person signs up through the invitation link and joins that family.
//!
//! Emails and tokens are stored encrypted (deterministically) when encryption is configured, so
//! every lookup goes through [`EncryptedEmail::lookup_values`]. Tokens are lowercase hex, which the
//! downcasing column type leaves unchanged.
//!
//! "Now" is an argument: the callers pass the time they want pending-ness judged at.

use chrono::{Duration, NaiveDateTime};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db::Db;
use crate::encryption::EncryptedEmail;
use crate::models::normalize_email;

/// The roles an invitation can grant (`validates :role, inclusion`).
pub const INVITATION_ROLES: [&str; 3] = ["admin", "member", "guest"];

/// How long an invitation stays pending (`set_expiration`).
pub const EXPIRES_AFTER_DAYS: i64 = 3;

/// `concat!` takes literals only, which keeps the column list out of runtime-built SQL.
macro_rules! columns {
    () => {
        "id, accepted_at, created_at, email, expires_at, family_id, inviter_id, role, token, updated_at"
    };
}

/// Row of `invitations`, without the unused `token_digest`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Invitation {
    pub id: Uuid,
    pub accepted_at: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
    pub email: Option<EncryptedEmail>,
    pub expires_at: Option<NaiveDateTime>,
    pub family_id: Uuid,
    pub inviter_id: Uuid,
    pub role: Option<String>,
    pub token: Option<EncryptedEmail>,
    pub updated_at: NaiveDateTime,
}

/// Why an invitation could not be created; the messages are Sure's `errors.full_messages`.
#[derive(Debug, thiserror::Error)]
pub enum InvitationError {
    #[error("Email can't be blank")]
    BlankEmail,
    #[error("Email is invalid")]
    InvalidEmail,
    #[error("Role is not included in the list")]
    InvalidRole,
    #[error("Email has already been invited to this family")]
    AlreadyInvitedToFamily,
    #[error("Email already has a pending invitation from another family")]
    PendingInOtherFamily,
    /// `errors.add(:email, :own_email)`: the inviter already has an account, and an invitation
    /// never moves one.
    #[error("Email can't be the inviter's own email")]
    OwnEmail,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// What `Invitation.create` is given.
#[derive(Debug, Clone)]
pub struct NewInvitation<'a> {
    pub family_id: Uuid,
    pub inviter_id: Uuid,
    pub email: &'a str,
    pub role: &'a str,
}

/// `URI::MailTo::EMAIL_REGEXP`.
#[must_use]
pub fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let label_ok = |label: &str| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
            && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
    };
    !local.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c))
        && domain.split('.').all(label_ok)
}

/// `Invitation.emailable?(self_hosted: true)`: invitations are emailed only when SMTP is fully
/// configured; otherwise the admin shares the invitation link by hand.
#[must_use]
pub fn emailable() -> bool {
    crate::mail::settings().is_some()
}

fn random_hex<const N: usize>() -> String {
    rand::random::<[u8; N]>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A token no invitation has yet (`generate_token`).
async fn unused_token(conn: &mut PgConnection) -> sqlx::Result<String> {
    loop {
        let token = random_hex::<32>();
        let taken: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM invitations WHERE token = ANY($1))")
                .bind(EncryptedEmail::new(token.clone()).lookup_values())
                .fetch_one(&mut *conn)
                .await?;
        if !taken {
            return Ok(token);
        }
    }
}

impl Invitation {
    #[must_use]
    pub fn email(&self) -> &str {
        self.email.as_deref().unwrap_or_default()
    }

    #[must_use]
    pub fn token(&self) -> &str {
        self.token.as_deref().unwrap_or_default()
    }

    #[must_use]
    pub fn role(&self) -> &str {
        self.role.as_deref().unwrap_or_default()
    }

    /// `pending?`: not accepted and not yet expired.
    #[must_use]
    pub fn pending(&self, now: NaiveDateTime) -> bool {
        self.accepted_at.is_none() && self.expires_at.is_some_and(|expires| expires > now)
    }

    /// `Invitation.find_by(token:)`, whatever its state.
    pub async fn find_by_token(db: &Db, token: &str) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM invitations WHERE token = ANY($1) LIMIT 1"
        ))
        .bind(EncryptedEmail::new(token).lookup_values())
        .fetch_optional(db)
        .await
    }

    /// `Invitation.pending.find_by(token:)`.
    pub async fn find_pending_by_token(
        db: &Db,
        token: &str,
        now: NaiveDateTime,
    ) -> sqlx::Result<Option<Self>> {
        Ok(Self::find_by_token(db, token)
            .await?
            .filter(|invitation| invitation.pending(now)))
    }

    /// `family.invitations.find(id)`.
    pub async fn find(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM invitations WHERE id = $1 AND family_id = $2"
        ))
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
    }

    /// `family.invitations.pending`, oldest first.
    pub async fn pending_for_family(
        db: &Db,
        family_id: Uuid,
        now: NaiveDateTime,
    ) -> sqlx::Result<Vec<Self>> {
        sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM invitations WHERE family_id = $1 AND accepted_at IS NULL AND expires_at > $2 \
             ORDER BY created_at, id"
        ))
        .bind(family_id)
        .bind(now)
        .fetch_all(db)
        .await
    }

    /// `Invitation.create` with Sure's validations and callbacks, in one transaction: the guards
    /// run first, then `remove_expired_duplicates_in_family` frees the partial unique index for a
    /// re-invite, then the row is written with a fresh token and the three-day expiry.
    pub async fn create(
        db: &Db,
        new: &NewInvitation<'_>,
        now: NaiveDateTime,
    ) -> Result<Self, InvitationError> {
        let email = normalize_email(new.email);
        if email.is_empty() {
            return Err(InvitationError::BlankEmail);
        }
        if !valid_email(&email) {
            return Err(InvitationError::InvalidEmail);
        }
        if !INVITATION_ROLES.contains(&new.role) {
            return Err(InvitationError::InvalidRole);
        }
        let email = EncryptedEmail::new(email);
        let lookup = email.lookup_values();

        let mut tx = db.begin().await?;
        let inviter_email: Option<EncryptedEmail> =
            sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
                .bind(new.inviter_id)
                .fetch_optional(&mut *tx)
                .await?
                .flatten();
        if inviter_email.is_some_and(|inviter| inviter.trim().to_lowercase() == email.as_str()) {
            return Err(InvitationError::OwnEmail);
        }
        let pending_in_family: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM invitations WHERE family_id = $1 AND accepted_at IS NULL \
             AND expires_at > $2 AND email = ANY($3))",
        )
        .bind(new.family_id)
        .bind(now)
        .bind(&lookup)
        .fetch_one(&mut *tx)
        .await?;
        if pending_in_family {
            return Err(InvitationError::AlreadyInvitedToFamily);
        }
        let pending_elsewhere: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM invitations WHERE family_id <> $1 AND accepted_at IS NULL \
             AND expires_at > $2 AND email = ANY($3))",
        )
        .bind(new.family_id)
        .bind(now)
        .bind(&lookup)
        .fetch_one(&mut *tx)
        .await?;
        if pending_elsewhere {
            return Err(InvitationError::PendingInOtherFamily);
        }
        sqlx::query(
            "DELETE FROM invitations WHERE family_id = $1 AND accepted_at IS NULL \
             AND expires_at <= $2 AND email = ANY($3)",
        )
        .bind(new.family_id)
        .bind(now)
        .bind(&lookup)
        .execute(&mut *tx)
        .await?;

        let token = unused_token(&mut tx).await?;
        let inserted = sqlx::query_as(concat!(
            "INSERT INTO invitations (email, token, role, family_id, inviter_id, expires_at, \
             created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7) RETURNING ",
            columns!()
        ))
        .bind(&email)
        .bind(EncryptedEmail::new(token))
        .bind(new.role)
        .bind(new.family_id)
        .bind(new.inviter_id)
        .bind(now + Duration::days(EXPIRES_AFTER_DAYS))
        .bind(now)
        .fetch_one(&mut *tx)
        .await;
        match inserted {
            Ok(invitation) => {
                tx.commit().await?;
                Ok(invitation)
            }
            // A concurrent double submit slipping between the guard and the INSERT.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                Err(InvitationError::AlreadyInvitedToFamily)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `family.invitations.find(id).destroy`; whether a row was removed.
    pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<bool> {
        let removed = sqlx::query("DELETE FROM invitations WHERE id = $1 AND family_id = $2")
            .bind(id)
            .bind(family_id)
            .execute(db)
            .await?;
        Ok(removed.rows_affected() > 0)
    }

    /// `update!(accepted_at: Time.current)`, inside the caller's signup transaction.
    pub async fn mark_accepted(
        conn: &mut PgConnection,
        id: Uuid,
        now: NaiveDateTime,
    ) -> sqlx::Result<()> {
        sqlx::query("UPDATE invitations SET accepted_at = $2, updated_at = $2 WHERE id = $1")
            .bind(id)
            .bind(now)
            .execute(conn)
            .await?;
        Ok(())
    }
}
