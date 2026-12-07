//! Rails ActiveRecord encryption compatibility. Every expected value was produced by Rails 8.1.4.1
//! (`ActiveRecord::Encryption::EncryptedAttributeType#serialize`) in the reference container, with
//! the keys derived from `SECRET_KEY_BASE` below the way `lib/active_record_encryption_config.rb` does.

use kernel::encryption::{Encryption, Mode};

const SECRET_KEY_BASE: &str = "test-secret-key-base-for-rsure-0123456789";

const RUBY_DET_EMAIL: &str = r#"{"p":"DiUoU7etiP5/vaA422oOHXo=","h":{"iv":"bnCaMcxvbz9L/z0F","at":"IVgVzxflzTSvsa3EQzjqSw=="}}"#;
const RUBY_RAND_SHORT: &str =
    r#"{"p":"3ZMAjhdsSg==","h":{"iv":"PXBXmq5IRShtNZkz","at":"f4VhDJkfHX7QPO60bMeTMQ=="}}"#;
const RUBY_RAND_LONG: &str = r#"{"p":"8+zYi9GG4JZDFSsJk+0iBq43Ml/wmyrxaPNVeEH9gkq071k4ilJAJfQe7uXv79nt/jw0RkPXSVDPcDzEP/NS+klzeAiEaJmnowGfVJNj0QdockgbBwKA5JhTo6iPQh5kS4YmP3hycxvwWmSIF/c=","h":{"iv":"NY5L8c8vx2CkvmFw","at":"c+DCu6KYK/jzvvxkoH8wcQ==","c":true}}"#;
const LONG_PLAIN: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0 Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0 ";

fn encryption() -> Encryption {
    Encryption::from_secret_key_base(SECRET_KEY_BASE)
}

#[test]
fn derives_the_same_keys_from_secret_key_base_as_rails() {
    let keys = Encryption::derived_keys(SECRET_KEY_BASE);

    assert_eq!(
        keys.primary_key,
        "fac05ccc69414bd5349ada8cfc87ab5962bbee211dae9ed38a2f8151450324e4"
    );
    assert_eq!(
        keys.deterministic_key,
        "76bde58506dcfff5078a0d589342288b878bf34f5ae78b797480de3ae6f91736"
    );
    assert_eq!(
        keys.key_derivation_salt,
        "42a21d7abdbc0991ab6e4aa45f0f5ee20f477d3d8f9e943ca16492aaf0154b37"
    );
}

#[test]
fn decrypts_a_deterministic_value_encrypted_by_rails() {
    assert_eq!(
        encryption()
            .decrypt(RUBY_DET_EMAIL, Mode::Deterministic)
            .unwrap(),
        "alice@example.com"
    );
}

#[test]
fn deterministic_encryption_produces_exactly_the_bytes_rails_does() {
    assert_eq!(
        encryption().encrypt("alice@example.com", Mode::Deterministic),
        RUBY_DET_EMAIL
    );
}

#[test]
fn decrypts_random_values_encrypted_by_rails_including_compressed_ones() {
    let encryption = encryption();

    assert_eq!(
        encryption.decrypt(RUBY_RAND_SHORT, Mode::Random).unwrap(),
        "Jürgen"
    );
    assert_eq!(
        encryption.decrypt(RUBY_RAND_LONG, Mode::Random).unwrap(),
        LONG_PLAIN
    );
}

#[test]
fn random_encryption_round_trips_and_differs_each_time() {
    let encryption = encryption();

    let first = encryption.encrypt(LONG_PLAIN, Mode::Random);
    let second = encryption.encrypt(LONG_PLAIN, Mode::Random);

    assert_ne!(first, second);
    assert!(first.contains(r#""c":true"#), "long values are compressed");
    assert_eq!(
        encryption.decrypt(&first, Mode::Random).unwrap(),
        LONG_PLAIN
    );
    assert_eq!(
        encryption
            .decrypt(&encryption.encrypt("Jürgen", Mode::Random), Mode::Random)
            .unwrap(),
        "Jürgen"
    );
}

// Produced by RSure, then decrypted by Rails 8.1.4.1 in the reference container to the same text.
const RSURE_RAND_LONG: &str = r#"{"p":"J2GfsQjrkwSlZmS0rRLueXcrbctjCQsaAykbyj4ux6pzXZ/vfdDPdNQbgtioG4mvPONG0uZ3Iwm9cR3qvgCYdjh3CnNOqiKO0NvJ5AaW8wRXo0Khsg3NddgpNNABlh5gIq51MPvy3JFkrblivNoE/XQr++zC/or1JQ==","h":{"iv":"HGUy5W/7Z4JcQGMR","at":"7+FjLfc6TlsGO/UPRzFX7g==","c":true}}"#;

#[test]
fn decrypts_a_value_that_rails_confirmed_reading() {
    assert_eq!(
        encryption().decrypt(RSURE_RAND_LONG, Mode::Random).unwrap(),
        LONG_PLAIN
    );
}

#[test]
fn deterministic_and_random_keys_are_not_interchangeable() {
    assert!(encryption().decrypt(RUBY_DET_EMAIL, Mode::Random).is_err());
}

#[test]
fn a_different_secret_key_base_cannot_decrypt() {
    let other = Encryption::from_secret_key_base("another-secret");

    assert!(other.decrypt(RUBY_DET_EMAIL, Mode::Deterministic).is_err());
}

#[test]
fn explicit_keys_are_used_as_given() {
    let keys = Encryption::derived_keys(SECRET_KEY_BASE);
    let explicit = Encryption::from_keys(
        &keys.primary_key,
        &keys.deterministic_key,
        &keys.key_derivation_salt,
    );

    assert_eq!(
        explicit.encrypt("alice@example.com", Mode::Deterministic),
        RUBY_DET_EMAIL
    );
}

#[test]
fn read_returns_legacy_plaintext_as_is() {
    let encryption = encryption();

    assert_eq!(
        encryption.read("alice@example.com", Mode::Deterministic),
        "alice@example.com"
    );
    assert_eq!(
        encryption.read(RUBY_DET_EMAIL, Mode::Deterministic),
        "alice@example.com"
    );
}

#[test]
fn is_encrypted_tells_envelopes_from_plaintext() {
    assert!(Encryption::is_encrypted(RUBY_DET_EMAIL));
    assert!(!Encryption::is_encrypted("alice@example.com"));
    assert!(!Encryption::is_encrypted(r#"{"name":"x"}"#));
}
