//! crdt-store server: HTTP API and WebSocket sync over `crdt-store-core`.

pub mod auth;
pub mod config;
pub mod doc_actor;
pub mod http;
pub mod maintenance;
pub mod presence;
pub mod registry;
pub mod ws;

use std::{future::Future, sync::Arc};

use anyhow::Context;
use axum::{Router, http::HeaderValue};
use crdt_store_core::{BlobStore, DocStore, db};
use tokio::net::TcpListener;
use tower_http::{cors::CorsLayer, trace::TraceLayer};

pub use auth::Auth;
pub use config::Config;
pub use registry::Registry;

#[derive(Clone)]
pub struct AppState {
    pub registry: Registry,
    pub auth: Auth,
    pub config: Arc<Config>,
}

impl AppState {
    pub fn new(store: DocStore, config: Config) -> Self {
        Self {
            registry: Registry::new(store, config.actor.clone()),
            auth: Auth::new(config.server_token.clone()),
            config: Arc::new(config),
        }
    }
}

pub fn app(state: AppState) -> Router {
    let cors = (!state.config.cors_origins.is_empty()).then(|| {
        let origins: Vec<HeaderValue> = state
            .config
            .cors_origins
            .iter()
            .filter_map(|o| o.parse().ok())
            .collect();
        CorsLayer::new()
            .allow_origin(origins)
            .allow_methods(tower_http::cors::Any)
            .allow_headers(tower_http::cors::Any)
    });
    let router = http::router(state).layer(TraceLayer::new_for_http());
    match cors {
        Some(c) => router.layer(c),
        None => router,
    }
}

/// Connects to Postgres and the object store, then builds the app state.
pub async fn connect(config: Config) -> anyhow::Result<AppState> {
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
    Ok(AppState::new(DocStore::new(pool, blobs), config))
}

/// Serves the app and runs background maintenance until `shutdown` resolves.
pub async fn serve(
    listener: TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let maintenance = maintenance::spawn(state.registry.clone(), state.config.maintenance.clone());
    let result = axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown)
        .await;
    if let Some(m) = maintenance {
        m.abort();
    }
    result
}
