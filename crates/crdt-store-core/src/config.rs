//! Object-store configuration, read from environment variables.
//!
//! | Variable              | Meaning                                                        |
//! |-----------------------|----------------------------------------------------------------|
//! | `CRDT_STORE_BACKEND`  | `gcs`, `s3`, `fs` or `memory`                                  |
//! | `CRDT_STORE_BUCKET`   | bucket name; for `fs`, the root directory                      |
//! | `CRDT_STORE_ENDPOINT` | optional endpoint override (MinIO, R2, fake GCS, ...)          |
//! | `CRDT_STORE_LOCATION` | optional folder path inside the bucket that all keys go under |
//! | `CRDT_STORE_REGION`   | optional; S3 only                                              |
//!
//! Credentials are not read here. They come from each backend's standard variables
//! (`AWS_ACCESS_KEY_ID`, `GOOGLE_SERVICE_ACCOUNT`, ...) via the `object_store` builders.

use std::{fmt, str::FromStr};

use object_store::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is not set")]
    Missing(&'static str),
    #[error("{var} has an invalid value {value:?}: {reason}")]
    Invalid {
        var: &'static str,
        value: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBackend {
    Gcs,
    S3,
    Fs,
    Memory,
}

impl FromStr for StorageBackend {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gcs" | "gcp" => Ok(Self::Gcs),
            "s3" => Ok(Self::S3),
            "fs" | "file" => Ok(Self::Fs),
            "memory" => Ok(Self::Memory),
            _ => Err("expected one of gcs, s3, fs, memory".into()),
        }
    }
}

impl fmt::Display for StorageBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gcs => "gcs",
            Self::S3 => "s3",
            Self::Fs => "fs",
            Self::Memory => "memory",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageConfig {
    pub backend: StorageBackend,
    /// Bucket name, or root directory for `fs`. Unused for `memory`.
    pub bucket: String,
    pub endpoint: Option<String>,
    /// Folder path inside the bucket. Empty means the bucket root.
    pub location: Path,
    pub region: Option<String>,
}

impl StorageConfig {
    /// Reads the configuration from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Reads the configuration through `lookup`, so tests need not touch the process env.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get = |k: &str| {
            lookup(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };

        let raw_backend =
            get("CRDT_STORE_BACKEND").ok_or(ConfigError::Missing("CRDT_STORE_BACKEND"))?;
        let backend = raw_backend.parse().map_err(|reason| ConfigError::Invalid {
            var: "CRDT_STORE_BACKEND",
            value: raw_backend.clone(),
            reason,
        })?;

        let bucket = match backend {
            StorageBackend::Memory => get("CRDT_STORE_BUCKET").unwrap_or_default(),
            _ => get("CRDT_STORE_BUCKET").ok_or(ConfigError::Missing("CRDT_STORE_BUCKET"))?,
        };

        let location = match get("CRDT_STORE_LOCATION") {
            None => Path::default(),
            Some(raw) => {
                // Accept "a/b", "/a/b/" etc. but reject "..", empty segments and other
                // things object_store would refuse later.
                let trimmed = raw.trim_matches('/');
                Path::parse(trimmed).map_err(|e| ConfigError::Invalid {
                    var: "CRDT_STORE_LOCATION",
                    value: raw.clone(),
                    reason: e.to_string(),
                })?
            }
        };

        Ok(Self {
            backend,
            bucket,
            endpoint: get("CRDT_STORE_ENDPOINT"),
            location,
            region: get("CRDT_STORE_REGION"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<StorageConfig, ConfigError> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        StorageConfig::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn parses_full_s3_config() {
        let c = cfg(&[
            ("CRDT_STORE_BACKEND", "S3"),
            ("CRDT_STORE_BUCKET", "docs"),
            ("CRDT_STORE_ENDPOINT", "http://localhost:9000"),
            ("CRDT_STORE_LOCATION", "/prod/docs/"),
            ("CRDT_STORE_REGION", "us-east-1"),
        ])
        .unwrap();
        assert_eq!(c.backend, StorageBackend::S3);
        assert_eq!(c.bucket, "docs");
        assert_eq!(c.endpoint.as_deref(), Some("http://localhost:9000"));
        assert_eq!(c.location.as_ref(), "prod/docs");
        assert_eq!(c.region.as_deref(), Some("us-east-1"));
    }

    #[test]
    fn location_defaults_to_bucket_root() {
        let c = cfg(&[("CRDT_STORE_BACKEND", "gcs"), ("CRDT_STORE_BUCKET", "b")]).unwrap();
        assert_eq!(c.location.as_ref(), "");
        assert_eq!(c.endpoint, None);
    }

    #[test]
    fn memory_needs_no_bucket() {
        assert!(cfg(&[("CRDT_STORE_BACKEND", "memory")]).is_ok());
    }

    #[test]
    fn rejects_missing_and_bad_values() {
        assert!(matches!(
            cfg(&[]),
            Err(ConfigError::Missing("CRDT_STORE_BACKEND"))
        ));
        assert!(matches!(
            cfg(&[("CRDT_STORE_BACKEND", "s3")]),
            Err(ConfigError::Missing("CRDT_STORE_BUCKET"))
        ));
        assert!(matches!(
            cfg(&[("CRDT_STORE_BACKEND", "ftp")]),
            Err(ConfigError::Invalid {
                var: "CRDT_STORE_BACKEND",
                ..
            })
        ));
        assert!(matches!(
            cfg(&[
                ("CRDT_STORE_BACKEND", "s3"),
                ("CRDT_STORE_BUCKET", "b"),
                ("CRDT_STORE_LOCATION", "a/../b"),
            ]),
            Err(ConfigError::Invalid {
                var: "CRDT_STORE_LOCATION",
                ..
            })
        ));
    }
}
