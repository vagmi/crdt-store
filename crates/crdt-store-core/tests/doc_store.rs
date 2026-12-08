//! DocStore against the Postgres in `DATABASE_URL` (a throwaway database per test) and an
//! in-memory object store.

use std::sync::Arc;

use crdt_store_core::{
    ArchiveOutcome, BlobStore, CompactOutcome, DocId, DocStore, StoreError, Tier, UpdatesSince, yjs,
};
use object_store::{memory::InMemory, path::Path};
use rand::{Rng, SeedableRng, rngs::StdRng, seq::SliceRandom};
use sqlx::PgPool;
use yrs::{
    Doc, GetString, ReadTxn, StateVector, Text, TextRef, Transact, Update,
    updates::decoder::Decode, updates::encoder::Encode,
};

fn store(pool: PgPool) -> DocStore {
    let blobs =
        BlobStore::with_location(Arc::new(InMemory::new()), Path::from("test"), "mem".into());
    DocStore::new(pool, blobs)
}

fn id(s: &str) -> DocId {
    DocId::new(s).unwrap()
}

/// A simulated editor: its own yrs doc with a shared text.
struct Client {
    doc: Doc,
    text: TextRef,
}

impl Client {
    fn new(client_id: u64) -> Self {
        let doc = Doc::with_client_id(client_id);
        let text = doc.get_or_insert_text("t");
        Self { doc, text }
    }

    /// Makes a random local edit and returns the v1 update it produced.
    fn edit(&self, rng: &mut StdRng) -> Vec<u8> {
        let mut txn = self.doc.transact_mut();
        let before = txn.state_vector();
        let len = self.text.len(&txn);
        if len > 0 && rng.random_bool(0.35) {
            let at = rng.random_range(0..len);
            let n = rng.random_range(1..=(len - at).min(4));
            self.text.remove_range(&mut txn, at, n);
        } else {
            let at = rng.random_range(0..=len);
            let chunk: String = (0..rng.random_range(1..4))
                .map(|_| rng.random_range(b'a'..=b'z') as char)
                .collect();
            self.text.insert(&mut txn, at, &chunk);
        }
        txn.encode_state_as_update_v1(&before)
    }

    fn receive(&self, update: &[u8]) {
        self.doc
            .transact_mut()
            .apply_update(Update::decode_v1(update).unwrap())
            .unwrap();
    }

    fn state(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }
}

fn text_of(doc: &Doc) -> String {
    let text = doc.get_or_insert_text("t");
    text.get_string(&doc.transact())
}

fn sv_of(doc: &Doc) -> Vec<u8> {
    doc.transact().state_vector().encode_v1()
}

