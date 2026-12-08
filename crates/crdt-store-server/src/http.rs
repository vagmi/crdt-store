//! HTTP API (v1).
//!
//! | Method | Path                       | Who            | Purpose                              |
//! |--------|----------------------------|----------------|--------------------------------------|
//! | POST   | /v1/docs                   | server         | create (`{"id"?}`)                   |
//! | GET    | /v1/docs                   | server         | list (`?after=&limit=`)              |
//! | GET    | /v1/docs/{id}              | server, client | info                                 |
//! | DELETE | /v1/docs/{id}              | server         | delete, disconnecting everyone       |
//! | POST   | /v1/docs/{id}/token        | server         | mint a client token                  |
//! | GET    | /v1/docs/{id}/state        | server, client | state as a v1 update (`?sv=` diff)   |
//! | POST   | /v1/docs/{id}/updates      | server, writer | apply a v1 update; 204 once durable  |
//! | GET    | /v1/docs/{id}/snapshots    | server, client | history versions, newest first       |
//! | POST   | /v1/docs/{id}/snapshots    | server, writer | take a snapshot now                  |
//! | GET    | /v1/docs/{id}/snapshots/{seq} | server, client | one version as a v1 update        |
//! | GET    | /v1/docs/{id}/ws?token=    | server, client | WebSocket sync                       |

use std::time::Duration;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use crdt_store_core::{DocId, DocInfo, SnapshotOutcome, StoreError, Tier};
use serde::{Deserialize, Serialize};
use serde_json::json;
use yrs::{StateVector, updates::decoder::Decode};

use crate::{
    AppState,
    auth::{Claims, Perm, Principal, now_secs},
    doc_actor::{Cmd, DocError},
    ws,
};

pub const DEFAULT_TOKEN_TTL: Duration = Duration::from_secs(3600);
pub const MAX_TOKEN_TTL: Duration = Duration::from_secs(24 * 3600);

pub fn router(state: AppState) -> Router {
    let max_body = state.config.max_update_bytes;
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz))
        .route("/v1/docs", post(create_doc).get(list_docs))
        .route("/v1/docs/{id}", get(doc_info).delete(delete_doc))
        .route("/v1/docs/{id}/token", post(mint_token))
        .route("/v1/docs/{id}/state", get(get_state))
        .route("/v1/docs/{id}/updates", post(post_update))
        .route(
            "/v1/docs/{id}/snapshots",
            get(list_snapshots).post(create_snapshot),
        )
        .route("/v1/docs/{id}/snapshots/{seq}", get(get_snapshot))
        .route("/v1/docs/{id}/ws", get(ws::upgrade))
        .layer(DefaultBodyLimit::max(max_body))
        .with_state(state)
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("missing or invalid credentials")]
    Unauthorized,
    #[error("not allowed")]
    Forbidden,
    #[error("{0}")]
    BadRequest(String),
    #[error("doc not found")]
    NotFound,
    #[error("doc already exists")]
    Conflict,
    #[error("service unavailable")]
    Unavailable,
    #[error("internal error")]
    Internal,
}

impl ApiError {
    fn status(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::Conflict => (StatusCode::CONFLICT, "conflict"),
            ApiError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status();
        (
            status,
            Json(json!({ "error": code, "message": self.to_string() })),
        )
            .into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(_) => ApiError::NotFound,
            StoreError::AlreadyExists(_) => ApiError::Conflict,
            StoreError::InvalidUpdate(e) => ApiError::BadRequest(e.to_string()),
            e => {
                tracing::error!(error = %e, "storage error");
                ApiError::Internal
            }
        }
    }
}

impl From<DocError> for ApiError {
    fn from(e: DocError) -> Self {
        match e {
            DocError::Store(e) => e.into(),
            DocError::InvalidUpdate(m) => ApiError::BadRequest(format!("invalid update: {m}")),
            DocError::Unavailable => ApiError::Unavailable,
        }
    }
}

/// Resolves the bearer token in `Authorization`.
pub fn principal(state: &AppState, headers: &HeaderMap) -> Result<Principal, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthorized)?;
    state
        .auth
        .authenticate(token.trim(), now_secs())
        .map_err(|_| ApiError::Unauthorized)
}

fn require_server(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    match principal(state, headers)? {
        Principal::Server => Ok(()),
        Principal::Client(_) => Err(ApiError::Forbidden),
    }
}

