//! Cold store: a thin wrapper over `object_store` that scopes every key to the configured
//! location (folder path inside the bucket).

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use futures::TryStreamExt;
use object_store::{
    ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload, aws::AmazonS3Builder,
    gcp::GoogleCloudStorageBuilder, local::LocalFileSystem, memory::InMemory, path::Path,
    prefix::PrefixStore,
};

use crate::config::{StorageBackend, StorageConfig};

pub type Result<T, E = object_store::Error> = std::result::Result<T, E>;

/// Outcome of [`BlobStore::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreCheck {
    /// Whether the backend refused to overwrite an existing key under `PutMode::Create`.
    /// When false, create-only writes are not protected by the store and callers must make
    /// sure keys are unique on their own.
    pub conditional_create: bool,
}

#[derive(Clone, Debug)]
pub struct BlobStore {
    inner: Arc<dyn ObjectStore>,
    description: String,
}

impl BlobStore {
    /// Builds the store described by `config`. Credentials come from each backend's
    /// standard environment variables.
    pub fn from_config(config: &StorageConfig) -> Result<Self> {
        let base: Arc<dyn ObjectStore> = match config.backend {
            StorageBackend::S3 => {
                let mut b = AmazonS3Builder::from_env().with_bucket_name(&config.bucket);
                if let Some(endpoint) = &config.endpoint {
                    b = b
                        .with_endpoint(endpoint)
                        // Custom endpoints (MinIO, R2, ...) are path-style; allow plain http
                        // only when the endpoint itself says http.
                        .with_virtual_hosted_style_request(false)
                        .with_allow_http(endpoint.starts_with("http://"));
                }
                if let Some(region) = &config.region {
                    b = b.with_region(region);
                }
                Arc::new(b.build()?)
            }
            StorageBackend::Gcs => {
                let mut b = GoogleCloudStorageBuilder::from_env().with_bucket_name(&config.bucket);
                if let Some(endpoint) = &config.endpoint {
                    b = b.with_base_url(endpoint);
                }
                Arc::new(b.build()?)
            }
            StorageBackend::Fs => {
                std::fs::create_dir_all(&config.bucket).map_err(|source| {
                    object_store::Error::Generic {
                        store: "LocalFileSystem",
                        source: Box::new(source),
                    }
                })?;
                Arc::new(LocalFileSystem::new_with_prefix(&config.bucket)?)
            }
            StorageBackend::Memory => Arc::new(InMemory::new()),
        };

        Ok(Self::with_location(
            base,
            config.location.clone(),
            describe(config),
        ))
    }

    /// Wraps an existing store, scoping all keys under `location`.
    pub fn with_location(base: Arc<dyn ObjectStore>, location: Path, description: String) -> Self {
        let inner: Arc<dyn ObjectStore> = if location.as_ref().is_empty() {
            base
        } else {
            Arc::new(PrefixStore::new(base, location))
        };
        Self { inner, description }
    }

    /// Human-readable target, e.g. `gs://crdt-store-prod/prod`.
    pub fn description(&self) -> &str {
        &self.description
    }

    pub async fn put(&self, key: &Path, data: Bytes) -> Result<()> {
        self.inner.put(key, PutPayload::from_bytes(data)).await?;
        Ok(())
    }

