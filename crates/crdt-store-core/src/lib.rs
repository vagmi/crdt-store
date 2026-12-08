//! Storage core for crdt-store: configuration, Postgres hot store and object-store cold store.

pub mod blob;
pub mod config;
pub mod db;
pub mod doc_id;
pub mod doc_store;
pub mod error;
pub mod yjs;

pub use blob::BlobStore;
pub use config::{StorageBackend, StorageConfig};
pub use doc_id::DocId;
pub use doc_store::{
    ArchiveOutcome, CompactOutcome, DocInfo, DocState, DocStore, SnapshotInfo, SnapshotOutcome,
    Tier, UpdatesSince,
};
pub use error::{Result, StoreError};
