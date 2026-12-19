//! Outgoing email over SMTP, configured with the environment variables Sure uses.
//!
//! Mail is optional. Without `SMTP_ADDRESS` and `APP_DOMAIN` nothing is sent and the pages that
//! depend on it (password reset, email confirmation) stay hidden.
//!
//! Messages are queued as a job on the durable jobs table, so a slow or down mail server never
//! holds up a request and failed sends are retried with backoff.

use std::sync::RwLock;
use std::time::Duration;

use anyhow::Context as _;
use lettre::message::{Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::AppState;
use crate::db::Db;
use crate::jobs::{self, Registry};

/// Name of the job that delivers one queued message.
pub const SEND_MAIL_JOB: &str = "send_mail";

const DEFAULT_SENDER: &str = "sender@sure.local";
const DEFAULT_PORT: u16 = 465;
const SMTP_TIMEOUT: Duration = Duration::from_secs(30);

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// How to reach the mail server and who mail comes from.
#[derive(Clone, PartialEq, Eq)]
pub struct MailSettings {
    host: String,
    port: u16,
    credentials: Option<(String, String)>,
    tls: bool,
    skip_tls_verify: bool,
    sender: String,
    sender_name: String,
    base_url: String,
}

impl std::fmt::Debug for MailSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("sender", &self.sender)
            .finish_non_exhaustive()
    }
}