/// Checks the storage guarantee after `delivered[..sent]` has been appended:
///
/// 1. Nothing is lost: the stored state plus the not-yet-delivered updates converges to
///    exactly what applying every update directly gives.
/// 2. When no update is waiting on a missing dependency, the stored doc equals the direct
///    application of what was delivered.
///
/// (2) is not checked while updates are pending: re-encoding a doc with pending updates
/// (which compaction does) folds their delete sets in, so the *visible* text may differ until
/// the missing dependencies arrive. Both sides still converge; see `yjs::fold`.
async fn assert_matches(
    store: &DocStore,
    doc: &DocId,
    delivered: &[Vec<u8>],
    sent: usize,
    ctx: &str,
) {
    let stored = store.load(doc).await.unwrap().snapshot().unwrap().state;

    let truth = yjs::build_doc(None, delivered.iter().map(Vec::as_slice)).unwrap();
    let completed =
        yjs::build_doc(Some(&stored), delivered[sent..].iter().map(Vec::as_slice)).unwrap();
    assert_eq!(
        text_of(&completed),
        text_of(&truth),
        "information lost (text): {ctx}"
    );
    assert_eq!(
        sv_of(&completed),
        sv_of(&truth),
        "information lost (state vector): {ctx}"
    );

    let reference = yjs::build_doc(None, delivered[..sent].iter().map(Vec::as_slice)).unwrap();
    if !reference.transact().has_missing_updates() {
        let loaded = yjs::build_doc(Some(&stored), []).unwrap();
        assert_eq!(text_of(&loaded), text_of(&reference), "text differs: {ctx}");
        assert_eq!(
            sv_of(&loaded),
            sv_of(&reference),
            "state vector differs: {ctx}"
        );
    }
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn create_ids(pool: PgPool) {
    let store = store(pool);
    assert_eq!(
        store.create(Some(id("my-doc"))).await.unwrap(),
        id("my-doc")
    );
    assert!(matches!(
        store.create(Some(id("my-doc"))).await,
        Err(StoreError::AlreadyExists(_))
    ));
    let generated = store.create(None).await.unwrap();
    assert!(store.exists(&generated).await.unwrap());
    assert!(!store.exists(&id("nope")).await.unwrap());
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn append_assigns_contiguous_seqs(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("d"))).await.unwrap();
    let c = Client::new(1);
    let mut rng = StdRng::seed_from_u64(1);

    let a: Vec<_> = (0..3).map(|_| c.edit(&mut rng)).collect();
    let b: Vec<_> = (0..2).map(|_| c.edit(&mut rng)).collect();
    assert_eq!(
        store.append(&d, &a, Some("conn-1")).await.unwrap(),
        Some(1..=3)
    );
    assert_eq!(store.append(&d, &b, None).await.unwrap(), Some(4..=5));
    assert_eq!(store.append::<Vec<u8>>(&d, &[], None).await.unwrap(), None);

    let state = store.load(&d).await.unwrap();
    assert_eq!(state.last_seq, 5);
    assert_eq!(
        state.updates.iter().map(|u| u.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(text_of(&state.build_doc().unwrap()), text_of(&c.doc));
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn invalid_update_stores_nothing(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("d"))).await.unwrap();
    let good = Client::new(1).edit(&mut StdRng::seed_from_u64(1));
    let err = store
        .append(&d, &[good, vec![0xff, 0xff, 0xff]], None)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidUpdate(_)), "{err}");
    assert_eq!(store.load(&d).await.unwrap().last_seq, 0);

    assert!(matches!(
        store.append(&id("missing"), &[vec![0u8, 0]], None).await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn compact_and_archive_lifecycle(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("d"))).await.unwrap();
    let c = Client::new(1);
    let mut rng = StdRng::seed_from_u64(7);
    let mut all = Vec::new();

    assert_eq!(
        store.compact(&d).await.unwrap(),
        CompactOutcome::NothingToDo
    );
    assert_eq!(store.archive(&d).await.unwrap(), ArchiveOutcome::Empty);

    let batch: Vec<_> = (0..5).map(|_| c.edit(&mut rng)).collect();
    store.append(&d, &batch, None).await.unwrap();
    all.extend(batch);
    assert_eq!(
        store.compact(&d).await.unwrap(),
        CompactOutcome::Compacted { seq: 5, folded: 5 }
    );
    assert_eq!(
        store.updates_since(&d, 2).await.unwrap(),
        UpdatesSince::Compacted
    );
    assert_eq!(
        store.updates_since(&d, 5).await.unwrap(),
        UpdatesSince::Updates(vec![])
    );

    // Archive a hot snapshot with nothing after it.
    assert_eq!(
        store.archive(&d).await.unwrap(),
        ArchiveOutcome::Archived { seq: 5 }
    );
    assert_eq!(
        store.archive(&d).await.unwrap(),
        ArchiveOutcome::AlreadyCold
    );
    assert_eq!(store.tier(&d).await.unwrap(), Tier::Cold);
    assert_matches(&store, &d, &all, all.len(), "after archive").await;

    let hot_rows: i64 = sqlx::query_scalar(
        "select (select count(*) from doc_updates) + (select count(*) from doc_snapshots)",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(hot_rows, 0, "archive must leave no hot rows behind");

    // Writing to a cold doc: loads cold base + new updates; compaction brings it back hot.
    let batch: Vec<_> = (0..3).map(|_| c.edit(&mut rng)).collect();
    store.append(&d, &batch, None).await.unwrap();
    all.extend(batch);
    assert_matches(&store, &d, &all, all.len(), "cold + new updates").await;
    assert_eq!(
        store.compact(&d).await.unwrap(),
        CompactOutcome::Compacted { seq: 8, folded: 3 }
    );
    assert_eq!(store.tier(&d).await.unwrap(), Tier::Hot);
    assert_matches(&store, &d, &all, all.len(), "re-compacted").await;
    assert_eq!(
        text_of(&store.load(&d).await.unwrap().build_doc().unwrap()),
        text_of(&c.doc)
    );
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn delete_removes_cold_data_and_recreate_starts_fresh(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("d"))).await.unwrap();
    let c = Client::new(1);
    store
        .append(&d, &[c.edit(&mut StdRng::seed_from_u64(3))], None)
        .await
        .unwrap();
    store.archive(&d).await.unwrap();
    assert_eq!(
        store
            .blobs()
            .list(&Path::from("docs/d"))
            .await
            .unwrap()
            .len(),
        1
    );

    assert!(store.delete(&d).await.unwrap());
    assert!(!store.delete(&d).await.unwrap());
    assert!(
        store
            .blobs()
            .list(&Path::from("docs/d"))
            .await
            .unwrap()
            .is_empty()
    );

    store.create(Some(id("d"))).await.unwrap();
    let state = store.load(&d).await.unwrap();
    assert_eq!(
        (state.base, state.updates.len(), state.last_seq),
        (None, 0, 0)
    );
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn missing_cold_snapshot_is_reported(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("d"))).await.unwrap();
    store
        .append(
            &d,
            &[Client::new(1).edit(&mut StdRng::seed_from_u64(3))],
            None,
        )
        .await
        .unwrap();
    store.archive(&d).await.unwrap();
    store
        .blobs()
        .delete_prefix(&Path::from("docs/d"))
        .await
        .unwrap();
    assert!(matches!(
        store.load(&d).await,
        Err(StoreError::Corrupt { .. })
    ));
}

