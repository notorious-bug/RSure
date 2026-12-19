//! Signed, expiring tokens for links sent by email (Sure's `generates_token_for`).
//!
//! A token names one user and one purpose and carries a fingerprint of the state it was issued
//! for. The caller compares the fingerprint with the current state when the token is used, so a
//! password reset link stops working once the password changes and an email confirmation link
//! once the pending address changes.
//!
//! Tokens are RSure's own format and are not readable by Sure; they live minutes to a day.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, NaiveDateTime};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

/// What a token may be used for. A token for one purpose is rejected for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    PasswordReset,
    EmailConfirmation,
}

impl Purpose {
    const fn name(self) -> &'static str {
        match self {
            Self::PasswordReset => "password_reset",
            Self::EmailConfirmation => "email_confirmation",
        }
    }

    /// Sure's lifetimes: 15 minutes for a reset, one day for a confirmation.
    pub const fn lifetime(self) -> Duration {
        match self {
            Self::PasswordReset => Duration::minutes(15),
            Self::EmailConfirmation => Duration::days(1),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Claims {
    /// Purpose name.
    p: String,
    /// User id.
    u: Uuid,
    /// Fingerprint of the state the token was issued for.
    f: String,
    /// Expiry, seconds since the Unix epoch (UTC).
    e: i64,
}

/// A token that checked out: the user it was issued to and the fingerprint it carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub user_id: Uuid,
    fingerprint: String,
}

impl Verified {
    /// Whether the token was issued for this state, compared in constant time.
    #[must_use]
    pub fn matches(&self, fingerprint: &str) -> bool {
        constant_time_eq(self.fingerprint.as_bytes(), fingerprint.as_bytes())
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn mac(secret_key_base: &str) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret_key_base.as_bytes())
        .expect("any key length");
    mac.update(b"rsure-email-token-v1");
    mac
}

fn signature(secret_key_base: &str, payload: &str) -> Vec<u8> {
    let mut mac = mac(secret_key_base);
    mac.update(payload.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// A token for `user_id`, valid for the purpose's lifetime from `now`.
#[must_use]
pub fn generate(
    secret_key_base: &str,
    purpose: Purpose,
    user_id: Uuid,
    fingerprint: &str,
    now: NaiveDateTime,
) -> String {
    let claims = Claims {
        p: purpose.name().to_owned(),
        u: user_id,
        f: fingerprint.to_owned(),
        e: (now + purpose.lifetime()).and_utc().timestamp(),
    };
    let json = serde_json::to_vec(&claims).expect("claims serialize");
    let payload = URL_SAFE_NO_PAD.encode(json);
    let signature = URL_SAFE_NO_PAD.encode(signature(secret_key_base, &payload));
    format!("{payload}.{signature}")
}

/// The user and fingerprint of a token that is genuine, for this purpose and not expired;
/// `None` for anything else, whatever the reason.
#[must_use]
pub fn verify(
    secret_key_base: &str,
    purpose: Purpose,
    token: &str,
    now: NaiveDateTime,
) -> Option<Verified> {
    let (payload, signature_text) = token.split_once('.')?;
    let given = URL_SAFE_NO_PAD.decode(signature_text).ok()?;
    let mut check = mac(secret_key_base);
    check.update(payload.as_bytes());
    check.verify_slice(&given).ok()?;
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    (claims.p == purpose.name() && claims.e > now.and_utc().timestamp()).then_some(Verified {
        user_id: claims.u,
        fingerprint: claims.f,
    })
}

/// What a password reset token is bound to: the last 10 characters of the bcrypt salt, as in
/// Sure (`password_salt.last(10)`). A new password has a new salt, which ends the link's life.
#[must_use]
pub fn password_fingerprint(password_digest: &str) -> String {
    let salt: String = password_digest.chars().take(29).collect();
    let skip = salt.chars().count().saturating_sub(10);
    salt.chars().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    const SECRET: &str = "secret";

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 1, 1)
            .and_then(|date| date.and_hms_opt(12, 0, 0))
            .expect("valid date")
    }

    #[test]
    fn a_fresh_token_verifies_and_carries_its_fingerprint() {
        let user = Uuid::new_v4();
        let token = generate(SECRET, Purpose::PasswordReset, user, "abc", now());
        let verified = verify(SECRET, Purpose::PasswordReset, &token, now()).expect("valid");
        assert_eq!(verified.user_id, user);
        assert!(verified.matches("abc"));
        assert!(!verified.matches("abd"));
    }

    #[test]
    fn a_reset_token_expires_after_fifteen_minutes() {
        let token = generate(SECRET, Purpose::PasswordReset, Uuid::new_v4(), "", now());
        let almost = now() + Duration::minutes(14);
        let late = now() + Duration::minutes(16);
        assert!(verify(SECRET, Purpose::PasswordReset, &token, almost).is_some());
        assert!(verify(SECRET, Purpose::PasswordReset, &token, late).is_none());
    }

    #[test]
    fn a_confirmation_token_lasts_a_day() {
        let token = generate(
            SECRET,
            Purpose::EmailConfirmation,
            Uuid::new_v4(),
            "",
            now(),
        );
        assert!(
            verify(
                SECRET,
                Purpose::EmailConfirmation,
                &token,
                now() + Duration::hours(23)
            )
            .is_some()
        );
        assert!(
            verify(
                SECRET,
                Purpose::EmailConfirmation,
                &token,
                now() + Duration::hours(25)
            )
            .is_none()
        );
    }

    #[test]
    fn a_token_is_rejected_for_another_purpose_or_secret() {
        let token = generate(SECRET, Purpose::PasswordReset, Uuid::new_v4(), "", now());
        assert!(verify(SECRET, Purpose::EmailConfirmation, &token, now()).is_none());
        assert!(verify("other", Purpose::PasswordReset, &token, now()).is_none());
    }

    #[test]
    fn a_tampered_or_malformed_token_is_rejected() {
        let token = generate(SECRET, Purpose::PasswordReset, Uuid::new_v4(), "", now());
        let (payload, signature) = token.split_once('.').expect("two parts");
        let forged = format!("{payload}x.{signature}");
        assert!(verify(SECRET, Purpose::PasswordReset, &forged, now()).is_none());
        for junk in ["", ".", "a.b", "no-dot"] {
            assert!(verify(SECRET, Purpose::PasswordReset, junk, now()).is_none());
        }
    }

    #[test]
    fn the_password_fingerprint_is_the_end_of_the_bcrypt_salt() {
        let digest = "$2a$12$abcdefghijklmnopqrstuuHASHHASHHASHHASHHASHHASHHASHHAS";
        assert_eq!(password_fingerprint(digest), "mnopqrstuu");
    }
}