    /// Writes `data` only if `key` does not exist yet. Returns `false` if it already existed.
    pub async fn put_if_absent(&self, key: &Path, data: Bytes) -> Result<bool> {
        let opts = PutOptions {
            mode: PutMode::Create,
            ..Default::default()
        };
        match self
            .inner
            .put_opts(key, PutPayload::from_bytes(data), opts)
            .await
        {
            Ok(_) => Ok(true),
            Err(object_store::Error::AlreadyExists { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn get(&self, key: &Path) -> Result<Option<Bytes>> {
        match self.inner.get(key).await {
            Ok(r) => Ok(Some(r.bytes().await?)),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Deletes `key`. Deleting a missing key is not an error.
    pub async fn delete(&self, key: &Path) -> Result<()> {
        match self.inner.delete(key).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Keys under `prefix`, relative to the configured location.
    pub async fn list(&self, prefix: &Path) -> Result<Vec<Path>> {
        self.inner
            .list(Some(prefix))
            .map_ok(|meta| meta.location)
            .try_collect()
            .await
    }

    /// Keys under `prefix` with size and modification time.
    pub async fn list_meta(&self, prefix: &Path) -> Result<Vec<object_store::ObjectMeta>> {
        self.inner.list(Some(prefix)).try_collect().await
    }

    /// Deletes every key under `prefix`.
    pub async fn delete_prefix(&self, prefix: &Path) -> Result<()> {
        for key in self.list(prefix).await? {
            self.delete(&key).await?;
        }
        Ok(())
    }

    /// Probes the store: write, read back, create-only write, delete. Run at startup so
    /// bad credentials or a missing bucket fail fast instead of at first archive.
    pub async fn check(&self) -> Result<StoreCheck> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let key = Path::from(format!(".crdt-store/probe-{}-{nonce}", std::process::id()));
        let body = Bytes::from(format!("probe {nonce}"));

        let result = async {
            self.put(&key, body.clone()).await?;
            let read = self.get(&key).await?;
            if read.as_ref() != Some(&body) {
                return Err(object_store::Error::Generic {
                    store: "crdt-store",
                    source: "probe object did not read back what was written".into(),
                });
            }
            let conditional_create = !self.put_if_absent(&key, Bytes::from_static(b"x")).await?;
            Ok(StoreCheck { conditional_create })
        }
        .await;

        // Clean up even if the probe failed half-way.
        let cleanup = self.delete(&key).await;
        let check = result?;
        cleanup?;
        Ok(check)
    }
}

fn describe(config: &StorageConfig) -> String {
    let scheme = match config.backend {
        StorageBackend::Gcs => "gs",
        StorageBackend::S3 => "s3",
        StorageBackend::Fs => "file",
        StorageBackend::Memory => "memory",
    };
    let mut s = format!("{scheme}://{}", config.bucket);
    if !config.location.as_ref().is_empty() {
        s.push('/');
        s.push_str(config.location.as_ref());
    }
    if let Some(endpoint) = &config.endpoint {
        s.push_str(&format!(" (endpoint {endpoint})"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn location_scopes_keys() {
        let base: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let store = BlobStore::with_location(base.clone(), Path::from("prod/docs"), "t".into());

        store
            .put(&Path::from("a/b"), Bytes::from_static(b"hi"))
            .await
            .unwrap();

        let raw = base
            .get(&Path::from("prod/docs/a/b"))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(&raw[..], b"hi");
        assert_eq!(
            store.get(&Path::from("a/b")).await.unwrap().as_deref(),
            Some(&b"hi"[..])
        );
    }

    #[tokio::test]
    async fn put_if_absent_and_missing_keys() {
        let store =
            BlobStore::with_location(Arc::new(InMemory::new()), Path::default(), "t".into());
        let k = Path::from("k");
        assert!(
            store
                .put_if_absent(&k, Bytes::from_static(b"1"))
                .await
                .unwrap()
        );
        assert!(
            !store
                .put_if_absent(&k, Bytes::from_static(b"2"))
                .await
                .unwrap()
        );
        assert_eq!(store.get(&k).await.unwrap().as_deref(), Some(&b"1"[..]));

        store.delete(&k).await.unwrap();
        store.delete(&k).await.unwrap();
        assert_eq!(store.get(&k).await.unwrap(), None);
    }

    #[tokio::test]
    async fn check_passes_on_memory_and_fs() {
        let mem = BlobStore::with_location(Arc::new(InMemory::new()), Path::default(), "t".into());
        assert!(mem.check().await.unwrap().conditional_create);

        let dir = std::env::temp_dir().join(format!("crdt-store-test-{}", uuid::Uuid::new_v4()));
        let fs = BlobStore::from_config(&StorageConfig {
            backend: StorageBackend::Fs,
            bucket: dir.to_string_lossy().into_owned(),
            endpoint: None,
            location: Path::from("loc"),
            region: None,
        })
        .unwrap();
        assert!(fs.check().await.unwrap().conditional_create);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
