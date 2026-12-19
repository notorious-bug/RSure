//! Creating users and checking their passwords: the model side of Sure's registration, login and
//! password reset. The pages are WS-16; `rsure user create` and `reset-password` call these too.

use std::sync::LazyLock;

use chrono::NaiveDateTime;
use uuid::Uuid;

use super::password::{self, PasswordError};
use crate::db::Db;
use crate::encryption::{EncryptedEmail, EncryptedText};
use crate::models::{Role, Session, User, normalize_email};

#[derive(Debug, thiserror::Error)]
pub enum CreateUserError {
    #[error("email can't be blank")]
    BlankEmail,
    #[error("email has already been taken")]
    EmailTaken,
    #[error("password {0}")]
    Password(#[from] PasswordError),
    #[error("no user has that email")]
    NotFound,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

#[derive(Debug, Clone)]
pub struct NewUser<'a> {
    pub email: &'a str,
    pub password: &'a str,
    pub first_name: Option<&'a str>,
    pub last_name: Option<&'a str>,
    /// bcrypt cost; tests lower it as Rails does.
    pub cost: u32,
}

impl<'a> NewUser<'a> {
    pub fn new(email: &'a str, password: &'a str) -> Self {
        Self {
            email,
            password,
            first_name: None,
            last_name: None,
            cost: password::COST,
        }
    }
}

/// Registers a user in a family of their own, as Sure's `RegistrationsController#create` does for
/// a sign-up without an invitation. The first user of an installation is its super admin
/// (`User.role_for_new_family_creator`).
pub async fn create_user(
    db: &Db,
    new: &NewUser<'_>,
    now: NaiveDateTime,
) -> Result<User, CreateUserError> {
    let email = normalize_email(new.email);
    if email.is_empty() {
        return Err(CreateUserError::BlankEmail);
    }
    password::check_policy(new.password)?;
    let digest = password::digest_with_cost(new.password, new.cost)?;

    let mut tx = db.begin().await?;
    let any_user: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *tx)
        .await?;
    let role = if any_user {
        Role::Admin
    } else {
        Role::SuperAdmin
    };
    if User::find_by_email(db, &email).await?.is_some() {
        return Err(CreateUserError::EmailTaken);
    }
    let family_id: Uuid = sqlx::query_scalar(
        "INSERT INTO families (created_at, updated_at) VALUES ($1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let user = sqlx::query_as(
        "INSERT INTO users (family_id, email, password_digest, first_name, last_name, role, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7) RETURNING *",
    )
    .bind(family_id)
    .bind(crate::encryption::EncryptedEmail::new(email))
    .bind(digest)
    .bind(new.first_name.map(EncryptedText::from))
    .bind(new.last_name.map(EncryptedText::from))
    .bind(role)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(user)
}

/// Sets a new password for the user with this email.
pub async fn reset_password(
    db: &Db,
    email: &str,
    new_password: &str,
    cost: u32,
) -> Result<(), CreateUserError> {
    password::check_policy(new_password)?;
    let digest = password::digest_with_cost(new_password, cost)?;
    let user = User::find_by_email(db, email)
        .await?
        .ok_or(CreateUserError::NotFound)?;
    sqlx::query(
        "UPDATE users SET password_digest = $1, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
    )
    .bind(digest)
    .bind(user.id)
    .execute(db)
    .await?;
    Ok(())
}

/// Costs a hash comparison even when there is nothing to compare, so the response time doesn't
/// tell whether an email exists or has a local password.
static DUMMY_DIGEST: LazyLock<String> =
    LazyLock::new(|| password::digest("not a real password").expect("a fixed password hashes"));

/// `User.authenticate_by_email`: the user whose password this is, or none. Emails match whether
/// stored encrypted or as legacy plaintext.
pub async fn authenticate_by_email(
    db: &Db,
    email: &str,
    password: &str,
) -> sqlx::Result<Option<User>> {
    if password.is_empty() {
        return Ok(None);
    }
    let user = User::find_by_email(db, email).await?;
    let digest = user
        .as_ref()
        .and_then(|u| u.password_digest.clone())
        .filter(|d| !d.is_empty());
    let matches = password::verify(password, digest.as_deref().unwrap_or(&DUMMY_DIGEST));
    Ok(user.filter(|_| digest.is_some() && matches))
}

