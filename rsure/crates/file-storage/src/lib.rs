//! File storage: Active Storage's Disk service, over Sure's own `active_storage_*` tables.
//!
//! A file is a blob row (`active_storage_blobs`) plus an attachment row
//! (`active_storage_attachments`) that points the record at it. The bytes live on disk at
//! `<root>/<key[0..2]>/<key[2..4]>/<key>`, the layout Sure's Disk service uses, so pointing
//! [`ROOT_ENV`] at Sure's `storage` folder keeps a copy of a Sure database and its files together.
//!
//! The database rows are written inside the caller's transaction. The bytes are written first, and
//! the caller removes them with [`Storage::delete_all`] when the transaction does not commit.
//! A purge deletes its rows in the transaction and returns the keys to delete once it committed.

mod identify;

use std::path::{Path, PathBuf};

use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{NaiveDateTime, Utc};
use md5::{Digest, Md5};
use sqlx::PgConnection;
use uuid::Uuid;

pub use identify::identify;

/// The environment variable that names the storage folder.
pub const ROOT_ENV: &str = "RSURE_STORAGE_DIR";

/// The `service_name` Sure's `config/storage.yml` gives the Disk service.
const SERVICE_NAME: &str = "local";

/// The Disk service's root folder.
#[derive(Debug, Clone)]
pub struct Storage {
    root: PathBuf,
}

/// A file to store, as an upload delivers it.
#[derive(Debug, Clone)]
pub struct NewFile {
    pub filename: String,
    /// The type the client declared; [`identify`] decides the stored type.
    pub declared_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// A stored file: a blob row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Blob {
    pub id: Uuid,
    pub key: String,
    pub filename: String,
    pub content_type: Option<String>,
    pub byte_size: i64,
    pub checksum: Option<String>,
    pub created_at: NaiveDateTime,
}

impl Blob {
    pub fn is_image(&self) -> bool {
        self.content_type
            .as_deref()
            .is_some_and(|content_type| content_type.starts_with("image/"))
    }
}

/// An attachment row with its blob: one file of one record.
#[derive(Debug, Clone)]
pub struct Attachment {
    pub id: Uuid,
    pub blob: Blob,
}

/// The files [`attach`] wrote, so a caller can undo them when its transaction fails.
#[derive(Debug, Default)]
pub struct Written {
    pub attachments: Vec<Attachment>,
}

impl Written {
    pub fn keys(&self) -> Vec<String> {
        self.attachments
            .iter()
            .map(|attachment| attachment.blob.key.clone())
            .collect()
    }
}

impl Storage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `RSURE_STORAGE_DIR`, else `storage` inside the data folder.
    pub fn from_data_dir(data_dir: &Path) -> Self {
        match std::env::var_os(ROOT_ENV).filter(|value| !value.is_empty()) {
            Some(root) => Self::new(root),
            None => Self::new(data_dir.join("storage")),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, key: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(
            key.len() >= 4 && key.bytes().all(|b| b.is_ascii_alphanumeric()),
            "not a storage key: {key:?}"
        );
        Ok(self.root.join(&key[0..2]).join(&key[2..4]).join(key))
    }

    pub async fn write(&self, key: &str, bytes: &[u8]) -> anyhow::Result<()> {
        let path = self.path(key)?;
        if let Some(folder) = path.parent() {
            tokio::fs::create_dir_all(folder)
                .await
                .with_context(|| format!("creating {}", folder.display()))?;
        }
        tokio::fs::write(&path, bytes)
            .await
            .with_context(|| format!("writing {}", path.display()))
    }

    pub async fn read(&self, key: &str) -> anyhow::Result<Vec<u8>> {
        let path = self.path(key)?;
        tokio::fs::read(&path)
            .await
            .with_context(|| format!("reading {}", path.display()))
    }

    /// Removes the file of `key`. A file that is already gone is not an error.
    pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
        let path = self.path(key)?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("deleting {}", path.display())),
        }
    }

    /// Removes the files of `keys`, logging the ones that fail: the rows are already gone, and a
    /// file that stays behind is only wasted disk.
    pub async fn delete_all(&self, keys: &[String]) {
        for key in keys {
            if let Err(error) = self.delete(key).await {
                tracing::warn!(%error, key, "could not delete a stored file");
            }
        }
    }
}

/// `ActiveStorage::Blob.generate_unique_secure_token`: 28 base-36 characters.
fn generate_key() -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut key = String::with_capacity(28);
    while key.len() < 28 {
        let mut number = Uuid::new_v4().as_u128();
        // 128 bits make 24 whole base-36 digits.
        for _ in 0..24 {
            if key.len() == 28 {
                break;
            }
            key.push(char::from(DIGITS[(number % 36) as usize]));
            number /= 36;
        }
    }
    key
}

/// The MD5 of `bytes` in base64, as Active Storage stores a blob's checksum.
pub fn checksum(bytes: &[u8]) -> String {
    STANDARD.encode(Md5::digest(bytes))
}

/// Stores `files` and attaches them to the record as `name` (`has_many_attached :attachments`).
/// The bytes are written before the rows; when anything fails, the files already written are
/// removed. When the caller's transaction later fails, it removes [`Written::keys`] itself.
pub async fn attach(
    conn: &mut PgConnection,
    storage: &Storage,
    record_type: &str,
    record_id: Uuid,
    name: &str,
    files: Vec<NewFile>,
) -> anyhow::Result<Written> {
    let mut written = Written::default();
    let result = attach_all(
        conn,
        storage,
        record_type,
        record_id,
        name,
        files,
        &mut written,
    )
    .await;
    if result.is_err() {
        storage.delete_all(&written.keys()).await;
    }
    result.map(|()| written)
}

