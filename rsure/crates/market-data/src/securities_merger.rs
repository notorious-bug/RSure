//! `Security::Merger` (Sure's `app/models/security/merger.rb`) and
//! `SecurityPlaceholderSettlementJob` (`app/jobs/security_placeholder_settlement_job.rb`).
//!
//! A merge folds one `securities` row into another that stands for the same instrument, moves what
//! references the source, and deletes it. Holdings keep the most recently written row of a
//! collision; prices, tags and a source's split terms keep the target's row where it has one, and a
//! manual split outranks a provider's. Accounts that referenced the merged row are synced afterwards.
//!
//! Not ported, because RSure does not write these tables: classification proposals and fund
//! constituents. A row that has pending classification proposals therefore cannot be deleted (the
//! foreign key has no cascade), so the merge is rolled back with an error; constituents are removed
//! with the source by their cascade instead of being moved. The region a fund's listing implies
//! (`Security::REGIONS`, from `config/regions.yml`) is not read either, so a classification copied
//! onto a fund keeps the target's region.
//!
//! `SecuritySplitRematerializeJob` is not ported: a split moved onto the target syncs the accounts that
//! hold the target instead, which rebuilds their holdings from the same trades and splits.

use std::collections::BTreeSet;

use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::debug_log::{self, DebugLog, Level};
use kernel::models::Security as Row;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

/// `Security::Merger`'s `PERSON_RANKS`: a person's classification outranks a provider's, a manual
/// assertion outranks an approved AI one. Unlisted sources rank zero.
const SOURCE_RANK_AI: i32 = 1;
const SOURCE_RANK_MANUAL: i32 = 2;

/// `Security::Merger`'s `COUNTS`: what the last merge moved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub holdings_moved: u64,
    pub holdings_removed: u64,
    pub trades: u64,
    pub lots: u64,
    pub references: u64,
}

impl Counts {
    fn add(&mut self, other: &Counts) {
        self.holdings_moved += other.holdings_moved;
        self.holdings_removed += other.holdings_removed;
        self.trades += other.trades;
        self.lots += other.lots;
        self.references += other.references;
    }
}

/// The `condition:` of `Security::Merger#merge!`, checked against the locked source row.
pub type Condition = fn(&Row) -> bool;

/// One merge of `from` into `into`, as `Security::Merger.new(from:, into:)`.
#[derive(Debug)]
pub struct Merger {
    from: Uuid,
    into: Uuid,
    counts: Counts,
    account_ids: BTreeSet<Uuid>,
}

impl Merger {
    pub fn new(from: Uuid, into: Uuid) -> Self {
        Self {
            from,
            into,
            counts: Counts::default(),
            account_ids: BTreeSet::new(),
        }
    }

    /// What the last merge moved.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// The accounts the last merge touched, synced by [`Merger::merge`] when it syncs.
    pub fn account_ids(&self) -> &BTreeSet<Uuid> {
        &self.account_ids
    }

    /// `Security::Merger#merge!`: merges in one transaction and returns whether the source row was
    /// merged. It is not merged when the source is the target, is already gone, or fails `condition`
    /// under the lock. With `sync`, the accounts the merge touched are synced after it commits;
    /// without it, the caller syncs them from [`Merger::account_ids`].
    pub async fn merge(
        &mut self,
        db: &Db,
        condition: Option<Condition>,
        sync: bool,
    ) -> anyhow::Result<bool> {
        let mut tx = db.begin().await?;
        let merged = self.merge_in(&mut tx, condition).await?;
        tx.commit().await?;
        if sync {
            for account_id in &self.account_ids {
                kernel::sync::request(db, *account_id, None).await?;
            }
        }
        Ok(merged)
    }

