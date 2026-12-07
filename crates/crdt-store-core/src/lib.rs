//! Storage core for crdt-store: configuration, Postgres hot store and object-store cold store.

pub mod blob;
pub mod config;
pub mod db;

pub use blob::BlobStore;
pub use config::{StorageBackend, StorageConfig};
