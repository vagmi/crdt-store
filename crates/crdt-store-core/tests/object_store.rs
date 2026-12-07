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
