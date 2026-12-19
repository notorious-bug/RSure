//! `invite_codes`: Sure's `InviteCode`. A super admin generates codes; each one is claimed once at
//! registration when sign-up is invite-only.

use chrono::NaiveDateTime;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db::Db;
use crate::encryption::EncryptedEmail;

/// Row of `invite_codes`, without the unused `token_digest`. The token is lowercase hex, stored
/// deterministically encrypted when encryption is configured.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct InviteCode {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub token: EncryptedEmail,
    pub updated_at: NaiveDateTime,
}

impl InviteCode {
    /// `InviteCode.all`, oldest first.
    pub async fn all(db: &Db) -> sqlx::Result<Vec<Self>> {
        sqlx::query_as(
            "SELECT id, created_at, token, updated_at FROM invite_codes ORDER BY created_at, id",
        )
        .fetch_all(db)
        .await
    }

    /// `InviteCode.generate!`: a new code, returned as its token (eight hex characters).
    pub async fn generate(db: &Db, now: NaiveDateTime) -> sqlx::Result<String> {
        loop {
            let token: String = rand::random::<[u8; 4]>()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let token = EncryptedEmail::new(token);
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM invite_codes WHERE token = ANY($1))",
            )
            .bind(token.lookup_values())
            .fetch_one(db)
            .await?;
            if taken {
                continue;
            }
            sqlx::query(
                "INSERT INTO invite_codes (token, created_at, updated_at) VALUES ($1, $2, $2)",
            )
            .bind(&token)
            .bind(now)
            .execute(db)
            .await?;
            return Ok(token.as_str().to_string());
        }
    }

    /// `InviteCode.claim!`: destroys the code and answers whether there was one. Run it in the
    /// signup transaction so a failed signup never burns a valid code.
    pub async fn claim(conn: &mut PgConnection, token: &str) -> sqlx::Result<bool> {
        let removed = sqlx::query("DELETE FROM invite_codes WHERE token = ANY($1)")
            .bind(EncryptedEmail::new(token).lookup_values())
            .execute(conn)
            .await?;
        Ok(removed.rows_affected() > 0)
    }

    /// `InviteCode.find(id).destroy`.
    pub async fn destroy(db: &Db, id: Uuid) -> sqlx::Result<bool> {
        let removed = sqlx::query("DELETE FROM invite_codes WHERE id = $1")
            .bind(id)
            .execute(db)
            .await?;
        Ok(removed.rows_affected() > 0)
    }
}