    /// `Security::Merger#merge!` inside the caller's transaction, without syncing.
    async fn merge_in(
        &mut self,
        conn: &mut PgConnection,
        condition: Option<Condition>,
    ) -> anyhow::Result<bool> {
        self.account_ids.clear();
        if self.from == self.into {
            return Ok(false);
        }
        // Locked in id order, as Sure does, so two merges of the same pair cannot deadlock.
        let rows: Vec<Row> =
            sqlx::query_as("SELECT * FROM securities WHERE id = ANY($1) ORDER BY id FOR UPDATE")
                .bind(vec![self.from, self.into])
                .fetch_all(&mut *conn)
                .await?;
        // A concurrent merge already removed one of the rows.
        let (Some(source), Some(target)) = (
            rows.iter().find(|row| row.id == self.from),
            rows.iter().find(|row| row.id == self.into),
        ) else {
            return Ok(false);
        };
        if condition.is_some_and(|check| !check(source)) {
            return Ok(false);
        }

        // Read before the moves; splits add the holders of the target as they move.
        self.account_ids = self.referencing_account_ids(conn).await?;
        self.move_holdings(conn).await?;
        self.counts.trades = sqlx::query(
            "UPDATE trades SET security_id = $2, updated_at = now() WHERE security_id = $1",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        self.move_lots(conn).await?;
        self.move_prices(conn).await?;
        self.move_splits(conn).await?;
        self.move_taggings(conn).await?;

        let classification = classification_from(source, target);
        sqlx::query("DELETE FROM securities WHERE id = $1")
            .bind(self.from)
            .execute(&mut *conn)
            .await?;
        // Read under the merge lock, so a name another duplicate was given is not overwritten.
        if is_blank(target.name.as_deref()) && !is_blank(source.name.as_deref()) {
            sqlx::query("UPDATE securities SET name = $2, updated_at = now() WHERE id = $1")
                .bind(self.into)
                .bind(&source.name)
                .execute(&mut *conn)
                .await?;
        }
        // Last, and without the validations of Sure's model: a target invalid for an unrelated
        // reason must not roll the merge back.
        if let Some(classification) = classification {
            apply_classification(conn, self.into, &classification).await?;
        }

        Ok(true)
    }

    /// Accounts with a trade, lot or holding that references the source, read before the moves.
    async fn referencing_account_ids(
        &self,
        conn: &mut PgConnection,
    ) -> sqlx::Result<BTreeSet<Uuid>> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT account_id FROM entries \
               WHERE entryable_type = 'Trade' AND entryable_id IN (SELECT id FROM trades WHERE security_id = $1) \
             UNION \
             SELECT account_id FROM holding_lots WHERE security_id = $1 OR origin_security_id = $1 \
             UNION \
             SELECT account_id FROM holdings WHERE security_id = $1 OR provider_security_id = $1",
        )
        .bind(self.from)
        .fetch_all(&mut *conn)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// Accounts with a trade or a holding in the target: the ones a split moved onto it changes.
    async fn holder_account_ids(&self, conn: &mut PgConnection) -> sqlx::Result<BTreeSet<Uuid>> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT account_id FROM entries \
               WHERE entryable_type = 'Trade' AND entryable_id IN (SELECT id FROM trades WHERE security_id = $1) \
             UNION \
             SELECT account_id FROM holdings WHERE security_id = $1",
        )
        .bind(self.into)
        .fetch_all(&mut *conn)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// `move_holdings!`: a collision on (account, date, currency) keeps the row written most recently,
    /// and the moved rows keep their own write times.
    async fn move_holdings(&mut self, conn: &mut PgConnection) -> sqlx::Result<()> {
        let collisions: Vec<(Uuid, NaiveDateTime, Uuid, NaiveDateTime)> = sqlx::query_as(
            "SELECT h.id, h.updated_at, kept.id, kept.updated_at \
               FROM holdings h \
               JOIN holdings kept ON kept.security_id = $2 \
                 AND kept.account_id = h.account_id \
                 AND kept.date = h.date \
                 AND kept.currency = h.currency \
              WHERE h.security_id = $1",
        )
        .bind(self.from)
        .bind(self.into)
        .fetch_all(&mut *conn)
        .await?;
        let stale: Vec<Uuid> = collisions
            .into_iter()
            .map(|(id, updated_at, kept_id, kept_updated_at)| {
                if updated_at > kept_updated_at {
                    kept_id
                } else {
                    id
                }
            })
            .collect();
        self.counts.holdings_removed = sqlx::query("DELETE FROM holdings WHERE id = ANY($1)")
            .bind(&stale)
            .execute(&mut *conn)
            .await?
            .rows_affected();

        self.counts.holdings_moved =
            sqlx::query("UPDATE holdings SET security_id = $2 WHERE security_id = $1")
                .bind(self.from)
                .bind(self.into)
                .execute(&mut *conn)
                .await?
                .rows_affected();
        self.counts.references += sqlx::query(
            "UPDATE holdings SET provider_security_id = $2 WHERE provider_security_id = $1",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        // A holding remapped to a provider security that is now the security itself is no longer
        // remapped.
        sqlx::query(
            "UPDATE holdings SET provider_security_id = NULL, security_locked = false \
             WHERE security_id = $1 AND provider_security_id = $1",
        )
        .bind(self.into)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// `move_lots!` with `HoldingLot.move!`: derived lots keep their rows; opening lots combine with the
    /// target's opening lot. Lots whose origin is the source are repointed.
    async fn move_lots(&mut self, conn: &mut PgConnection) -> sqlx::Result<()> {
        self.counts.lots = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM holding_lots WHERE security_id = $1",
        )
        .bind(self.from)
        .fetch_one(&mut *conn)
        .await?
        .try_into()
        .unwrap_or(0);

        sqlx::query(
            "UPDATE holding_lots SET security_id = $2, updated_at = now() \
             WHERE security_id = $1 AND source_entry_id IS NOT NULL",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?;

        let opening: Vec<LotState> = sqlx::query_as(
            "SELECT id, account_id, qty, unit_cost, currency FROM holding_lots \
             WHERE security_id = $1 AND source_entry_id IS NULL ORDER BY id",
        )
        .bind(self.from)
        .fetch_all(&mut *conn)
        .await?;
        for lot in opening {
            self.move_opening_lot(conn, &lot).await?;
        }

        self.counts.references += sqlx::query(
            "UPDATE holding_lots SET origin_security_id = $2, updated_at = now() WHERE origin_security_id = $1",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        Ok(())
    }

    /// One opening lot of `HoldingLot.move!`.
    async fn move_opening_lot(&self, conn: &mut PgConnection, lot: &LotState) -> sqlx::Result<()> {
        let target: Option<LotState> = sqlx::query_as(
            "SELECT id, account_id, qty, unit_cost, currency FROM holding_lots \
             WHERE account_id = $1 AND security_id = $2 AND source_entry_id IS NULL \
             ORDER BY id LIMIT 1",
        )
        .bind(lot.account_id)
        .bind(self.into)
        .fetch_optional(&mut *conn)
        .await?;

        match target {
            Some(_) if lot.qty.is_zero() => delete_lot(conn, lot.id).await,
            Some(target) if target.qty.is_zero() => {
                sqlx::query(
                    "UPDATE holding_lots SET qty = $2, unit_cost = $3, currency = $4, clamped = false, \
                       updated_at = now() WHERE id = $1",
                )
                .bind(target.id)
                .bind(lot.qty)
                .bind(lot.unit_cost)
                .bind(&lot.currency)
                .execute(&mut *conn)
                .await?;
                delete_lot(conn, lot.id).await
            }
            Some(target) => {
                // The cost survives only where both lots know it and agree, in the same currency.
                let unit_cost = match (lot.unit_cost, target.unit_cost) {
                    (Some(moved), Some(kept))
                        if moved == kept && lot.currency == target.currency =>
                    {
                        Some(kept)
                    }
                    _ => None,
                };
                sqlx::query(
                    "UPDATE holding_lots SET qty = $2, unit_cost = $3, updated_at = now() WHERE id = $1",
                )
                .bind(target.id)
                .bind(target.qty + lot.qty)
                .bind(unit_cost)
                .execute(&mut *conn)
                .await?;
                delete_lot(conn, lot.id).await
            }
            None => {
                sqlx::query(
                    "UPDATE holding_lots SET security_id = $2, updated_at = now() WHERE id = $1",
                )
                .bind(lot.id)
                .bind(self.into)
                .execute(&mut *conn)
                .await?;
                Ok(())
            }
        }
    }

    /// `move_unless_target_has(Security::Price, :date, :currency)`: a price the target already has for
    /// the date and currency is dropped with the source's.
    async fn move_prices(&self, conn: &mut PgConnection) -> sqlx::Result<()> {
        sqlx::query(
            "DELETE FROM security_prices p WHERE p.security_id = $1 AND EXISTS ( \
               SELECT 1 FROM security_prices kept \
                WHERE kept.security_id = $2 AND kept.date = p.date AND kept.currency = p.currency)",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?;
        sqlx::query("UPDATE security_prices SET security_id = $2, updated_at = now() WHERE security_id = $1")
            .bind(self.from)
            .bind(self.into)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// `Security::Split.move!`: a split on the same ex-date as one the target has is decided by
    /// [`resolve_split_collision`]. Accounts holding the target are synced when a split moved onto it.
    async fn move_splits(&mut self, conn: &mut PgConnection) -> anyhow::Result<()> {
        let splits: Vec<SplitRow> = sqlx::query_as(
            "SELECT id, security_id, ex_date, numerator, denominator, source \
               FROM security_splits WHERE security_id = $1 ORDER BY id",
        )
        .bind(self.from)
        .fetch_all(&mut *conn)
        .await?;

        let mut changed = false;
        for split in splits {
            let existing: Option<SplitRow> = sqlx::query_as(
                "SELECT id, security_id, ex_date, numerator, denominator, source \
                   FROM security_splits WHERE security_id = $1 AND ex_date = $2",
            )
            .bind(self.into)
            .bind(split.ex_date)
            .fetch_optional(&mut *conn)
            .await?;
            changed = true;
            match existing {
                None => move_split(conn, split.id, self.into).await?,
                Some(existing) if split.is_manual() && !existing.is_manual() => {
                    report_dropped(conn, &split, &existing, self.into).await?;
                    delete_split(conn, existing.id).await?;
                    move_split(conn, split.id, self.into).await?;
                }
                Some(existing) => {
                    report_dropped(conn, &existing, &split, self.into).await?;
                    delete_split(conn, split.id).await?;
                }
            }
        }

        let target_has_splits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM security_splits WHERE security_id = $1)",
        )
        .bind(self.into)
        .fetch_one(&mut *conn)
        .await?;
        if changed || target_has_splits {
            self.account_ids
                .extend(self.holder_account_ids(conn).await?);
        }
        Ok(())
    }

    /// `move_taggings!`: a tag the target already carries is dropped from the source's taggings.
    async fn move_taggings(&self, conn: &mut PgConnection) -> sqlx::Result<()> {
        sqlx::query(
            "DELETE FROM taggings WHERE taggable_type = 'Security' AND taggable_id = $1 \
               AND tag_id IN (SELECT tag_id FROM taggings WHERE taggable_type = 'Security' AND taggable_id = $2)",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE taggings SET taggable_id = $2, updated_at = now() \
             WHERE taggable_type = 'Security' AND taggable_id = $1",
        )
        .bind(self.from)
        .bind(self.into)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }
}

/// `Security::Merger.merge_group!`: merges each of `sources` into `into` in one transaction, so a
/// group merges whole or not at all. The touched accounts are added to `account_ids` once it commits.
/// The caller syncs them with [`sync_accounts`] after its last group, because a sync queued between
/// merges can be absorbed by one already running.
pub async fn merge_group(
    db: &Db,
    sources: &[Uuid],
    into: Uuid,
    account_ids: &mut BTreeSet<Uuid>,
) -> anyhow::Result<Counts> {
    let mut tx = db.begin().await?;
    let mut counts = Counts::default();
    let mut touched = BTreeSet::new();
    for &source in sources {
        let mut merger = Merger::new(source, into);
        merger.merge_in(&mut tx, None).await?;
        counts.add(&merger.counts);
        touched.extend(merger.account_ids);
    }
    tx.commit().await?;
    account_ids.extend(touched);
    Ok(counts)
}

/// `Security::Merger.sync_accounts`: queues one sync per account. A failed dispatch is recorded in the
/// debug log and the rest still go out: the merges are committed, so a rerun cannot find the account
/// again.
pub async fn sync_accounts(db: &Db, account_ids: &BTreeSet<Uuid>) {
    for account_id in account_ids {
        let Err(error) = kernel::sync::request(db, *account_id, None).await else {
            continue;
        };
        tracing::error!("Security merge: sync dispatch failed for account {account_id}: {error}");
        debug_log::capture(
            db,
            DebugLog::new(
                "sync",
                Level::Error,
                "Sync dispatch failed after a security merge",
                "Security::Merger",
            )
            .with_account_id(*account_id)
            .with_metadata(json!({ "error_message": error.to_string() })),
        )
        .await;
    }
}

/// `SecurityPlaceholderSettlementJob#perform`: merges a blank-MIC `resolution_pending` placeholder
/// into the listed security a later search found for its ticker. Settled another way before the job
/// ran (its condition no longer holds), or already deleted, it is left alone.
pub async fn settle_placeholder(db: &Db, args: &Value) -> anyhow::Result<()> {
    let placeholder = uuid_arg(args, "placeholder_id")?;
    let security = uuid_arg(args, "security_id")?;
    let existing: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM securities WHERE id = ANY($1)")
        .bind(vec![placeholder, security])
        .fetch_all(db)
        .await?;
    if existing.len() < 2 {
        return Ok(());
    }
    Merger::new(placeholder, security)
        .merge(db, Some(is_pending_placeholder), true)
        .await?;
    Ok(())
}

/// The placeholder's condition: no venue, offline, and offline because its resolution is pending.
fn is_pending_placeholder(source: &Row) -> bool {
    is_blank(source.exchange_operating_mic.as_deref())
        && source.offline
        && source.offline_reason.as_deref() == Some("resolution_pending")
}

fn uuid_arg(args: &Value, key: &str) -> anyhow::Result<Uuid> {
    let text = args
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("{key} must be a string"))?;
    Ok(Uuid::parse_str(text)?)
}

/// Ruby's `blank?` for an optional string: absent, empty or whitespace only.
fn is_blank(text: Option<&str>) -> bool {
    text.is_none_or(|text| text.trim().is_empty())
}

/// `Security#classification_from`-style copy of a classification onto the target, decided under the
/// merge lock. See [`Classification`] for the fields.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Classification {
    asset_class: String,
    classification_source: String,
    classification_locked: bool,
    /// `None` keeps the target's sub-class; `Some` sets it, to nothing when the source's is blank.
    asset_sub_class: Option<Option<String>>,
    sector: Option<String>,
    industry: Option<String>,
    region: Option<String>,
}