/// Random edits from several clients, delivered out of order, with appends, compactions,
/// archives and reloads interleaved at random. Whatever the interleaving, the stored doc
/// must equal the delivered updates folded from scratch, and at the end every client's
/// view.
#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn random_histories_survive_compaction_and_archive(pool: PgPool) {
    let store = store(pool);

    for seed in 0..30u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let d = store
            .create(Some(id(&format!("doc-{seed}"))))
            .await
            .unwrap();
        let (produced, delivered) = history(seed);

        let mut sent = 0;
        while sent < delivered.len() {
            let n = rng.random_range(1..=5).min(delivered.len() - sent);
            store
                .append(&d, &delivered[sent..sent + n], None)
                .await
                .unwrap();
            sent += n;

            match rng.random_range(0..10) {
                0..=2 => {
                    store.compact(&d).await.unwrap();
                }
                3 | 4 => {
                    store.archive(&d).await.unwrap();
                }
                5..=7 => {
                    assert_matches(
                        &store,
                        &d,
                        &delivered,
                        sent,
                        &format!("seed {seed}, {sent} sent"),
                    )
                    .await;
                }
                _ => {}
            }
        }

        assert_matches(
            &store,
            &d,
            &delivered,
            delivered.len(),
            &format!("seed {seed}, final"),
        )
        .await;
        assert_eq!(
            store.load(&d).await.unwrap().last_seq,
            delivered.len() as i64
        );

        // Every update delivered, so nothing is pending: the server's doc must equal what
        // the clients converge to once they exchange everything.
        let truth = yjs::build_doc(None, produced.iter().map(Vec::as_slice)).unwrap();
        let server = store.load(&d).await.unwrap().build_doc().unwrap();
        assert!(
            !server.transact().has_missing_updates(),
            "seed {seed}: still pending"
        );
        assert_eq!(
            text_of(&server),
            text_of(&truth),
            "seed {seed}: diverged from clients"
        );
    }
}

