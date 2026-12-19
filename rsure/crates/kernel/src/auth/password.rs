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
    #[error("must include both uppercase and lowercase letters")]
    MissingCase,
    #[error("must include at least one number")]
    MissingNumber,
    #[error("must include at least one special character")]
    MissingSpecial,
    #[error("could not be hashed")]
    Hash,
}

/// `PasswordPolicy::SPECIAL_CHARACTERS`.
const SPECIAL_CHARACTERS: &str = "!@#$%^&*(),.?\":{}|<>";

/// `PasswordPolicy.unmet_requirements`, less the length rules `digest_with_cost` already applies:
/// the complexity rules Sure's `User` checks whenever a new password is assigned, in display order.
pub fn unmet_complexity(password: &str) -> Vec<PasswordError> {
    let mut unmet = Vec::new();
    if !(password.chars().any(|c| c.is_ascii_uppercase())
        && password.chars().any(|c| c.is_ascii_lowercase()))
    {
        unmet.push(PasswordError::MissingCase);
    }
    if !password.chars().any(|c| c.is_ascii_digit()) {
        unmet.push(PasswordError::MissingNumber);
    }
    if !password.chars().any(|c| SPECIAL_CHARACTERS.contains(c)) {
        unmet.push(PasswordError::MissingSpecial);
    }
    unmet
}

/// Refuses a new password the policy rejects, with the first unmet rule.
pub fn check_policy(password: &str) -> Result<(), PasswordError> {
    if password.chars().count() < MIN_LENGTH {
        return Err(PasswordError::TooShort);
    }
    if password.len() > MAX_BYTES {
        return Err(PasswordError::TooLong);
    }
    match unmet_complexity(password).into_iter().next() {
        Some(error) => Err(error),
        None => Ok(()),
    }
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
