//! `Entry::SplitReferences`: scopes the category, merchant and tag ids of split rows to records the
//! family may use, so a crafted, foreign or since-deleted id is dropped instead of attached to a
//! child entry.

use std::collections::HashSet;

use chrono::{Duration, NaiveDateTime};
use sqlx::PgConnection;
use uuid::Uuid;

/// The ids a split row may point at.
#[derive(Debug, Clone, Default)]
pub struct SplitReferences {
    category_ids: HashSet<Uuid>,
    merchant_ids: HashSet<Uuid>,
    tag_ids: HashSet<Uuid>,
}

/// A split row's references, as submitted: blank strings stand for "none".
#[derive(Debug, Clone, Default)]
pub struct RawReferences {
    pub category_id: Option<String>,
    pub merchant_id: Option<String>,
    pub tag_ids: Vec<String>,
}

/// A split row's references after scoping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedReferences {
    pub category_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    pub tag_ids: Vec<Uuid>,
}

/// What kind of record an unknown id was meant to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Category,
    Merchant,
    Tag,
}

impl SplitReferences {
    /// Manual splits: any merchant the user can see (`Family#available_merchants_for`). Without
    /// account sharing (WS-43) that is the family's merchants, the merchants its transactions use
    /// and the ones unlinked from the family within the last 30 days.
    pub async fn for_family(
        conn: &mut PgConnection,
        family_id: Uuid,
        now: NaiveDateTime,
    ) -> sqlx::Result<Self> {
        let merchant_ids = available_merchant_ids(conn, family_id, now).await?;
        Self::with_merchants(conn, family_id, merchant_ids).await
    }

    /// A rule runs without a user and only offers the family's own merchants.
    pub async fn for_rule(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<Self> {
        let merchant_ids = sqlx::query_scalar("SELECT id FROM merchants WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(&mut *conn)
            .await?;
        Self::with_merchants(conn, family_id, merchant_ids).await
    }

    async fn with_merchants(
        conn: &mut PgConnection,
        family_id: Uuid,
        merchant_ids: Vec<Uuid>,
    ) -> sqlx::Result<Self> {
        let category_ids = sqlx::query_scalar("SELECT id FROM categories WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(&mut *conn)
            .await?;
        let tag_ids = sqlx::query_scalar("SELECT id FROM tags WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(&mut *conn)
            .await?;
        Ok(Self::from_ids(category_ids, merchant_ids, tag_ids))
    }

    pub fn from_ids(category_ids: Vec<Uuid>, merchant_ids: Vec<Uuid>, tag_ids: Vec<Uuid>) -> Self {
        Self {
            category_ids: category_ids.into_iter().collect(),
            merchant_ids: merchant_ids.into_iter().collect(),
            tag_ids: tag_ids.into_iter().collect(),
        }
    }

    /// Keeps the ids the family may use and drops the rest; tag ids come back once each, in the
    /// order given.
    pub fn scope(&self, raw: &RawReferences) -> ScopedReferences {
        let mut seen = HashSet::new();
        ScopedReferences {
            category_id: present_id(raw.category_id.as_deref())
                .filter(|id| self.category_ids.contains(id)),
            merchant_id: present_id(raw.merchant_id.as_deref())
                .filter(|id| self.merchant_ids.contains(id)),
            tag_ids: raw
                .tag_ids
                .iter()
                .filter_map(|id| present_id(Some(id)))
                .filter(|id| self.tag_ids.contains(id) && seen.insert(*id))
                .collect(),
        }
    }

    /// The ids [`scope`](Self::scope) would drop, as `(kind, id)` pairs.
    pub fn unknown(&self, raw: &RawReferences) -> Vec<(Kind, String)> {
        let mut unknown = Vec::new();
        let unusable = |value: &str, known: &HashSet<Uuid>| {
            Uuid::parse_str(value).map_or(true, |id| !known.contains(&id))
        };
        if let Some(id) = present(raw.category_id.as_deref())
            && unusable(id, &self.category_ids)
        {
            unknown.push((Kind::Category, id.to_string()));
        }
        if let Some(id) = present(raw.merchant_id.as_deref())
            && unusable(id, &self.merchant_ids)
        {
            unknown.push((Kind::Merchant, id.to_string()));
        }
        let mut seen = HashSet::new();
        for id in raw.tag_ids.iter().filter_map(|id| present(Some(id))) {
            if seen.insert(id) && unusable(id, &self.tag_ids) {
                unknown.push((Kind::Tag, id.to_string()));
            }
        }
        unknown
    }
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn present_id(value: Option<&str>) -> Option<Uuid> {
    present(value).and_then(|value| Uuid::parse_str(value).ok())
}

/// `Family#available_merchants_for`: the merchants a family's pickers offer.
pub async fn available_merchant_ids(
    conn: &mut PgConnection,
    family_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM merchants WHERE family_id = $1 \
         UNION \
         SELECT t.merchant_id FROM transactions t \
           JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction' \
           JOIN accounts a ON a.id = e.account_id \
          WHERE a.family_id = $1 AND t.merchant_id IS NOT NULL \
         UNION \
         SELECT merchant_id FROM family_merchant_associations \
          WHERE family_id = $1 AND unlinked_at IS NOT NULL AND unlinked_at >= $2",
    )
    .bind(family_id)
    .bind(now - Duration::days(30))
    .fetch_all(conn)
    .await
}
