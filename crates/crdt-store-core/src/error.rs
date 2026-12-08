use crate::{doc_id::DocId, yjs::InvalidUpdate};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("doc {0} not found")]
    NotFound(DocId),
    #[error("doc {0} already exists")]
    AlreadyExists(DocId),
    #[error(transparent)]
    InvalidUpdate(#[from] InvalidUpdate),
    /// Stored data that should be loadable is not, e.g. a cold snapshot is missing.
    #[error("doc {doc}: {reason}")]
    Corrupt { doc: DocId, reason: String },
    #[error("postgres: {0}")]
    Db(#[from] sqlx::Error),
    #[error("object store: {0}")]
    Blob(#[from] object_store::Error),
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;
