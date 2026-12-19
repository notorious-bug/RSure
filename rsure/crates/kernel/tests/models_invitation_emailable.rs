//! The self-hosted `emailable?` tests of `test/models/invitation_test.rb`. They change the
//! process-wide mail settings, so they run one after the other.

use std::sync::Mutex;

use kernel::mail::{self, MailSettings};
use kernel::models::invitations_emailable;

static MAIL: Mutex<()> = Mutex::new(());

fn configured() -> MailSettings {
    let env = |name: &str| match name {
        "SMTP_ADDRESS" => Some("smtp.example.com".to_string()),
        "APP_DOMAIN" => Some("sure.example.com".to_string()),
        _ => None,
    };
    MailSettings::from_env(&env).unwrap()
}

#[test]
fn emailable_is_true_when_self_hosted_with_smtp_configured() {
    let _guard = MAIL.lock().unwrap();
    mail::install(Some(configured()));

    assert!(invitations_emailable());
}

#[test]
fn emailable_is_false_when_self_hosted_without_fully_configured_smtp() {
    let _guard = MAIL.lock().unwrap();
    mail::install(None);

    assert!(!invitations_emailable());
}
