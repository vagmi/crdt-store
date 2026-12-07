use std::{net::SocketAddr, sync::Arc};

use anyhow::Context;
use axum::{Router, extract::State, http::StatusCode, routing::get};
use crdt_store_core::{BlobStore, StorageConfig, db};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tracing_subscriber::{EnvFilter, fmt};

struct ServerConfig {
    database_url: String,
    listen: SocketAddr,
    db_max_connections: u32,
    run_migrations: bool,
    storage: StorageConfig,
}

impl ServerConfig {
    fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Ok(Self {
            database_url: var("DATABASE_URL").context("DATABASE_URL is not set")?,
            listen: var("CRDT_STORE_LISTEN")
                .unwrap_or_else(|| "127.0.0.1:8080".into())
                .parse()
                .context("CRDT_STORE_LISTEN must be host:port")?,
            db_max_connections: var("CRDT_STORE_DB_MAX_CONNECTIONS")
                .map(|v| v.parse())
                .transpose()
                .context("CRDT_STORE_DB_MAX_CONNECTIONS must be a number")?
                .unwrap_or(16),
            run_migrations: var("CRDT_STORE_MIGRATE").is_none_or(|v| v != "false" && v != "0"),
            storage: StorageConfig::from_env()?,
        })
    }
}

struct AppState {
    pool: PgPool,
    #[allow(dead_code)] // used by the archiver (phase 3)
    blobs: BlobStore,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = ServerConfig::from_env()?;

    let pool = db::connect(&config.database_url, config.db_max_connections)
        .await
        .context("connecting to Postgres")?;
    if config.run_migrations {
        db::migrate(&pool).await.context("running migrations")?;
    }

    let blobs = BlobStore::from_config(&config.storage).context("building object store")?;
    let check = blobs
        .check()
        .await
        .with_context(|| format!("object store probe failed for {}", blobs.description()))?;
    if !check.conditional_create {
        tracing::warn!(
            store = blobs.description(),
            "object store does not enforce create-only writes; snapshot keys must stay unique"
        );
    }
    tracing::info!(store = blobs.description(), "object store ready");

    let state = Arc::new(AppState { pool, blobs });
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz))
        .with_state(state);

    let listener = TcpListener::bind(config.listen).await?;
    tracing::info!(addr = %config.listen, "listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn readyz(State(state): State<Arc<AppState>>) -> (StatusCode, &'static str) {
    match sqlx::query("select 1").execute(&state.pool).await {
        Ok(_) => (StatusCode::OK, "ready"),
        Err(e) => {
            tracing::warn!(error = %e, "readiness check failed");
            (StatusCode::SERVICE_UNAVAILABLE, "postgres unavailable")
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}
