//! Rails' ActiveRecord encryption, byte-compatible, so a Sure database's encrypted columns stay
//! readable here and Sure can read what RSure writes.
//!
//! A value is a JSON envelope `{"p": payload, "h": {"iv": .., "at": .., "c": true}}` with every
//! binary field in strict base64. The payload is AES-256-GCM ciphertext of the text (zlib-deflated
//! first when longer than 140 bytes). Keys are PBKDF2-HMAC-SHA256 (65,536 rounds) of the configured
//! key strings with the key derivation salt. Deterministic values (emails) take their IV from an
//! HMAC of the text, so equal text gives equal ciphertext and can be looked up with `=`.
//!
//! Columns using it: `users.email`, `unconfirmed_email` (deterministic, downcased), `first_name`,
//! `last_name` and `sessions.user_agent`. [`EncryptedText`] and [`EncryptedEmail`] encrypt on bind
//! and decrypt on decode through the [`install`]ed process-wide configuration, as Rails does.
//! Without one the stored text is used unchanged.

use std::fmt;
use std::io::{Read, Write};
use std::ops::Deref;
use std::sync::{Arc, RwLock};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};

const PBKDF2_ROUNDS: u32 = 65_536;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
/// Rails compresses payloads longer than this.
const COMPRESSION_THRESHOLD: usize = 140;

/// The three values Sure configures, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    pub primary_key: String,
    pub deterministic_key: String,
    pub key_derivation_salt: String,
}

/// Which key a column uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A random IV per value: `first_name`, `last_name`, `user_agent`.
    Random,
    /// An IV derived from the text: `email`, `unconfirmed_email`.
    Deterministic,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecryptError {
    #[error("not an encrypted value")]
    NotEncrypted,
    #[error("the value could not be decrypted with the configured keys")]
    Decryption,
}

#[derive(Clone)]
pub struct Encryption {
    primary: [u8; 32],
    deterministic: [u8; 32],
    support_unencrypted_data: bool,
}

impl fmt::Debug for Encryption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encryption").finish_non_exhaustive()
    }
}

impl Encryption {
    /// Keys as Sure derives them from `SECRET_KEY_BASE` when the three
    /// `ACTIVE_RECORD_ENCRYPTION_*` variables are absent.
    pub fn derived_keys(secret_key_base: &str) -> Keys {
        let derive = |name: &str| {
            let digest = Sha256::digest(format!("{secret_key_base}:{name}").as_bytes());
            hex(&digest)[..64].to_string()
        };
        Keys {
            primary_key: derive("primary_key"),
            deterministic_key: derive("deterministic_key"),
            key_derivation_salt: derive("key_derivation_salt"),
        }
    }

    pub fn from_secret_key_base(secret_key_base: &str) -> Self {
        let keys = Self::derived_keys(secret_key_base);
        Self::from_keys(
            &keys.primary_key,
            &keys.deterministic_key,
            &keys.key_derivation_salt,
        )
    }

    pub fn from_keys(
        primary_key: &str,
        deterministic_key: &str,
        key_derivation_salt: &str,
    ) -> Self {
        Self {
            primary: derive_key(primary_key, key_derivation_salt),
            deterministic: derive_key(deterministic_key, key_derivation_salt),
            support_unencrypted_data: true,
        }
    }

    /// Sure's `support_unencrypted_data`: plaintext found in an encrypted column is returned as is
    /// instead of raising. On until Sure's backfill has encrypted every row, which is the default.
    pub fn with_support_unencrypted_data(mut self, on: bool) -> Self {
        self.support_unencrypted_data = on;
        self
    }

    pub fn support_unencrypted_data(&self) -> bool {
        self.support_unencrypted_data
    }

    fn key(&self, mode: Mode) -> &[u8; 32] {
        match mode {
            Mode::Random => &self.primary,
            Mode::Deterministic => &self.deterministic,
        }
    }

    pub fn encrypt(&self, text: &str, mode: Mode) -> String {
        let key = self.key(mode);
        let mut payload = text.as_bytes().to_vec();
        let compressed = payload.len() > COMPRESSION_THRESHOLD;
        if compressed {
            payload = deflate(&payload);
        }
        let nonce = match mode {
            Mode::Random => rand::random::<[u8; NONCE_LEN]>(),
            Mode::Deterministic => {
                let mut mac =
                    <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("any key length");
                mac.update(&payload);
                let digest = mac.finalize().into_bytes();
                let mut nonce = [0u8; NONCE_LEN];
                nonce.copy_from_slice(&digest[..NONCE_LEN]);
                nonce
            }
        };
        let cipher = Aes256Gcm::new_from_slice(key).expect("32-byte key");
        let sealed = cipher
            .encrypt(
                &Nonce::try_from(&nonce[..]).expect("12-byte nonce"),
                payload.as_slice(),
            )
            .expect("AES-GCM encryption does not fail");
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_LEN);

        // Written by hand to keep Rails' key order; base64 never needs JSON escaping.
        let compressed = if compressed { r#","c":true"# } else { "" };
        format!(
            r#"{{"p":"{}","h":{{"iv":"{}","at":"{}"{compressed}}}}}"#,
            STANDARD.encode(ciphertext),
            STANDARD.encode(nonce),
            STANDARD.encode(tag),
        )
    }