fn require(state: &AppState, headers: &HeaderMap, doc: &DocId, perm: Perm) -> Result<(), ApiError> {
    if principal(state, headers)?.allows(doc.as_str(), perm) {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

fn doc_id(raw: String) -> Result<DocId, ApiError> {
    DocId::new(raw).map_err(|e| ApiError::BadRequest(e.to_string()))
}

#[derive(Serialize)]
struct DocInfoJson {
    id: String,
    tier: &'static str,
    last_seq: i64,
    created_at: i64,
    updated_at: i64,
}

impl From<DocInfo> for DocInfoJson {
    fn from(d: DocInfo) -> Self {
        Self {
            id: d.id.to_string(),
            tier: match d.tier {
                Tier::Hot => "hot",
                Tier::Cold => "cold",
            },
            last_seq: d.last_seq,
            created_at: d.created_at_ms,
            updated_at: d.updated_at_ms,
        }
    }
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match sqlx::query("select 1")
        .execute(state.registry.store().pool())
        .await
    {
        Ok(_) => (StatusCode::OK, "ready"),
        Err(e) => {
            tracing::warn!(error = %e, "readiness check failed");
            (StatusCode::SERVICE_UNAVAILABLE, "postgres unavailable")
        }
    }
}

#[derive(Deserialize, Default)]
struct CreateDoc {
    id: Option<String>,
}

async fn create_doc(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<CreateDoc>>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    require_server(&state, &headers)?;
    let id = body.and_then(|Json(b)| b.id).map(doc_id).transpose()?;
    let id = state.registry.store().create(id).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id.as_str() }))))
}

#[derive(Deserialize)]
struct ListQuery {
    after: Option<String>,
    limit: Option<u32>,
}

async fn list_docs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_server(&state, &headers)?;
    let after = q.after.map(doc_id).transpose()?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let docs = state.registry.store().list(after.as_ref(), limit).await?;
    let next = (docs.len() as u32 == limit).then(|| docs.last().map(|d| d.id.to_string()));
    let docs: Vec<DocInfoJson> = docs.into_iter().map(Into::into).collect();
    Ok(Json(json!({ "docs": docs, "next": next.flatten() })))
}

async fn doc_info(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<DocInfoJson>, ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Read)?;
    Ok(Json(state.registry.store().info(&id).await?.into()))
}

async fn delete_doc(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    require_server(&state, &headers)?;
    let id = doc_id(id)?;
    state.registry.shutdown_doc(&id).await;
    if state.registry.store().delete(&id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Deserialize, Default)]
struct MintToken {
    perm: Option<Perm>,
    ttl_secs: Option<u64>,
}

async fn mint_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<MintToken>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_server(&state, &headers)?;
    let id = doc_id(id)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    if !state.registry.store().exists(&id).await? {
        return Err(ApiError::NotFound);
    }
    let ttl = req
        .ttl_secs
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_TOKEN_TTL)
        .min(MAX_TOKEN_TTL);
    let claims = Claims {
        doc: id.to_string(),
        perm: req.perm.unwrap_or(Perm::Write),
        exp: now_secs() + ttl.as_secs(),
    };
    Ok(Json(json!({
        "doc": claims.doc,
        "perm": claims.perm,
        "token": state.auth.mint(&claims),
        "expires_at": claims.exp,
    })))
}

#[derive(Deserialize)]
struct StateQuery {
    /// base64url (no padding) v1-encoded state vector.
    sv: Option<String>,
}

async fn get_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<StateQuery>,
) -> Result<Response, ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Read)?;
    let sv = match q.sv {
        None => StateVector::default(),
        Some(raw) => B64
            .decode(raw)
            .ok()
            .and_then(|b| StateVector::decode_v1(&b).ok())
            .ok_or_else(|| ApiError::BadRequest("invalid sv".into()))?,
    };
    let bytes = state
        .registry
        .request(&id, |reply| Cmd::State {
            sv: sv.clone(),
            reply,
        })
        .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

async fn post_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Write)?;
    let update = body.to_vec();
    state
        .registry
        .request(&id, |reply| Cmd::Update {
            update: update.clone(),
            reply,
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_snapshots(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Read)?;
    let snapshots: Vec<_> = state
        .registry
        .store()
        .list_snapshots(&id)
        .await?
        .into_iter()
        .map(|s| json!({ "seq": s.seq, "size": s.size, "created_at": s.created_at_ms }))
        .collect();
    Ok(Json(json!({ "snapshots": snapshots })))
}

async fn get_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, seq)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Read)?;
    let bytes = state
        .registry
        .store()
        .get_snapshot(&id, seq)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

/// Takes a history snapshot of everything stored so far. Responds 201 with the new seq, or
/// 200 if nothing changed since the latest snapshot.
async fn create_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let id = doc_id(id)?;
    require(&state, &headers, &id, Perm::Write)?;
    // Compaction, archiving and snapshots share a per-doc try-lock; wait briefly for it.
    for _ in 0..40 {
        match state.registry.store().snapshot(&id).await? {
            SnapshotOutcome::Created { seq } => {
                return Ok((
                    StatusCode::CREATED,
                    Json(json!({ "seq": seq, "created": true })),
                ));
            }
            SnapshotOutcome::Unchanged { seq } => {
                return Ok((
                    StatusCode::OK,
                    Json(json!({ "seq": seq, "created": false })),
                ));
            }
            SnapshotOutcome::Empty => {
                return Err(ApiError::BadRequest("the document is empty".into()));
            }
            SnapshotOutcome::Busy => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    Err(ApiError::Unavailable)
}