impl MailSettings {
    /// Reads the settings, or `None` when mail is not set up: both `SMTP_ADDRESS` (the server) and
    /// `APP_DOMAIN` (the host links in the message point to) are needed.
    ///
    /// | Variable | Meaning | Default |
    /// |---|---|---|
    /// | `SMTP_ADDRESS`, `SMTP_PORT` | server | port 465 |
    /// | `SMTP_USERNAME`, `SMTP_PASSWORD` | login, used when both are set | none |
    /// | `SMTP_TLS_ENABLED` | `true` connects over TLS, otherwise STARTTLS is used when offered | `false` |
    /// | `SMTP_TLS_SKIP_VERIFY` | `true` accepts any certificate | `false` |
    /// | `EMAIL_SENDER` | from address | `sender@sure.local` |
    /// | `APP_DOMAIN`, `APP_PROTOCOL` | link host and `http`/`https` | `https` |
    /// | `BRAND_NAME`, `PRODUCT_NAME` | sender display name | `FOSS Sure` |
    #[must_use]
    pub fn from_env(env: Env<'_>) -> Option<Self> {
        let set = |name: &str| {
            env(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let host = set("SMTP_ADDRESS")?;
        let domain = set("APP_DOMAIN")?;
        let port = set("SMTP_PORT")
            .and_then(|port| port.parse().ok())
            .unwrap_or(DEFAULT_PORT);
        let credentials = set("SMTP_USERNAME").zip(set("SMTP_PASSWORD"));
        let is_true = |name: &str| set(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let base_url = if domain.contains("://") {
            domain.trim_end_matches('/').to_owned()
        } else {
            let protocol = set("APP_PROTOCOL")
                .map(|p| p.to_lowercase().trim_end_matches("://").to_owned())
                .filter(|p| p == "http" || p == "https")
                .unwrap_or_else(|| "https".to_owned());
            format!("{protocol}://{domain}")
        };
        let brand = set("BRAND_NAME").unwrap_or_else(|| "FOSS".to_owned());
        let product = set("PRODUCT_NAME").unwrap_or_else(|| "Sure".to_owned());
        Some(Self {
            host,
            port,
            credentials,
            tls: is_true("SMTP_TLS_ENABLED"),
            skip_tls_verify: is_true("SMTP_TLS_SKIP_VERIFY"),
            sender: set("EMAIL_SENDER").unwrap_or_else(|| DEFAULT_SENDER.to_owned()),
            sender_name: format!("{brand} {product}"),
            base_url,
        })
    }

    /// An absolute link to `path` on this installation, for use in a message.
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn transport(&self) -> anyhow::Result<AsyncSmtpTransport<Tokio1Executor>> {
        let tls_parameters = || {
            let builder = TlsParameters::builder(self.host.clone());
            builder
                .dangerous_accept_invalid_certs(self.skip_tls_verify)
                .build()
                .context("building TLS parameters")
        };
        let tls = if self.tls {
            Tls::Wrapper(tls_parameters()?)
        } else {
            Tls::Opportunistic(tls_parameters()?)
        };
        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&self.host)
            .port(self.port)
            .tls(tls)
            .timeout(Some(SMTP_TIMEOUT));
        if let Some((user, password)) = &self.credentials {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        }
        Ok(builder.build())
    }

    fn message(&self, email: &Email) -> anyhow::Result<Message> {
        let from = Mailbox::new(
            Some(self.sender_name.clone()),
            self.sender
                .parse()
                .context("EMAIL_SENDER is not an email address")?,
        );
        let to: Mailbox = email
            .to
            .parse()
            .with_context(|| format!("recipient {:?} is not an email address", email.to))?;
        Message::builder()
            .from(from)
            .to(to)
            .subject(&email.subject)
            .multipart(MultiPart::alternative_plain_html(
                email.text.clone(),
                email.html.clone(),
            ))
            .context("building the message")
    }
}

static INSTALLED: RwLock<Option<Option<MailSettings>>> = RwLock::new(None);

/// Uses `settings` (`None` for "mail off") in place of the environment, for the whole process.
/// For tests, which cannot set environment variables.
pub fn install(settings: Option<MailSettings>) {
    *INSTALLED.write().expect("mail settings lock") = Some(settings);
}

/// The mail settings in effect: what [`install`] set, else the process environment.
#[must_use]
pub fn settings() -> Option<MailSettings> {
    if let Some(installed) = INSTALLED.read().expect("mail settings lock").clone() {
        return installed;
    }
    MailSettings::from_env(&|name| std::env::var(name).ok())
}

/// One message, ready to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Email {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

/// Queues `email` for delivery.
///
/// # Errors
/// If the job cannot be written to the database.
pub async fn enqueue(db: &Db, email: &Email) -> sqlx::Result<()> {
    jobs::enqueue(db, SEND_MAIL_JOB, &json!(email)).await?;
    Ok(())
}

/// Sends `email` now.
///
/// # Errors
/// If the address is malformed or the server refuses or cannot be reached.
pub async fn deliver(settings: &MailSettings, email: &Email) -> anyhow::Result<()> {
    let message = settings.message(email)?;
    settings
        .transport()?
        .send(message)
        .await
        .context("sending the message")?;
    Ok(())
}

/// Registers the handler for [`SEND_MAIL_JOB`]. Called once, by the crate that owns sign-in.
pub fn register_jobs(registry: &mut Registry) {
    registry.register(SEND_MAIL_JOB, |_state: AppState, args| async move {
        let email: Email = serde_json::from_value(args).context("reading the queued message")?;
        let settings =
            settings().context("mail is not configured (SMTP_ADDRESS and APP_DOMAIN)")?;
        deliver(&settings, &email).await
    });
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(vars: &[(&str, &str)]) -> Option<MailSettings> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        MailSettings::from_env(&|name| vars.get(name).cloned())
    }

    #[test]
    fn mail_needs_both_a_server_and_a_domain() {
        assert!(settings(&[]).is_none());
        assert!(settings(&[("SMTP_ADDRESS", "smtp.example.com")]).is_none());
        assert!(settings(&[("APP_DOMAIN", "sure.example.com")]).is_none());
        assert!(settings(&[("SMTP_ADDRESS", " "), ("APP_DOMAIN", "sure.example.com")]).is_none());
        assert!(
            settings(&[
                ("SMTP_ADDRESS", "smtp.example.com"),
                ("APP_DOMAIN", "sure.example.com")
            ])
            .is_some()
        );
    }

    #[test]
    fn links_use_https_unless_told_otherwise() {
        let base = [("SMTP_ADDRESS", "smtp.example.com")];
        let url = |extra: &[(&str, &str)]| {
            let vars: Vec<_> = base.iter().chain(extra).copied().collect();
            settings(&vars).expect("configured").url("/x")
        };
        assert_eq!(url(&[("APP_DOMAIN", "sure.test")]), "https://sure.test/x");
        assert_eq!(
            url(&[("APP_DOMAIN", "sure.test"), ("APP_PROTOCOL", "http://")]),
            "http://sure.test/x"
        );
        assert_eq!(
            url(&[("APP_DOMAIN", "sure.test"), ("APP_PROTOCOL", "ftp")]),
            "https://sure.test/x"
        );
        assert_eq!(
            url(&[("APP_DOMAIN", "http://localhost:3000/")]),
            "http://localhost:3000/x"
        );
    }

    #[test]
    fn defaults_follow_sure() {
        let s = settings(&[("SMTP_ADDRESS", "h"), ("APP_DOMAIN", "d")]).expect("configured");
        assert_eq!(s.port, 465);
        assert_eq!(s.sender, "sender@sure.local");
        assert_eq!(s.sender_name, "FOSS Sure");
        assert!(!s.tls && !s.skip_tls_verify && s.credentials.is_none());
    }

    #[test]
    fn credentials_need_both_username_and_password() {
        let base = [("SMTP_ADDRESS", "h"), ("APP_DOMAIN", "d")];
        let with = |extra: &[(&str, &str)]| {
            let vars: Vec<_> = base.iter().chain(extra).copied().collect();
            settings(&vars).expect("configured").credentials
        };
        assert!(with(&[("SMTP_USERNAME", "u")]).is_none());
        assert_eq!(
            with(&[("SMTP_USERNAME", "u"), ("SMTP_PASSWORD", "p")]),
            Some(("u".to_owned(), "p".to_owned()))
        );
    }

    #[test]
    fn a_message_has_plain_and_html_parts() {
        let s = settings(&[
            ("SMTP_ADDRESS", "h"),
            ("APP_DOMAIN", "d"),
            ("EMAIL_SENDER", "me@x.org"),
        ])
        .expect("configured");
        let email = Email {
            to: "you@example.com".into(),
            subject: "Hi".into(),
            text: "plain".into(),
            html: "<p>html</p>".into(),
        };
        let raw = String::from_utf8(s.message(&email).expect("builds").formatted())
            .expect("utf-8 message");
        assert!(raw.contains("To: you@example.com"));
        assert!(raw.contains("me@x.org"));
        assert!(raw.contains("text/plain"));
        assert!(raw.contains("text/html"));
    }

    #[test]
    fn a_bad_recipient_is_an_error() {
        let s = settings(&[("SMTP_ADDRESS", "h"), ("APP_DOMAIN", "d")]).expect("configured");
        let email = Email {
            to: "not an address".into(),
            subject: String::new(),
            text: String::new(),
            html: String::new(),
        };
        assert!(s.message(&email).is_err());
    }
}