/// Writers append while compaction and archiving run concurrently on the same doc.
#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn concurrent_appends_compaction_and_archive(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("busy"))).await.unwrap();
    const WRITERS: u64 = 4;
    const EDITS: usize = 40;

    let mut writers = Vec::new();
    for w in 0..WRITERS {
        let (store, d) = (store.clone(), d.clone());
        writers.push(tokio::spawn(async move {
            let client = Client::new(100 + w);
            let mut rng = StdRng::seed_from_u64(w);
            let mut mine = Vec::new();
            for _ in 0..EDITS {
                let u = client.edit(&mut rng);
                store.append(&d, &[&u], None).await.unwrap();
                mine.push(u);
                tokio::task::yield_now().await;
            }
            mine
        }));
    }

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut maintainers = Vec::new();
    for m in 0..2 {
        let (store, d, done) = (store.clone(), d.clone(), done.clone());
        maintainers.push(tokio::spawn(async move {
            let (mut compacted, mut archived, mut busy) = (0, 0, 0);
            let mut round = m;
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                if round % 3 == 0 {
                    match store.archive(&d).await.unwrap() {
                        ArchiveOutcome::Archived { .. } => archived += 1,
                        ArchiveOutcome::Busy => busy += 1,
                        _ => {}
                    }
                } else {
                    match store.compact(&d).await.unwrap() {
                        CompactOutcome::Compacted { .. } => compacted += 1,
                        CompactOutcome::Busy => busy += 1,
                        _ => {}
                    }
                }
                round += 1;
                tokio::task::yield_now().await;
            }
            (compacted, archived, busy)
        }));
    }

    let mut all = Vec::new();
    for w in writers {
        all.extend(w.await.unwrap());
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut stats = (0, 0, 0);
    for m in maintainers {
        let (c, a, b) = m.await.unwrap();
        stats = (stats.0 + c, stats.1 + a, stats.2 + b);
    }
    println!(
        "compacted {}, archived {}, busy {}",
        stats.0, stats.1, stats.2
    );
    assert!(stats.0 + stats.1 > 0, "maintenance never ran concurrently");

    let state = store.load(&d).await.unwrap();
    assert_eq!(state.last_seq, WRITERS as i64 * EDITS as i64);
    assert_matches(&store, &d, &all, all.len(), "after concurrent run").await;
}

/// Random edits from three clients that occasionally sync, so their edits interleave.
/// Returns (produced in authoring order, delivered in a perturbed order) — the perturbation
/// makes some updates reach the server before their dependencies.
fn history(seed: u64) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut rng = StdRng::seed_from_u64(seed ^ 0x5eed);
    let clients: Vec<Client> = (1..=3).map(Client::new).collect();
    let mut produced = Vec::new();
    for _ in 0..rng.random_range(10..60) {
        let i = rng.random_range(0..clients.len());
        if rng.random_bool(0.3) {
            let j = rng.random_range(0..clients.len());
            let s = clients[j].state();
            clients[i].receive(&s);
        }
        produced.push(clients[i].edit(&mut rng));
    }
    let mut delivered = produced.clone();
    for k in 1..delivered.len() {
        if rng.random_bool(0.25) {
            delivered.swap(k - 1, k);
        }
    }
    if rng.random_bool(0.2) {
        delivered.shuffle(&mut rng);
    }
    (produced, delivered)
}

/// No database: successive folds (as successive compactions do) never lose information,
/// and match direct application exactly whenever nothing is pending. Many more seeds than
/// the database test can afford.
#[test]
fn repeated_folds_preserve_information() {
    for seed in 0..1000u64 {
        let (produced, delivered) = history(seed);
        let truth = yjs::build_doc(None, produced.iter().map(Vec::as_slice)).unwrap();
        let mut rng = StdRng::seed_from_u64(seed);
        let mut state: Option<Vec<u8>> = None;
        let mut sent = 0;
        while sent < delivered.len() {
            let n = rng.random_range(1..=5).min(delivered.len() - sent);
            let snap = yjs::fold(
                state.as_deref(),
                delivered[sent..sent + n].iter().map(Vec::as_slice),
            )
            .unwrap();
            sent += n;

            let completed = yjs::build_doc(
                Some(&snap.state),
                delivered[sent..].iter().map(Vec::as_slice),
            )
            .unwrap();
            assert_eq!(
                text_of(&completed),
                text_of(&truth),
                "seed {seed}, sent {sent}: lost text"
            );
            assert_eq!(
                sv_of(&completed),
                sv_of(&truth),
                "seed {seed}, sent {sent}: lost state"
            );

            let reference =
                yjs::build_doc(None, delivered[..sent].iter().map(Vec::as_slice)).unwrap();
            if !reference.transact().has_missing_updates() {
                let folded = yjs::build_doc(Some(&snap.state), []).unwrap();
                assert_eq!(
                    text_of(&folded),
                    text_of(&reference),
                    "seed {seed}, sent {sent}"
                );
            }
            state = Some(snap.state);
        }
    }
}

