//! Rails-encrypted columns of the provider tables: `ibkr_items.query_id` (deterministic),
//! `ibkr_items.token` (random) and the jsonb raw payloads of `ibkr_items` and `ibkr_accounts`.
//!
//! Each text type encrypts on bind and decrypts on decode through the process-wide configuration
//! [`kernel::encryption::install`]ed at start-up. With no configuration the text is stored as it is,
//! as Sure does when `encryption_ready?` is false.

use std::fmt;

use kernel::encryption::{self, DecryptError, Encryption, Mode};
use serde_json::Value;
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};

const FILTERED: &str = "[FILTERED]";

/// A text column encrypted deterministically, with no downcasing: `ibkr_items.query_id`. Equal text
/// gives equal ciphertext, so a lookup can match it with `=`. Use [`Self::lookup_values`] for that.
///
/// `Debug` prints `[FILTERED]` in place of the value.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct DeterministicText(String);

impl DeterministicText {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// What goes into the column: the envelope, or the text when encryption is off.
    pub fn stored(&self) -> String {
        match encryption::active() {
            Some(encryption) => encryption.encrypt(&self.0, Mode::Deterministic),
            None => self.0.clone(),
        }
    }

    /// Both forms a lookup must match: the envelope and, while plaintext rows may remain, the clean
    /// text (Rails' `extend_queries`).
    pub fn lookup_values(&self) -> Vec<String> {
        match encryption::active() {
            Some(encryption) if encryption.support_unencrypted_data() => vec![
                encryption.encrypt(&self.0, Mode::Deterministic),
                self.0.clone(),
            ],
            Some(encryption) => vec![encryption.encrypt(&self.0, Mode::Deterministic)],
            None => vec![self.0.clone()],
        }
    }

    /// The text of a stored value. Plaintext comes back unchanged while encryption is off or
    /// `support_unencrypted_data` is on.
    pub fn read(stored: &str) -> Self {
        Self(read_text(stored, Mode::Deterministic))
    }
}

/// A text column encrypted with a random IV: `ibkr_items.token`. Not searchable.
///
/// `Debug` prints `[FILTERED]` in place of the value, and the type does not implement `Display` or
/// `Serialize`, so the credential cannot reach a log line or a JSON response by accident.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct RandomText(String);

impl RandomText {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// What goes into the column: the envelope, or the text when encryption is off.
    pub fn stored(&self) -> String {
        match encryption::active() {
            Some(encryption) => encryption.encrypt(&self.0, Mode::Random),
            None => self.0.clone(),
        }
    }

    /// The text of a stored value. Plaintext comes back unchanged while encryption is off or
    /// `support_unencrypted_data` is on.
    pub fn read(stored: &str) -> Self {
        Self(read_text(stored, Mode::Random))
    }
}

/// Encrypted jsonb columns (`raw_payload`, `raw_holdings_payload`, ...).
///
/// Rails serializes the value to JSON text, encrypts that text, and stores the envelope
/// `{"p": .., "h": {..}}` as the jsonb value itself. A null value is stored as null, as Rails does.
pub struct EncryptedJson;

impl EncryptedJson {
    /// The value to bind into the column: the envelope when encryption is on, the value otherwise.
    pub fn to_column(value: &Value) -> Value {
        if value.is_null() {
            return Value::Null;
        }
        match encryption::active() {
            Some(encryption) => {
                let envelope = encryption.encrypt(&value.to_string(), Mode::Random);
                serde_json::from_str(&envelope).expect("an encryption envelope is JSON")
            }
            None => value.clone(),
        }
    }

    /// The value of a column read back. An envelope is decrypted and parsed. Anything else, and an
    /// envelope that cannot be decrypted with the configured keys, is returned unchanged.
    pub fn from_column(stored: &Value) -> Value {
        if !stored.is_object() {
            return stored.clone();
        }
        let Some(encryption) = encryption::active() else {
            return stored.clone();
        };
        match encryption.decrypt(&stored.to_string(), Mode::Random) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| stored.clone()),
            Err(DecryptError::NotEncrypted) => stored.clone(),
            Err(error) => {
                log_undecryptable(&encryption, &error);
                stored.clone()
            }
        }
    }
}

fn read_text(stored: &str, mode: Mode) -> String {
    match encryption::active() {
        Some(encryption) => encryption.read(stored, mode),
        None => stored.to_string(),
    }
}

fn log_undecryptable(encryption: &Encryption, error: &DecryptError) {
    if !encryption.support_unencrypted_data() {
        tracing::error!(%error, "encrypted column could not be read");
    }
}

macro_rules! sqlx_text {
    ($name:ident) => {
        impl Type<Postgres> for $name {
            fn type_info() -> PgTypeInfo {
                <String as Type<Postgres>>::type_info()
            }
            fn compatible(ty: &PgTypeInfo) -> bool {
                <String as Type<Postgres>>::compatible(ty)
            }
        }
        impl Encode<'_, Postgres> for $name {
            fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
                <String as Encode<Postgres>>::encode_by_ref(&self.stored(), buf)
            }
        }
        impl<'r> Decode<'r, Postgres> for $name {
            fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                let stored = <&str as Decode<Postgres>>::decode(value)?;
                Ok(Self::read(stored))
            }
        }
    };
}

sqlx_text!(DeterministicText);
sqlx_text!(RandomText);

impl fmt::Debug for DeterministicText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DeterministicText").field(&FILTERED).finish()
    }
}

impl fmt::Debug for RandomText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("RandomText").field(&FILTERED).finish()
    }
}