/// `Security::Merger#classification_from`: a classification a person asserted survives the merge when
/// it outranks the target's and the target is not locked. An answer without an asset class claims
/// nothing. A blank source sub-class keeps the target's under the same asset class (or a blank asset
/// class on an ETF or mutual fund), as `ClassificationProposal#proposed_attributes` does on approval.
fn classification_from(source: &Row, target: &Row) -> Option<Classification> {
    if is_blank(source.asset_class.as_deref()) || target.classification_locked {
        return None;
    }
    if source_rank(source.classification_source.as_deref())
        <= source_rank(target.classification_source.as_deref())
    {
        return None;
    }

    let keep_sub_class = is_blank(source.asset_sub_class.as_deref())
        && (source.asset_class == target.asset_class
            || (is_blank(target.asset_class.as_deref())
                && matches!(
                    target.asset_sub_class.as_deref(),
                    Some("etf" | "mutual_fund")
                )));
    Some(Classification {
        asset_class: source.asset_class.clone()?,
        classification_source: source.classification_source.clone()?,
        classification_locked: source.classification_locked,
        asset_sub_class: (!keep_sub_class).then(|| present(source.asset_sub_class.as_deref())),
        sector: present(source.sector.as_deref()),
        industry: present(source.industry.as_deref()),
        region: present(source.region.as_deref()),
    })
}

