//! Round-trips an object through whatever backend the `CRDT_STORE_*` env vars configure
//! (GCS, S3, fs, memory). Ignored by default because it talks to a real store.
//!
//!     direnv exec . cargo test -p crdt-store-core --test object_store -- --ignored --nocapture

use bytes::Bytes;
use crdt_store_core::{BlobStore, StorageConfig};
use object_store::path::Path;

fn store() -> BlobStore {
    let config = StorageConfig::from_env().expect("CRDT_STORE_* env vars must be set");
    BlobStore::from_config(&config).unwrap()
}

#[tokio::test]
#[ignore = "talks to a real object store; run with --ignored"]
async fn object_store_round_trip() {
    let store = store();
    let check = store.check().await.unwrap();
    println!("{}: {check:?}", store.description());

    let key = Path::from(format!("test/{}", uuid::Uuid::new_v4()));
    store.put(&key, Bytes::from_static(b"hello")).await.unwrap();
    assert_eq!(
        store.get(&key).await.unwrap().as_deref(),
        Some(&b"hello"[..])
    );
    store.delete(&key).await.unwrap();
    assert_eq!(store.get(&key).await.unwrap(), None);
}

/// Archives a doc to the configured store, loads it back cold, writes to it again and
/// deletes it. Needs both DATABASE_URL and the CRDT_STORE_* vars.
#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
#[ignore = "talks to a real object store; run with --ignored"]
async fn cold_doc_round_trip(pool: sqlx::PgPool) {
    use crdt_store_core::{ArchiveOutcome, DocId, DocStore, Tier};
    use yrs::{GetString, ReadTxn, Text, Transact};

    let docs = DocStore::new(pool, store());
    let id = DocId::new(format!("it-{}", uuid::Uuid::new_v4())).unwrap();
    docs.create(Some(id.clone())).await.unwrap();

    let author = yrs::Doc::new();
    let text = author.get_or_insert_text("t");
    let edit = |s: &str| {
        let mut txn = author.transact_mut();
        let sv = txn.state_vector();
        let len = text.len(&txn);
        text.insert(&mut txn, len, s);
        txn.encode_state_as_update_v1(&sv)
    };
    let first = [edit("hello "), edit("cold ")];
    docs.append(&id, &first, None).await.unwrap();
    assert_eq!(
        docs.archive(&id).await.unwrap(),
        ArchiveOutcome::Archived { seq: 2 }
    );
    assert_eq!(docs.tier(&id).await.unwrap(), Tier::Cold);

    docs.append(&id, &[edit("world")], None).await.unwrap();
    let loaded = docs.load(&id).await.unwrap();
    assert_eq!(loaded.base_seq, 2);
    let doc = loaded.build_doc().unwrap();
    let t = doc.get_or_insert_text("t");
    assert_eq!(t.get_string(&doc.transact()), "hello cold world");

    // History: a snapshot after the new write, listed alongside the archive.
    assert_eq!(
        docs.snapshot(&id).await.unwrap(),
        crdt_store_core::SnapshotOutcome::Created { seq: 3 }
    );
    let seqs: Vec<i64> = docs
        .list_snapshots(&id)
        .await
        .unwrap()
        .iter()
        .map(|s| s.seq)
        .collect();
    assert_eq!(seqs, [3, 2]);
    let v2 = docs.get_snapshot(&id, 2).await.unwrap().unwrap();
    let old = crdt_store_core::yjs::build_doc(Some(&v2), []).unwrap();
    assert_eq!(
        old.get_or_insert_text("t").get_string(&old.transact()),
        "hello cold "
    );

    assert!(docs.delete(&id).await.unwrap());
    let left = docs
        .blobs()
        .list(&Path::from(format!("docs/{id}")))
        .await
        .unwrap();
    assert!(left.is_empty(), "left behind: {left:?}");
}
