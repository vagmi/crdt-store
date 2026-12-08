//! `DocStore`: durable storage for Yjs documents.
//!
//! Layout:
//! - `doc_updates` (Postgres): append-only log of v1 updates, one row per update, numbered by a
//!   per-doc `seq` that starts at 1 and has no gaps.
//! - `doc_snapshots` (Postgres): compacted state. A row at seq `S` covers every update `<= S`.
//! - object store: archived snapshots at `docs/{id}/{generation}/snapshots/{S:020}.ybin`,
//!   immutable once written. `docs.cold_seq` names the latest one.
//!
//! A doc's state is always *base + updates after it*, where the base is whichever of the
//! latest hot snapshot and the cold snapshot covers more (or nothing, for a fresh doc).
//!
//! Concurrency:
//! - `append` allocates seqs by bumping `docs.next_seq`, which holds that row's lock until the
//!   transaction commits. So appends to one doc commit in seq order, and any reader sees a
//!   gap-free prefix of the log.
//! - `compact` and `archive` take a per-doc transaction-scoped advisory lock (try-lock, so a
//!   second caller gets `Busy` instead of waiting). They only delete rows with seq `<= S`,
//!   where `S` is the highest seq they read, so concurrent appends (all `> S`) are untouched.
//! - `load` reads in one REPEATABLE READ transaction, so it can never pair a new snapshot with
//!   an update list from before compaction, or vice versa.

use std::{ops::RangeInclusive, time::Duration};

use bytes::Bytes;
use object_store::path::Path;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    blob::BlobStore,
    doc_id::DocId,
    error::{Result, StoreError},
    yjs::{self, Snapshot},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Hot,
    Cold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUpdate {
    pub seq: i64,
    pub payload: Vec<u8>,
}

/// Everything needed to reconstruct a doc: a base state and the updates after it.
#[derive(Debug, Clone)]
pub struct DocState {
    pub id: DocId,
    /// Seq covered by `base`; 0 when there is no base.
    pub base_seq: i64,
    pub base: Option<Vec<u8>>,
    /// Updates with seq > `base_seq`, in seq order.
    pub updates: Vec<StoredUpdate>,
    /// Highest seq ever assigned to this doc (0 if none).
    pub last_seq: i64,
}

impl DocState {
    pub fn build_doc(&self) -> Result<yrs::Doc> {
        Ok(yjs::build_doc(
            self.base.as_deref(),
            self.updates.iter().map(|u| u.payload.as_slice()),
        )?)
    }

