//! Passwords as `has_secure_password` stores them: bcrypt digests, readable by both apps.

/// `BCrypt::Engine::DEFAULT_COST`, which Rails uses outside tests.
pub const COST: u32 = 12;
/// `validates :password, length: { minimum: 8 }` on Sure's `User`.
pub const MIN_LENGTH: usize = 8;
/// bcrypt ignores everything past this many bytes; Rails refuses such passwords.
pub const MAX_BYTES: usize = 72;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PasswordError {
    #[error("is too short (minimum is {MIN_LENGTH} characters)")]
    TooShort,
    #[error("is too long (maximum is {MAX_BYTES} bytes)")]
    TooLong,
    #[error("could not be hashed")]
    Hash,
}

pub fn digest(password: &str) -> Result<String, PasswordError> {
    digest_with_cost(password, COST)
}

/// A digest in bcrypt-ruby's `$2a$` form. Tests use a low cost, as Rails does.
pub fn digest_with_cost(password: &str, cost: u32) -> Result<String, PasswordError> {
    if password.chars().count() < MIN_LENGTH {
        return Err(PasswordError::TooShort);
    }
    if password.len() > MAX_BYTES {
        return Err(PasswordError::TooLong);
    }
    bcrypt::non_truncating_hash_with_result(password, cost)
        .map(|parts| parts.format_for_version(bcrypt::Version::TwoA))
        .map_err(|_| PasswordError::Hash)
}

pub fn verify(password: &str, digest: &str) -> bool {
    bcrypt::non_truncating_verify(password, digest).unwrap_or(false)
}
