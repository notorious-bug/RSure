//! `exchange_rate_pairs`: what the provider has told us about a pair.

use chrono::NaiveDate;

use crate::db::Db;
use crate::models::ExchangeRatePair;

impl ExchangeRatePair {
    /// The row of the pair, created if missing. When the provider changed since the row was
    /// written, what was learned from the old one (first rate date, direct quote) is forgotten.
    pub async fn for_pair(
        db: &Db,
        from: &str,
        to: &str,
        provider_name: &str,
    ) -> sqlx::Result<ExchangeRatePair> {
        sqlx::query(
            "INSERT INTO exchange_rate_pairs (from_currency, to_currency, created_at, updated_at)
             VALUES ($1, $2, now(), now())
             ON CONFLICT (from_currency, to_currency) DO NOTHING",
        )
        .bind(from)
        .bind(to)
        .execute(db)
        .await?;
        let pair = Self::find_pair(db, from, to).await?;

        let provider_changed = pair.provider_name.as_deref() != Some(provider_name);
        if provider_changed && (pair.first_provider_rate_on.is_some() || pair.quoted_directly) {
            sqlx::query(
                "UPDATE exchange_rate_pairs
                 SET first_provider_rate_on = NULL, quoted_directly = false,
                     provider_name = $2, updated_at = now()
                 WHERE id = $1 AND provider_name IS DISTINCT FROM $2",
            )
            .bind(pair.id)
            .bind(provider_name)
            .execute(db)
            .await?;
            return Self::find_pair(db, from, to).await;
        }
        Ok(pair)
    }

    /// Once the provider has answered the pair itself, a later failure is an outage rather than a
    /// pair it lacks, so it no longer derives from USD legs. A pair with a USD side is never
    /// derived, so it is not recorded.
    pub async fn record_direct_quote(
        db: &Db,
        from: &str,
        to: &str,
        provider_name: &str,
    ) -> sqlx::Result<()> {
        if from == "USD" || to == "USD" {
            return Ok(());
        }
        let pair = Self::for_pair(db, from, to, provider_name).await?;
        if pair.quoted_directly {
            return Ok(());
        }
        sqlx::query(
            "UPDATE exchange_rate_pairs
             SET quoted_directly = true, provider_name = $2, updated_at = now()
             WHERE id = $1",
        )
        .bind(pair.id)
        .bind(provider_name)
        .execute(db)
        .await?;
        Ok(())
    }

    /// Moves the earliest date the provider has a rate for back to `date`, never forward.
    pub async fn record_first_provider_rate_on(
        db: &Db,
        from: &str,
        to: &str,
        date: Option<NaiveDate>,
        provider_name: &str,
    ) -> sqlx::Result<()> {
        let Some(date) = date else {
            return Ok(());
        };
        let pair = Self::for_pair(db, from, to, provider_name).await?;
        sqlx::query(
            "UPDATE exchange_rate_pairs
             SET first_provider_rate_on = $2, provider_name = $3, updated_at = now()
             WHERE id = $1 AND (first_provider_rate_on IS NULL OR first_provider_rate_on > $2)",
        )
        .bind(pair.id)
        .bind(date)
        .bind(provider_name)
        .execute(db)
        .await?;
        Ok(())
    }

    /// The row of the pair, if any.
    pub async fn find_by_pair(
        db: &Db,
        from: &str,
        to: &str,
    ) -> sqlx::Result<Option<ExchangeRatePair>> {
        sqlx::query_as(
            "SELECT * FROM exchange_rate_pairs WHERE from_currency = $1 AND to_currency = $2",
        )
        .bind(from)
        .bind(to)
        .fetch_optional(db)
        .await
    }

    async fn find_pair(db: &Db, from: &str, to: &str) -> sqlx::Result<ExchangeRatePair> {
        sqlx::query_as(
            "SELECT * FROM exchange_rate_pairs WHERE from_currency = $1 AND to_currency = $2",
        )
        .bind(from)
        .bind(to)
        .fetch_one(db)
        .await
    }
}