fn source_rank(source: Option<&str>) -> i32 {
    match source {
        Some("manual") => SOURCE_RANK_MANUAL,
        Some("ai") => SOURCE_RANK_AI,
        _ => 0,
    }
}

/// `compact_blank`: a blank value claims nothing.
fn present(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// Writes the copied classification. Blank sector, industry and region keep the target's values.
async fn apply_classification(
    conn: &mut PgConnection,
    target: Uuid,
    classification: &Classification,
) -> sqlx::Result<()> {
    let (set_sub_class, sub_class) = match &classification.asset_sub_class {
        Some(sub_class) => (true, sub_class.clone()),
        None => (false, None),
    };
    sqlx::query(
        "UPDATE securities SET \
           asset_class = $2, \
           classification_source = $3, \
           classification_locked = $4, \
           asset_sub_class = CASE WHEN $5 THEN $6 ELSE asset_sub_class END, \
           sector = COALESCE($7, sector), \
           industry = COALESCE($8, industry), \
           region = COALESCE($9, region), \
           updated_at = now() \
         WHERE id = $1",
    )
    .bind(target)
    .bind(&classification.asset_class)
    .bind(&classification.classification_source)
    .bind(classification.classification_locked)
    .bind(set_sub_class)
    .bind(sub_class)
    .bind(&classification.sector)
    .bind(&classification.industry)
    .bind(&classification.region)
    .execute(conn)
    .await?;
    Ok(())
}

/// A `holding_lots` row as `HoldingLot.move!` reads it.
#[derive(Debug, sqlx::FromRow)]
struct LotState {
    id: Uuid,
    account_id: Uuid,
    qty: rust_decimal::Decimal,
    unit_cost: Option<rust_decimal::Decimal>,
    currency: String,
}

async fn delete_lot(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM holding_lots WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// A `security_splits` row. `source` is `manual` for a split a person entered.
#[derive(Debug, sqlx::FromRow)]
struct SplitRow {
    id: Uuid,
    security_id: Uuid,
    ex_date: NaiveDate,
    numerator: i32,
    denominator: i32,
    source: String,
}

impl SplitRow {
    fn is_manual(&self) -> bool {
        self.source == "manual"
    }
}

async fn move_split(conn: &mut PgConnection, id: Uuid, to: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE security_splits SET security_id = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(to)
        .execute(conn)
        .await?;
    Ok(())
}

async fn delete_split(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM security_splits WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// `Security::Split.report_dropped`: a debug log entry when the dropped split's terms differ from the
/// kept one's. The entry is written in the merge's transaction, so it is rolled back with it.
async fn report_dropped(
    conn: &mut PgConnection,
    kept: &SplitRow,
    dropped: &SplitRow,
    into: Uuid,
) -> anyhow::Result<()> {
    if same_ratio(kept, dropped) {
        return Ok(());
    }
    let ticker: String = sqlx::query_scalar("SELECT ticker FROM securities WHERE id = $1")
        .bind(into)
        .fetch_one(&mut *conn)
        .await?;
    let duplicate_security_id = if dropped.security_id == into {
        kept.security_id
    } else {
        dropped.security_id
    };
    let entry = DebugLog::new(
        "security_split",
        Level::Warn,
        "Merging duplicate securities dropped a split whose terms differ from the one kept",
        "Security::Merger",
    )
    .with_provider_key(dropped.source.clone())
    .with_metadata(json!({
        "security_id": into,
        "duplicate_security_id": duplicate_security_id,
        "ticker": ticker,
        "ex_date": kept.ex_date.format("%Y-%m-%d").to_string(),
        "kept_ratio": format!("{}:{}", kept.numerator, kept.denominator),
        "kept_source": kept.source,
        "dropped_ratio": format!("{}:{}", dropped.numerator, dropped.denominator),
        "dropped_source": dropped.source,
    }));
    debug_log::log(conn, &entry, Utc::now().naive_utc()).await?;
    Ok(())
}

/// Two split ratios are the same when they are equal as fractions: 2:1 and 4:2 are.
fn same_ratio(a: &SplitRow, b: &SplitRow) -> bool {
    i64::from(a.numerator) * i64::from(b.denominator)
        == i64::from(b.numerator) * i64::from(a.denominator)
}