/// Opens a session for the user, unless they are deactivated (`create_session_for` refuses them).
pub async fn sign_in(
    db: &Db,
    user: &User,
    user_agent: Option<&str>,
    ip_address: Option<&str>,
    now: NaiveDateTime,
) -> sqlx::Result<Option<Session>> {
    let active: Option<bool> = sqlx::query_scalar("SELECT active FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_optional(db)
        .await?;
    if active != Some(true) {
        return Ok(None);
    }
    Session::create(db, user.id, user_agent, ip_address, now)
        .await
        .map(Some)
}

/// What [`initiate_email_change`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailChange {
    /// The address was the user's own already; nothing changed.
    Unchanged,
    /// The address was replaced at once.
    Replaced,
    /// The address is pending: it replaces the old one when the link sent to it is opened.
    PendingConfirmation,
}

/// Why an email change was refused.
#[derive(Debug, thiserror::Error)]
pub enum EmailChangeError {
    #[error("email is invalid")]
    Invalid,
    #[error("email has already been taken")]
    Taken,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A plausible address: one `@`, something either side, a dot in the domain, no whitespace.
/// Sure's check is `URI::MailTo::EMAIL_REGEXP`; this accepts the same everyday addresses.
#[must_use]
pub fn plausible_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !email.chars().any(char::is_whitespace)
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

/// `User#initiate_email_change`. With `confirm` the new address is stored as `unconfirmed_email`
/// for the caller to mail a link to; without it the address is replaced straight away.
///
/// # Errors
/// If the address is malformed or belongs to another user, or on a database error.
pub async fn initiate_email_change(
    db: &Db,
    user: &User,
    new_email: &str,
    confirm: bool,
) -> Result<EmailChange, EmailChangeError> {
    let email = normalize_email(new_email);
    if user.email.as_deref() == Some(email.as_str()) {
        return Ok(EmailChange::Unchanged);
    }
    if !plausible_email(&email) {
        return Err(EmailChangeError::Invalid);
    }
    if User::find_by_email(db, &email)
        .await?
        .is_some_and(|other| other.id != user.id)
    {
        return Err(EmailChangeError::Taken);
    }
    let query = if confirm {
        "UPDATE users SET unconfirmed_email = $1, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2"
    } else {
        "UPDATE users SET email = $1, unconfirmed_email = NULL, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2"
    };
    sqlx::query(query)
        .bind(EncryptedEmail::new(email))
        .bind(user.id)
        .execute(db)
        .await?;
    Ok(if confirm {
        EmailChange::PendingConfirmation
    } else {
        EmailChange::Replaced
    })
}

/// Makes the pending address the user's email, as `EmailConfirmationsController#new` does.
/// `false` when there is no pending address, or another user took it meanwhile.
///
/// # Errors
/// On a database error.
pub async fn confirm_email_change(db: &Db, user: &User) -> sqlx::Result<bool> {
    let Some(pending) = user.unconfirmed_email.as_ref() else {
        return Ok(false);
    };
    if User::find_by_email(db, pending)
        .await?
        .is_some_and(|other| other.id != user.id)
    {
        return Ok(false);
    }
    let result = sqlx::query(
        "UPDATE users SET email = unconfirmed_email, unconfirmed_email = NULL, \
         updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1 AND unconfirmed_email IS NOT NULL",
    )
    .bind(user.id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Replaces the user's password after a reset link, signs every session out and records the
/// change in the security audit log (`PasswordResetsController#update`).
///
/// # Errors
/// If the password breaks the policy, or on a database error.
pub async fn complete_password_reset(
    db: &Db,
    user: &User,
    new_password: &str,
    cost: u32,
) -> Result<(), CreateUserError> {
    password::check_policy(new_password)?;
    let digest = password::digest_with_cost(new_password, cost)?;
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE users SET password_digest = $1, sessions_count = 0, \
         updated_at = (now() AT TIME ZONE 'utc') WHERE id = $2",
    )
    .bind(digest)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO security_audit_logs (event_type, user_id, user_email, metadata, created_at, updated_at) \
         VALUES ('password_changed', $1, $2, '{}'::jsonb, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(user.id)
    .bind(user.email.clone())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