    /// The whole doc as one v1 update.
    pub fn snapshot(&self) -> Result<Snapshot> {
        Ok(yjs::snapshot_of(&self.build_doc()?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactOutcome {
    /// A new hot snapshot now covers every update up to `seq`.
    Compacted { seq: i64, folded: usize },
    /// No updates after the current base.
    NothingToDo,
    /// Another compaction or archive of this doc is running.
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveOutcome {
    /// The object store now holds a snapshot covering every update up to `seq`, and the hot
    /// rows it covers are gone.
    Archived { seq: i64 },
    /// The doc is already cold and nothing has been written since.
    AlreadyCold,
    /// The doc has never been written to; there is nothing to archive.
    Empty,
    /// Another compaction or archive of this doc is running.
    Busy,
}

/// A snapshot in the object store (an archive or a history version).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Covers every update with seq <= this.
    pub seq: i64,
    pub size: u64,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotOutcome {
    /// A new history snapshot covering every update up to `seq`.
    Created { seq: i64 },
    /// Nothing changed since the latest snapshot at `seq`.
    Unchanged { seq: i64 },
    /// The doc has never been written to.
    Empty,
    /// Another compaction, archive or snapshot of this doc is running.
    Busy,
}

/// What `updates_since` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatesSince {
    Updates(Vec<StoredUpdate>),
    /// Updates after the requested seq were folded into a snapshot; reload with `load`.
    Compacted,
}

/// Summary row for listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocInfo {
    pub id: DocId,
    pub tier: Tier,
    /// Highest seq assigned (0 if never written).
    pub last_seq: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct DocStore {
    pool: PgPool,
    blobs: BlobStore,
}

struct DocRow {
    generation: Uuid,
    tier: Tier,
    cold_seq: Option<i64>,
    last_seq: i64,
}

struct Base {
    seq: i64,
    state: Option<Vec<u8>>,
    from_cold: bool,
}

impl DocStore {
    pub fn new(pool: PgPool, blobs: BlobStore) -> Self {
        Self { pool, blobs }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// Creates an empty doc. With `id = None` the server picks one.
    pub async fn create(&self, id: Option<DocId>) -> Result<DocId> {
        let id = id.unwrap_or_else(DocId::generate);
        let inserted = sqlx::query("insert into docs (id) values ($1) on conflict (id) do nothing")
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if inserted == 0 {
            return Err(StoreError::AlreadyExists(id));
        }
        Ok(id)
    }

    pub async fn exists(&self, id: &DocId) -> Result<bool> {
        Ok(
            sqlx::query_scalar::<_, bool>("select exists (select 1 from docs where id = $1)")
                .bind(id.as_str())
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn info(&self, id: &DocId) -> Result<DocInfo> {
        let row: Option<InfoRow> = sqlx::query_as(INFO_SELECT_BY_ID)
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.ok_or_else(|| StoreError::NotFound(id.clone()))?
            .try_into()
    }

    /// Docs ordered by id, starting after `after`. At most `limit` (capped at 1000).
    pub async fn list(&self, after: Option<&DocId>, limit: u32) -> Result<Vec<DocInfo>> {
        let rows: Vec<InfoRow> = sqlx::query_as(INFO_SELECT_PAGE)
            .bind(after.map(DocId::as_str).unwrap_or(""))
            .bind(i64::from(limit.min(1000)))
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(TryInto::try_into).collect()
    }

    /// Deletes a doc and all its data. Returns false if it did not exist.
    ///
    /// Postgres goes first. If the object-store cleanup then fails, the leftover snapshots
    /// belong to a generation no doc row refers to, so a re-created doc with the same id can
    /// never see them; they are only garbage.
    pub async fn delete(&self, id: &DocId) -> Result<bool> {
        let generation: Option<Uuid> =
            sqlx::query_scalar("delete from docs where id = $1 returning generation")
                .bind(id.as_str())
                .fetch_optional(&self.pool)
                .await?;
        let Some(generation) = generation else {
            return Ok(false);
        };
        self.blobs
            .delete_prefix(&generation_prefix(id, generation))
            .await?;
        Ok(true)
    }

    /// Durably appends updates. Every update is validated first; if any is invalid, nothing
    /// is stored. Returns the seqs assigned, or `None` when `updates` is empty.
    pub async fn append<U: AsRef<[u8]>>(
        &self,
        id: &DocId,
        updates: &[U],
        origin: Option<&str>,
    ) -> Result<Option<RangeInclusive<i64>>> {
        if updates.is_empty() {
            return Ok(None);
        }
        for u in updates {
            yjs::validate_update(u.as_ref())?;
        }
        let n = updates.len() as i64;

        let mut tx = self.pool.begin().await?;
        let first: Option<i64> = sqlx::query_scalar(
            "update docs set next_seq = next_seq + $2, updated_at = now()
             where id = $1 returning next_seq - $2",
        )
        .bind(id.as_str())
        .bind(n)
        .fetch_optional(&mut *tx)
        .await?;
        let first = first.ok_or_else(|| StoreError::NotFound(id.clone()))?;

        let seqs: Vec<i64> = (first..first + n).collect();
        let payloads: Vec<&[u8]> = updates.iter().map(AsRef::as_ref).collect();
        sqlx::query(
            "insert into doc_updates (doc_id, seq, payload, origin)
             select $1, s, p, $4 from unnest($2::bigint[], $3::bytea[]) as t(s, p)",
        )
        .bind(id.as_str())
        .bind(&seqs)
        .bind(&payloads)
        .bind(origin)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(Some(first..=first + n - 1))
    }

    /// Loads a consistent view of the doc: base snapshot (hot or cold) plus later updates.
    pub async fn load(&self, id: &DocId) -> Result<DocState> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("set transaction isolation level repeatable read, read only")
            .execute(&mut *tx)
            .await?;
        let row = doc_row(&mut tx, id).await?;
        let base = self.read_base(&mut tx, id, &row).await?;
        let updates = updates_after(&mut tx, id, base.seq).await?;
        tx.commit().await?;

        Ok(DocState {
            id: id.clone(),
            base_seq: base.seq,
            base: base.state,
            updates,
            last_seq: row.last_seq,
        })
    }

    /// Updates with seq > `after`, or `Compacted` if some of them now live only in a snapshot.
    pub async fn updates_since(&self, id: &DocId, after: i64) -> Result<UpdatesSince> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("set transaction isolation level repeatable read, read only")
            .execute(&mut *tx)
            .await?;
        let row = doc_row(&mut tx, id).await?;
        let base_seq = hot_snapshot_seq(&mut tx, id)
            .await?
            .max(row.cold_seq)
            .unwrap_or(0);
        if after < base_seq {
            return Ok(UpdatesSince::Compacted);
        }
        let updates = updates_after(&mut tx, id, after).await?;
        tx.commit().await?;
        Ok(UpdatesSince::Updates(updates))
    }

    /// Folds the base and all updates after it into a new hot snapshot, then drops the rows
    /// it covers.
    pub async fn compact(&self, id: &DocId) -> Result<CompactOutcome> {
        let mut tx = self.pool.begin().await?;
        if !try_doc_lock(&mut tx, id).await? {
            return Ok(CompactOutcome::Busy);
        }
        let row = doc_row(&mut tx, id).await?;
        let base = self.read_base(&mut tx, id, &row).await?;
        let updates = updates_after(&mut tx, id, base.seq).await?;
        let Some(last) = updates.last() else {
            return Ok(CompactOutcome::NothingToDo);
        };
        let seq = last.seq;
        let snap = yjs::fold(
            base.state.as_deref(),
            updates.iter().map(|u| u.payload.as_slice()),
        )?;

        sqlx::query(
            "insert into doc_snapshots (doc_id, seq, state, state_vector) values ($1, $2, $3, $4)",
        )
        .bind(id.as_str())
        .bind(seq)
        .bind(&snap.state)
        .bind(&snap.state_vector)
        .execute(&mut *tx)
        .await?;
        drop_covered(&mut tx, id, seq).await?;
        sqlx::query("update docs set tier = 'hot' where id = $1")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        tracing::debug!(doc = %id, seq, folded = updates.len(), "compacted");
        Ok(CompactOutcome::Compacted {
            seq,
            folded: updates.len(),
        })
    }

    /// Writes the doc's full state to the object store, then drops every hot row it covers.
    ///
    /// The object is written before the Postgres rows are deleted, so a crash in between
    /// leaves a duplicate, never a loss. Snapshot keys contain the seq and the doc's
    /// generation and are never reused, so a retry after such a crash finds the same key and
    /// moves on.
    pub async fn archive(&self, id: &DocId) -> Result<ArchiveOutcome> {
        let mut tx = self.pool.begin().await?;
        if !try_doc_lock(&mut tx, id).await? {
            return Ok(ArchiveOutcome::Busy);
        }
        let row = doc_row(&mut tx, id).await?;
        let base = self.read_base(&mut tx, id, &row).await?;
        let updates = updates_after(&mut tx, id, base.seq).await?;

        if updates.is_empty() {
            if base.from_cold {
                return Ok(ArchiveOutcome::AlreadyCold);
            }
            if base.state.is_none() {
                return Ok(ArchiveOutcome::Empty);
            }
        }
        let seq = updates.last().map_or(base.seq, |u| u.seq);
        let state = if updates.is_empty() {
            // Base is a hot snapshot with nothing after it: upload as-is.
            base.state.unwrap_or_default()
        } else {
            yjs::fold(
                base.state.as_deref(),
                updates.iter().map(|u| u.payload.as_slice()),
            )?
            .state
        };

        let key = snapshot_key(id, row.generation, seq);
        if !self.blobs.put_if_absent(&key, Bytes::from(state)).await? {
            tracing::info!(doc = %id, seq, "cold snapshot already present, reusing it");
        }

        sqlx::query(
            "update docs set tier = 'cold', cold_seq = $2,
                history_seq = greatest(history_seq, $2), history_at = now()
             where id = $1",
        )
        .bind(id.as_str())
        .bind(seq)
        .execute(&mut *tx)
        .await?;
        sqlx::query("delete from doc_snapshots where doc_id = $1 and seq <= $2")
            .bind(id.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        sqlx::query("delete from doc_updates where doc_id = $1 and seq <= $2")
            .bind(id.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        tracing::debug!(doc = %id, seq, "archived");
        Ok(ArchiveOutcome::Archived { seq })
    }

    /// Writes the doc's current state to the object store as a history version, without
    /// changing anything in Postgres except the doc's `history_seq`.
    pub async fn snapshot(&self, id: &DocId) -> Result<SnapshotOutcome> {
        let mut tx = self.pool.begin().await?;
        if !try_doc_lock(&mut tx, id).await? {
            return Ok(SnapshotOutcome::Busy);
        }
        let row = doc_row(&mut tx, id).await?;
        if row.last_seq == 0 {
            return Ok(SnapshotOutcome::Empty);
        }
        let history_seq: Option<i64> =
            sqlx::query_scalar("select history_seq from docs where id = $1")
                .bind(id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        if history_seq == Some(row.last_seq) {
            return Ok(SnapshotOutcome::Unchanged { seq: row.last_seq });
        }
        let base = self.read_base(&mut tx, id, &row).await?;
        let updates = updates_after(&mut tx, id, base.seq).await?;
        let seq = updates.last().map_or(base.seq, |u| u.seq);
        let state = if updates.is_empty() {
            base.state.unwrap_or_default()
        } else {
            yjs::fold(
                base.state.as_deref(),
                updates.iter().map(|u| u.payload.as_slice()),
            )?
            .state
        };
        self.blobs
            .put_if_absent(&snapshot_key(id, row.generation, seq), Bytes::from(state))
            .await?;
        sqlx::query("update docs set history_seq = $2, history_at = now() where id = $1")
            .bind(id.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(SnapshotOutcome::Created { seq })
    }

    /// Snapshots in the object store (history versions and archives), newest first.
    pub async fn list_snapshots(&self, id: &DocId) -> Result<Vec<SnapshotInfo>> {
        let mut conn = self.pool.acquire().await?;
        let row = doc_row(&mut conn, id).await?;
        drop(conn);
        let prefix = Path::from(format!("docs/{id}/{}/snapshots", row.generation));
        let mut out: Vec<SnapshotInfo> = self
            .blobs
            .list_meta(&prefix)
            .await?
            .into_iter()
            .filter_map(|m| {
                let seq = m.location.filename()?.strip_suffix(".ybin")?.parse().ok()?;
                Some(SnapshotInfo {
                    seq,
                    size: m.size,
                    created_at_ms: m.last_modified.timestamp_millis(),
                })
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.seq));
        Ok(out)
    }

    /// One snapshot's state (a v1 update), or `None` if there is none at `seq`.
    pub async fn get_snapshot(&self, id: &DocId, seq: i64) -> Result<Option<Vec<u8>>> {
        let mut conn = self.pool.acquire().await?;
        let row = doc_row(&mut conn, id).await?;
        drop(conn);
        Ok(self
            .blobs
            .get(&snapshot_key(id, row.generation, seq))
            .await?
            .map(|b| b.to_vec()))
    }

    /// Deletes all but the newest `keep` snapshots. The one the doc's cold base points at
    /// is never deleted. Returns how many were deleted, or `None` if the doc was busy.
    pub async fn prune_snapshots(&self, id: &DocId, keep: usize) -> Result<Option<usize>> {
        let mut tx = self.pool.begin().await?;
        if !try_doc_lock(&mut tx, id).await? {
            return Ok(None);
        }
        let row = doc_row(&mut tx, id).await?;
        let snapshots = self.list_snapshots(id).await?;
        let mut deleted = 0;
        for snap in snapshots.iter().skip(keep) {
            if Some(snap.seq) == row.cold_seq {
                continue;
            }
            self.blobs
                .delete(&snapshot_key(id, row.generation, snap.seq))
                .await?;
            deleted += 1;
        }
        tx.commit().await?;
        Ok(Some(deleted))
    }

    /// Docs with data still in Postgres and no writes for `idle`, oldest first.
    pub async fn archive_candidates(&self, idle: Duration, limit: u32) -> Result<Vec<DocId>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "select id from docs
             where updated_at < now() - make_interval(secs => $1)
               and ((tier = 'hot' and next_seq > 1)
                    or (tier = 'cold' and next_seq - 1 > coalesce(cold_seq, 0)))
             order by updated_at
             limit $2",
        )
        .bind(idle.as_secs_f64())
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().filter_map(|i| DocId::new(i).ok()).collect())
    }

    /// Docs changed since their latest snapshot, whose latest snapshot is older than
    /// `interval` (or that have none), least recently snapshotted first.
    pub async fn history_candidates(&self, interval: Duration, limit: u32) -> Result<Vec<DocId>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "select id from docs
             where next_seq - 1 > coalesce(history_seq, 0)
               and (history_at is null or history_at < now() - make_interval(secs => $1))
             order by history_at nulls first
             limit $2",
        )
        .bind(interval.as_secs_f64())
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().filter_map(|i| DocId::new(i).ok()).collect())
    }

    /// The doc's tier, or `NotFound`.
    pub async fn tier(&self, id: &DocId) -> Result<Tier> {
        let mut conn = self.pool.acquire().await?;
        Ok(doc_row(&mut conn, id).await?.tier)
    }

    async fn read_base(&self, conn: &mut PgConnection, id: &DocId, row: &DocRow) -> Result<Base> {
        let hot: Option<(i64, Vec<u8>)> = sqlx::query_as(
            "select seq, state from doc_snapshots where doc_id = $1 order by seq desc limit 1",
        )
        .bind(id.as_str())
        .fetch_optional(&mut *conn)
        .await?;
        let cold_seq = row.cold_seq.unwrap_or(0);

        match hot {
            Some((seq, state)) if seq >= cold_seq => Ok(Base {
                seq,
                state: Some(state),
                from_cold: false,
            }),
            _ if row.cold_seq.is_some() => {
                let key = snapshot_key(id, row.generation, cold_seq);
                let state = self
                    .blobs
                    .get(&key)
                    .await?
                    .ok_or_else(|| StoreError::Corrupt {
                        doc: id.clone(),
                        reason: format!("cold snapshot {key} is missing"),
                    })?;
                Ok(Base {
                    seq: cold_seq,
                    state: Some(state.to_vec()),
                    from_cold: true,
                })
            }
            _ => Ok(Base {
                seq: 0,
                state: None,
                from_cold: false,
            }),
        }
    }
}

type InfoRow = (String, String, i64, i64, i64);

const INFO_SELECT_BY_ID: &str = "select id, tier, next_seq - 1,
    (extract(epoch from created_at) * 1000)::bigint,
    (extract(epoch from updated_at) * 1000)::bigint
    from docs where id = $1";
const INFO_SELECT_PAGE: &str = "select id, tier, next_seq - 1,
    (extract(epoch from created_at) * 1000)::bigint,
    (extract(epoch from updated_at) * 1000)::bigint
    from docs where id > $1 order by id limit $2";

impl TryFrom<InfoRow> for DocInfo {
    type Error = StoreError;
    fn try_from((id, tier, last_seq, created, updated): InfoRow) -> Result<Self> {
        // Ids are validated on the way in; a bad one here means the table was edited by hand.
        let id = DocId::new(id).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
        Ok(DocInfo {
            id,
            tier: if tier == "cold" {
                Tier::Cold
            } else {
                Tier::Hot
            },
            last_seq,
            created_at_ms: created,
            updated_at_ms: updated,
        })
    }
}

/// Object-store prefix for everything belonging to one incarnation of a doc.
pub fn generation_prefix(id: &DocId, generation: Uuid) -> Path {
    Path::from(format!("docs/{id}/{generation}"))
}

/// Object-store key for a cold snapshot. Zero-padded so keys list in seq order.
pub fn snapshot_key(id: &DocId, generation: Uuid, seq: i64) -> Path {
    Path::from(format!("docs/{id}/{generation}/snapshots/{seq:020}.ybin"))
}

async fn doc_row(conn: &mut PgConnection, id: &DocId) -> Result<DocRow> {
    let row: Option<(Uuid, String, Option<i64>, i64)> =
        sqlx::query_as("select generation, tier, cold_seq, next_seq - 1 from docs where id = $1")
            .bind(id.as_str())
            .fetch_optional(conn)
            .await?;
    let (generation, tier, cold_seq, last_seq) =
        row.ok_or_else(|| StoreError::NotFound(id.clone()))?;
    Ok(DocRow {
        generation,
        tier: if tier == "cold" {
            Tier::Cold
        } else {
            Tier::Hot
        },
        cold_seq,
        last_seq,
    })
}

async fn hot_snapshot_seq(conn: &mut PgConnection, id: &DocId) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("select max(seq) from doc_snapshots where doc_id = $1")
            .bind(id.as_str())
            .fetch_one(conn)
            .await?,
    )
}

async fn updates_after(
    conn: &mut PgConnection,
    id: &DocId,
    after: i64,
) -> Result<Vec<StoredUpdate>> {
    let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "select seq, payload from doc_updates where doc_id = $1 and seq > $2 order by seq",
    )
    .bind(id.as_str())
    .bind(after)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(seq, payload)| StoredUpdate { seq, payload })
        .collect())
}

/// Deletes the hot rows a new snapshot at `seq` makes redundant.
async fn drop_covered(conn: &mut PgConnection, id: &DocId, seq: i64) -> Result<()> {
    sqlx::query("delete from doc_snapshots where doc_id = $1 and seq < $2")
        .bind(id.as_str())
        .bind(seq)
        .execute(&mut *conn)
        .await?;
    sqlx::query("delete from doc_updates where doc_id = $1 and seq <= $2")
        .bind(id.as_str())
        .bind(seq)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Per-doc lock for compaction and archiving, released when the transaction ends.
async fn try_doc_lock(conn: &mut PgConnection, id: &DocId) -> Result<bool> {
    Ok(
        sqlx::query_scalar("select pg_try_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("crdt-store/doc/{id}"))
            .fetch_one(conn)
            .await?,
    )
}