async fn attach_all(
    conn: &mut PgConnection,
    storage: &Storage,
    record_type: &str,
    record_id: Uuid,
    name: &str,
    files: Vec<NewFile>,
    written: &mut Written,
) -> anyhow::Result<()> {
    let now = Utc::now().naive_utc();
    for file in files {
        let key = generate_key();
        let content_type = identify(&file.bytes, &file.filename, file.declared_type.as_deref());
        let checksum = checksum(&file.bytes);
        let byte_size = i64::try_from(file.bytes.len()).context("file too large")?;

        storage.write(&key, &file.bytes).await?;
        let blob = Blob {
            id: Uuid::new_v4(),
            key,
            filename: file.filename,
            content_type: Some(content_type),
            byte_size,
            checksum: Some(checksum),
            created_at: now,
        };
        // Recorded first, so a failed insert below still removes this file.
        let attachment = Attachment {
            id: Uuid::new_v4(),
            blob,
        };
        written.attachments.push(attachment.clone());

        sqlx::query(
            "INSERT INTO active_storage_blobs \
               (id, key, filename, content_type, metadata, service_name, byte_size, checksum, created_at) \
             VALUES ($1, $2, $3, $4, '{\"identified\":true}', $5, $6, $7, $8)",
        )
        .bind(attachment.blob.id)
        .bind(&attachment.blob.key)
        .bind(&attachment.blob.filename)
        .bind(&attachment.blob.content_type)
        .bind(SERVICE_NAME)
        .bind(attachment.blob.byte_size)
        .bind(&attachment.blob.checksum)
        .bind(now)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO active_storage_attachments (id, name, record_type, record_id, blob_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(attachment.id)
        .bind(name)
        .bind(record_type)
        .bind(record_id)
        .bind(attachment.blob.id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct AttachmentRow {
    attachment_id: Uuid,
    #[sqlx(flatten)]
    blob: Blob,
}

const ATTACHMENT_COLUMNS: &str = "a.id AS attachment_id, b.id, b.key, b.filename, b.content_type, \
     b.byte_size, b.checksum, b.created_at";

/// The record's files named `name`, oldest first.
pub async fn list(
    conn: &mut PgConnection,
    record_type: &str,
    record_id: Uuid,
    name: &str,
) -> sqlx::Result<Vec<Attachment>> {
    let rows: Vec<AttachmentRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ATTACHMENT_COLUMNS} FROM active_storage_attachments a \
         JOIN active_storage_blobs b ON b.id = a.blob_id \
         WHERE a.record_type = $1 AND a.record_id = $2 AND a.name = $3 \
         ORDER BY a.created_at, a.id"
    )))
    .bind(record_type)
    .bind(record_id)
    .bind(name)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(into_attachment).collect())
}

/// One attachment of the record (`@transaction.attachments.find(id)`).
pub async fn find(
    conn: &mut PgConnection,
    record_type: &str,
    record_id: Uuid,
    name: &str,
    attachment_id: Uuid,
) -> sqlx::Result<Option<Attachment>> {
    let row: Option<AttachmentRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ATTACHMENT_COLUMNS} FROM active_storage_attachments a \
         JOIN active_storage_blobs b ON b.id = a.blob_id \
         WHERE a.id = $1 AND a.record_type = $2 AND a.record_id = $3 AND a.name = $4"
    )))
    .bind(attachment_id)
    .bind(record_type)
    .bind(record_id)
    .bind(name)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(into_attachment))
}

fn into_attachment(row: AttachmentRow) -> Attachment {
    Attachment {
        id: row.attachment_id,
        blob: row.blob,
    }
}

/// `attachment.purge`: removes the attachment row and its blob (variant records included) when no
/// other attachment uses it. Returns the key to delete after the caller's transaction commits, if
/// the blob went.
pub async fn purge(
    conn: &mut PgConnection,
    attachment: &Attachment,
) -> sqlx::Result<Option<String>> {
    sqlx::query("DELETE FROM active_storage_attachments WHERE id = $1")
        .bind(attachment.id)
        .execute(&mut *conn)
        .await?;
    purge_blob_if_unused(conn, attachment.blob.id).await
}

/// Purges every attachment of a record (`dependent: :purge_later` on `has_many_attached`).
/// Returns the keys to delete after the caller's transaction commits.
pub async fn purge_record(
    conn: &mut PgConnection,
    record_type: &str,
    record_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    let blob_ids: Vec<Uuid> = sqlx::query_scalar(
        "DELETE FROM active_storage_attachments WHERE record_type = $1 AND record_id = $2 \
         RETURNING blob_id",
    )
    .bind(record_type)
    .bind(record_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut keys = Vec::new();
    for blob_id in blob_ids {
        keys.extend(purge_blob_if_unused(conn, blob_id).await?);
    }
    Ok(keys)
}

async fn purge_blob_if_unused(
    conn: &mut PgConnection,
    blob_id: Uuid,
) -> sqlx::Result<Option<String>> {
    let in_use: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM active_storage_attachments WHERE blob_id = $1)",
    )
    .bind(blob_id)
    .fetch_one(&mut *conn)
    .await?;
    if in_use {
        return Ok(None);
    }
    sqlx::query("DELETE FROM active_storage_variant_records WHERE blob_id = $1")
        .bind(blob_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query_scalar("DELETE FROM active_storage_blobs WHERE id = $1 RETURNING key")
        .bind(blob_id)
        .fetch_optional(conn)
        .await
}
