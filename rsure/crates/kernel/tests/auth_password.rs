//! Passwords written and verified the way `has_secure_password` does.

use kernel::auth::password::{self, PasswordError};
use kernel::test_support::USER_PASSWORD;

/// `BCrypt::Password.create(user_password_test, cost: BCrypt::Engine::MIN_COST)` from Sure's fixtures.
const RUBY_DIGEST: &str = "$2a$04$deKu1NIqviMgrl.4NkXcieFkAmLa33RN9Tw/R/Llr22eMd4x/o/RO";

#[test]
fn verifies_a_digest_written_by_rails() {
    assert!(password::verify(USER_PASSWORD, RUBY_DIGEST));
}

#[test]
fn rejects_a_wrong_password_and_a_malformed_digest() {
    assert!(!password::verify("not-the-password", RUBY_DIGEST));
    assert!(!password::verify(USER_PASSWORD, "plaintext"));
}

#[test]
fn digests_in_the_form_bcrypt_ruby_writes() {
    let digest = password::digest_with_cost(USER_PASSWORD, 4).unwrap();

    assert!(digest.starts_with("$2a$04$"));
    assert_eq!(digest.len(), 60);
    assert!(password::verify(USER_PASSWORD, &digest));
}

#[test]
fn default_cost_is_the_one_rails_uses() {
    assert!(
        password::digest("long enough pw")
            .unwrap()
            .starts_with("$2a$12$")
    );
}

#[test]
fn password_must_be_at_least_8_characters() {
    assert_eq!(
        password::digest_with_cost("short", 4),
        Err(PasswordError::TooShort)
    );
}

#[test]
fn password_longer_than_72_bytes_is_refused_not_truncated() {
    assert_eq!(
        password::digest_with_cost(&"a".repeat(73), 4),
        Err(PasswordError::TooLong)
    );
}

// Produced by RSure, then checked with `BCrypt::Password.new(digest) == "maybetestpassword817983172"`
// in the reference container.
const RSURE_DIGEST: &str = "$2a$04$q6SaAiDki7I5jmfRYNyiWeaTz.pYr/VP0/sVg0svBPjKzr/CkHbP2";

#[test]
fn verifies_a_digest_that_rails_accepted() {
    assert!(password::verify(USER_PASSWORD, RSURE_DIGEST));
}

#[test]
fn a_new_password_needs_both_cases_a_number_and_a_special_character() {
    assert_eq!(
        password::unmet_complexity("alllowercase"),
        vec![
            PasswordError::MissingCase,
            PasswordError::MissingNumber,
            PasswordError::MissingSpecial
        ]
    );
    assert_eq!(
        password::unmet_complexity("Mixed1Case"),
        vec![PasswordError::MissingSpecial]
    );
    assert!(password::check_policy("Str0ng-passw0rd!").is_ok());
    assert_eq!(
        password::check_policy("Sh0rt!"),
        Err(PasswordError::TooShort)
    );
}