    pub fn decrypt(&self, stored: &str, mode: Mode) -> Result<String, DecryptError> {
        let message = parse(stored).ok_or(DecryptError::NotEncrypted)?;
        let cipher = Aes256Gcm::new_from_slice(self.key(mode)).expect("32-byte key");
        let mut sealed = message.payload;
        sealed.extend_from_slice(&message.auth_tag);
        let mut payload = cipher
            .decrypt(
                &Nonce::try_from(&message.iv[..]).expect("12-byte nonce"),
                sealed.as_slice(),
            )
            .map_err(|_| DecryptError::Decryption)?;
        if message.compressed {
            payload = inflate(&payload).ok_or(DecryptError::Decryption)?;
        }
        String::from_utf8(payload).map_err(|_| DecryptError::Decryption)
    }

    /// The text a column holds. Plaintext, and anything that fails to decrypt, comes back as
    /// stored while `support_unencrypted_data` is on, as in Rails.
    pub fn read(&self, stored: &str, mode: Mode) -> String {
        match self.decrypt(stored, mode) {
            Ok(text) => text,
            Err(_) if self.support_unencrypted_data => stored.to_string(),
            Err(error) => {
                tracing::error!(%error, "encrypted column could not be read");
                stored.to_string()
            }
        }
    }

    /// Whether `text` is an encryption envelope, which says nothing about the key.
    pub fn is_encrypted(text: &str) -> bool {
        parse(text).is_some()
    }
}

struct Message {
    payload: Vec<u8>,
    iv: Vec<u8>,
    auth_tag: Vec<u8>,
    compressed: bool,
}

fn parse(text: &str) -> Option<Message> {
    let Value::Object(object) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    let decode = |value: &Value| STANDARD.decode(value.as_str()?).ok();
    let payload = decode(object.get("p")?)?;
    let headers = object.get("h").and_then(Value::as_object);
    let header = |name: &str| headers.and_then(|h| h.get(name));
    let iv = header("iv").and_then(decode).unwrap_or_default();
    let auth_tag = header("at").and_then(decode).unwrap_or_default();
    if iv.len() != NONCE_LEN || auth_tag.len() != TAG_LEN {
        return None;
    }
    Some(Message {
        payload,
        iv,
        auth_tag,
        compressed: header("c").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn derive_key(password: &str, salt: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(
        password.as_bytes(),
        salt.as_bytes(),
        PBKDF2_ROUNDS,
        &mut key,
    );
    key
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("writing to a Vec");
    encoder.finish().expect("writing to a Vec")
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

static ACTIVE: RwLock<Option<Arc<Encryption>>> = RwLock::new(None);

/// Sets the process-wide configuration, or `None` to store plaintext. The app does this once at
/// start-up from `Config::encryption`.
pub fn install(encryption: Option<Encryption>) {
    *ACTIVE.write().expect("encryption lock") = encryption.map(Arc::new);
}

pub fn active() -> Option<Arc<Encryption>> {
    ACTIVE.read().expect("encryption lock").clone()
}

macro_rules! encrypted_column {
    ($(#[$meta:meta])* $name:ident, $mode:expr, $prepare:expr) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// The clean text as it will be stored: downcased for emails.
            pub fn new(text: impl Into<String>) -> Self {
                let prepare: fn(String) -> String = $prepare;
                Self(prepare(text.into()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// What goes into the column: the envelope, or the text when encryption is off.
            pub fn stored(&self) -> String {
                match active() {
                    Some(encryption) => encryption.encrypt(&self.0, $mode),
                    None => self.0.clone(),
                }
            }

            /// Both forms a lookup must match: the envelope and, while plaintext rows may remain,
            /// the clean text (Rails' `extend_queries`).
            pub fn lookup_values(&self) -> Vec<String> {
                match active() {
                    Some(encryption) if encryption.support_unencrypted_data() => {
                        vec![encryption.encrypt(&self.0, $mode), self.0.clone()]
                    }
                    Some(encryption) => vec![encryption.encrypt(&self.0, $mode)],
                    None => vec![self.0.clone()],
                }
            }
        }

        impl Deref for $name {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }
        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }
        impl PartialEq<String> for $name {
            fn eq(&self, other: &String) -> bool {
                &self.0 == other
            }
        }
        impl From<String> for $name {
            fn from(text: String) -> Self {
                Self::new(text)
            }
        }
        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                Self::new(text)
            }
        }
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer).map(Self::new)
            }
        }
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
                let text = match active() {
                    Some(encryption) => encryption.read(stored, $mode),
                    None => stored.to_string(),
                };
                Ok(Self(text))
            }
        }
    };
}

encrypted_column!(
    /// `users.first_name`, `last_name` and `sessions.user_agent`: encrypted, not searchable.
    EncryptedText,
    Mode::Random,
    |text| text
);

encrypted_column!(
    /// `users.email` and `unconfirmed_email`: deterministic and downcased, so `=` finds them.
    EncryptedEmail,
    Mode::Deterministic,
    |text| text.to_lowercase()
);
