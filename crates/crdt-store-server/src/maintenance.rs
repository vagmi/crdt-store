//! Background maintenance: archive idle docs to the object store, take history snapshots of
//! changed docs, and prune old snapshots.
//!
//! Every step is safe to run from several places at once (and from several servers later):
//! `DocStore` takes a per-doc try-lock, and a doc that is busy is simply picked up next round.

use std::time::Duration;

use crdt_store_core::{ArchiveOutcome, DocId, SnapshotOutcome};
use tokio::task::JoinHandle;

use crate::registry::Registry;

/// Docs handled per kind of work per round, so one round never runs unbounded.
const BATCH: u32 = 100;

#[derive(Debug, Clone)]
pub struct MaintenanceConfig {
    /// Time between rounds. `None` disables the task.
    pub interval: Option<Duration>,
    /// Archive docs with no writes for this long. `None` disables archiving.
    pub archive_after: Option<Duration>,
    /// Snapshot changed docs at most this often. `None` disables history snapshots.
    pub history_every: Option<Duration>,
    /// Keep at most this many snapshots per doc (0 = keep all). The archived base is always
    /// kept on top of these.
    pub history_keep: usize,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            interval: Some(Duration::from_secs(60)),
            archive_after: Some(Duration::from_secs(7 * 24 * 3600)),
            history_every: Some(Duration::from_secs(3600)),
            history_keep: 0,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub archived: usize,
    pub snapshotted: usize,
    pub pruned: usize,
    /// Docs skipped because they were open or locked; they are retried next round.
    pub skipped: usize,
    pub errors: usize,
}

pub fn spawn(registry: Registry, cfg: MaintenanceConfig) -> Option<JoinHandle<()>> {
    let interval = cfg.interval?;
    Some(tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let report = run_once(&registry, &cfg).await;
            if report != Report::default() {
                tracing::info!(?report, "maintenance round");
            }
        }
    }))
}

pub async fn run_once(registry: &Registry, cfg: &MaintenanceConfig) -> Report {
    let mut report = Report::default();
    let store = registry.store();

    if let Some(idle) = cfg.archive_after {
        match store.archive_candidates(idle, BATCH).await {
            Ok(ids) => {
                for id in ids {
                    // An open doc is not idle in any useful sense; leave it hot.
                    if registry.is_active(&id) {
                        report.skipped += 1;
                        continue;
                    }
                    match store.archive(&id).await {
                        Ok(ArchiveOutcome::Archived { seq }) => {
                            tracing::debug!(doc = %id, seq, "archived");
                            report.archived += 1;
                        }
                        Ok(ArchiveOutcome::Busy) => report.skipped += 1,
                        Ok(_) => {}
                        Err(e) => error(&mut report, &id, "archive", e),
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "listing archive candidates failed");
                report.errors += 1;
            }
        }
    }

    if let Some(every) = cfg.history_every {
        match store.history_candidates(every, BATCH).await {
            Ok(ids) => {
                for id in ids {
                    match store.snapshot(&id).await {
                        Ok(SnapshotOutcome::Created { seq }) => {
                            tracing::debug!(doc = %id, seq, "history snapshot");
                            report.snapshotted += 1;
                            if cfg.history_keep > 0 {
                                match store.prune_snapshots(&id, cfg.history_keep).await {
                                    Ok(Some(n)) => report.pruned += n,
                                    Ok(None) => report.skipped += 1,
                                    Err(e) => error(&mut report, &id, "prune", e),
                                }
                            }
                        }
                        Ok(SnapshotOutcome::Busy) => report.skipped += 1,
                        Ok(_) => {}
                        Err(e) => error(&mut report, &id, "snapshot", e),
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "listing history candidates failed");
                report.errors += 1;
            }
        }
    }

    report
}

fn error(report: &mut Report, id: &DocId, what: &str, e: impl std::fmt::Display) {
    tracing::warn!(doc = %id, error = %e, "{what} failed");
    report.errors += 1;
}
