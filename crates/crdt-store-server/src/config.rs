//! Server configuration from environment variables.

use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, bail};
use crdt_store_core::StorageConfig;

use crate::{auth::MIN_SERVER_TOKEN_LEN, doc_actor::ActorConfig, maintenance::MaintenanceConfig};

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub listen: SocketAddr,
    pub db_max_connections: u32,
    pub run_migrations: bool,
    pub server_token: String,
    /// Largest accepted update / WebSocket message.
    pub max_update_bytes: usize,
    /// Browser origins allowed to call the HTTP API directly. Empty = no CORS headers.
    pub cors_origins: Vec<String>,
    pub actor: ActorConfig,
    pub maintenance: MaintenanceConfig,
    pub storage: StorageConfig,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        fn parse<T: std::str::FromStr>(
            v: Option<String>,
            name: &str,
            default: T,
        ) -> anyhow::Result<T>
        where
            T::Err: std::fmt::Display,
        {
            match v {
                None => Ok(default),
                Some(v) => v
                    .trim()
                    .parse()
                    .map_err(|e| anyhow::anyhow!("{name}={v:?} is invalid: {e}")),
            }
        }

        let server_token =
            var("CRDT_STORE_SERVER_TOKEN").context("CRDT_STORE_SERVER_TOKEN is not set")?;
        if server_token.len() < MIN_SERVER_TOKEN_LEN {
            bail!("CRDT_STORE_SERVER_TOKEN must be at least {MIN_SERVER_TOKEN_LEN} characters");
        }

        Ok(Self {
            database_url: var("DATABASE_URL").context("DATABASE_URL is not set")?,
            listen: parse(
                var("CRDT_STORE_LISTEN"),
                "CRDT_STORE_LISTEN",
                ([127, 0, 0, 1], 8080).into(),
            )?,
            db_max_connections: parse(
                var("CRDT_STORE_DB_MAX_CONNECTIONS"),
                "CRDT_STORE_DB_MAX_CONNECTIONS",
                16,
            )?,
            run_migrations: var("CRDT_STORE_MIGRATE").is_none_or(|v| v != "false" && v != "0"),
            server_token,
            max_update_bytes: parse(
                var("CRDT_STORE_MAX_UPDATE_BYTES"),
                "CRDT_STORE_MAX_UPDATE_BYTES",
                4 << 20,
            )?,
            cors_origins: var("CRDT_STORE_CORS_ORIGINS")
                .map(|v| {
                    v.split(',')
                        .map(|o| o.trim().to_owned())
                        .filter(|o| !o.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            actor: ActorConfig {
                idle_evict: Duration::from_secs(parse(
                    var("CRDT_STORE_IDLE_EVICT_SECS"),
                    "CRDT_STORE_IDLE_EVICT_SECS",
                    60,
                )?),
                compact_after: parse(
                    var("CRDT_STORE_COMPACT_AFTER"),
                    "CRDT_STORE_COMPACT_AFTER",
                    500,
                )?,
                ..ActorConfig::default()
            },
            maintenance: {
                // 0 disables a step.
                let secs = |name: &str, default: u64| -> anyhow::Result<Option<Duration>> {
                    let v: u64 = parse(var(name), name, default)?;
                    Ok((v > 0).then(|| Duration::from_secs(v)))
                };
                let d = MaintenanceConfig::default();
                MaintenanceConfig {
                    interval: secs(
                        "CRDT_STORE_MAINTENANCE_INTERVAL_SECS",
                        d.interval.map_or(0, |x| x.as_secs()),
                    )?,
                    archive_after: secs(
                        "CRDT_STORE_ARCHIVE_AFTER_SECS",
                        d.archive_after.map_or(0, |x| x.as_secs()),
                    )?,
                    history_every: secs(
                        "CRDT_STORE_HISTORY_INTERVAL_SECS",
                        d.history_every.map_or(0, |x| x.as_secs()),
                    )?,
                    history_keep: parse(
                        var("CRDT_STORE_HISTORY_KEEP"),
                        "CRDT_STORE_HISTORY_KEEP",
                        d.history_keep,
                    )?,
                }
            },
            storage: StorageConfig::from_env()?,
        })
    }
}