/// Regression for the yrs pending-retry bug worked around in `yjs::build_doc`: seed 970's
/// delivery order leaves an update stuck pending in plain yrs although every dependency
/// has arrived.
#[test]
fn stuck_pending_updates_are_integrated() {
    let (produced, delivered) = history(970);
    let truth = yjs::build_doc(None, produced.iter().map(Vec::as_slice)).unwrap();

    let plain = Doc::new();
    for u in &delivered {
        plain
            .transact_mut()
            .apply_update(Update::decode_v1(u).unwrap())
            .unwrap();
    }
    let still_buggy = plain.transact().has_missing_updates();

    let repaired = yjs::build_doc(None, delivered.iter().map(Vec::as_slice)).unwrap();
    assert!(!repaired.transact().has_missing_updates());
    assert_eq!(text_of(&repaired), text_of(&truth));
    if !still_buggy {
        println!("yrs no longer leaves this update pending; the workaround may be removable");
    }
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn info_and_list(pool: PgPool) {
    let store = store(pool);
    for name in ["b", "a", "c"] {
        store.create(Some(id(name))).await.unwrap();
    }
    store
        .append(
            &id("b"),
            &[Client::new(1).edit(&mut StdRng::seed_from_u64(1))],
            None,
        )
        .await
        .unwrap();

    let b = store.info(&id("b")).await.unwrap();
    assert_eq!((b.tier, b.last_seq), (Tier::Hot, 1));
    assert!(b.updated_at_ms >= b.created_at_ms && b.created_at_ms > 0);
    assert!(matches!(
        store.info(&id("zz")).await,
        Err(StoreError::NotFound(_))
    ));

    let page = store.list(None, 2).await.unwrap();
    assert_eq!(
        page.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let rest = store.list(Some(&page[1].id), 10).await.unwrap();
    assert_eq!(
        rest.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["c"]
    );
}

async fn append_text(
    store: &DocStore,
    d: &DocId,
    c: &Client,
    rng: &mut StdRng,
    n: usize,
) -> Vec<Vec<u8>> {
    let batch: Vec<_> = (0..n).map(|_| c.edit(rng)).collect();
    store.append(d, &batch, None).await.unwrap();
    batch
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn history_snapshots(pool: PgPool) {
    use crdt_store_core::SnapshotOutcome;
    let store = store(pool);
    let d = store.create(Some(id("h"))).await.unwrap();
    let c = Client::new(1);
    let mut rng = StdRng::seed_from_u64(11);

    assert_eq!(store.snapshot(&d).await.unwrap(), SnapshotOutcome::Empty);
    assert!(store.list_snapshots(&d).await.unwrap().is_empty());

    let mut all = append_text(&store, &d, &c, &mut rng, 3).await;
    assert_eq!(
        store.snapshot(&d).await.unwrap(),
        SnapshotOutcome::Created { seq: 3 }
    );
    assert_eq!(
        store.snapshot(&d).await.unwrap(),
        SnapshotOutcome::Unchanged { seq: 3 }
    );
    let v3 = text_of(&c.doc);

    all.extend(append_text(&store, &d, &c, &mut rng, 2).await);
    assert_eq!(
        store.snapshot(&d).await.unwrap(),
        SnapshotOutcome::Created { seq: 5 }
    );

    let list = store.list_snapshots(&d).await.unwrap();
    assert_eq!(
        list.iter().map(|s| s.seq).collect::<Vec<_>>(),
        [5, 3],
        "newest first"
    );
    assert!(list.iter().all(|s| s.size > 0 && s.created_at_ms > 0));

    // Each snapshot is the doc as of its seq.
    let snap3 = store.get_snapshot(&d, 3).await.unwrap().unwrap();
    assert_eq!(text_of(&yjs::build_doc(Some(&snap3), []).unwrap()), v3);
    assert_eq!(store.get_snapshot(&d, 4).await.unwrap(), None);

    // Snapshots leave the hot data alone.
    assert_eq!(store.tier(&d).await.unwrap(), Tier::Hot);
    assert_eq!(store.load(&d).await.unwrap().updates.len(), 5);
    assert_matches(&store, &d, &all, all.len(), "after snapshots").await;

    // Archiving at the same seq reuses the existing object.
    assert_eq!(
        store.archive(&d).await.unwrap(),
        ArchiveOutcome::Archived { seq: 5 }
    );
    assert_eq!(store.list_snapshots(&d).await.unwrap().len(), 2);
    assert_eq!(
        store.snapshot(&d).await.unwrap(),
        SnapshotOutcome::Unchanged { seq: 5 }
    );
    assert_matches(&store, &d, &all, all.len(), "after archive").await;
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn pruning_keeps_the_newest_and_the_cold_base(pool: PgPool) {
    let store = store(pool);
    let d = store.create(Some(id("p"))).await.unwrap();
    let c = Client::new(1);
    let mut rng = StdRng::seed_from_u64(12);
    let mut all = Vec::new();

    all.extend(append_text(&store, &d, &c, &mut rng, 2).await);
    store.archive(&d).await.unwrap(); // cold base at 2
    for _ in 0..3 {
        all.extend(append_text(&store, &d, &c, &mut rng, 2).await);
        store.snapshot(&d).await.unwrap(); // 4, 6, 8
    }
    let seqs = |s: Vec<crdt_store_core::SnapshotInfo>| s.iter().map(|s| s.seq).collect::<Vec<_>>();
    assert_eq!(seqs(store.list_snapshots(&d).await.unwrap()), [8, 6, 4, 2]);

    assert_eq!(store.prune_snapshots(&d, 1).await.unwrap(), Some(2));
    assert_eq!(
        seqs(store.list_snapshots(&d).await.unwrap()),
        [8, 2],
        "cold base kept"
    );
    assert_matches(&store, &d, &all, all.len(), "after prune").await;
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn maintenance_candidates(pool: PgPool) {
    use std::time::Duration;
    let store = store(pool);
    let c = Client::new(1);
    let mut rng = StdRng::seed_from_u64(13);
    let empty = store.create(Some(id("empty"))).await.unwrap();
    let busy = store.create(Some(id("busy"))).await.unwrap();
    append_text(&store, &busy, &c, &mut rng, 1).await;
    let zero = Duration::ZERO;

    // Never-written docs are never candidates.
    let archive = store.archive_candidates(zero, 10).await.unwrap();
    assert_eq!(archive, std::slice::from_ref(&busy));
    assert!(!archive.contains(&empty));
    assert!(
        store
            .archive_candidates(Duration::from_secs(3600), 10)
            .await
            .unwrap()
            .is_empty(),
        "not idle long enough"
    );
    assert_eq!(
        store.history_candidates(zero, 10).await.unwrap(),
        std::slice::from_ref(&busy)
    );

    // Archiving covers both.
    store.archive(&busy).await.unwrap();
    assert!(store.archive_candidates(zero, 10).await.unwrap().is_empty());
    assert!(store.history_candidates(zero, 10).await.unwrap().is_empty());

    // A write to a cold doc makes it a candidate again.
    append_text(&store, &busy, &c, &mut rng, 1).await;
    assert_eq!(
        store.archive_candidates(zero, 10).await.unwrap(),
        std::slice::from_ref(&busy)
    );
    assert_eq!(
        store.history_candidates(zero, 10).await.unwrap(),
        std::slice::from_ref(&busy)
    );
    // ...but not for history if the last snapshot is recent.
    store.snapshot(&busy).await.unwrap();
    append_text(&store, &busy, &c, &mut rng, 1).await;
    assert!(
        store
            .history_candidates(Duration::from_secs(3600), 10)
            .await
            .unwrap()
            .is_empty()
    );
}
