//! WebSocket sync: y-protocols (sync + awareness) plus `MSG_PERSISTED` acks.
//!
//! Browsers cannot set headers on a WebSocket, so the token comes in `?token=`. Auth is
//! checked before the upgrade (a 401 there shows up to the client as a failed connection,
//! after which it should fetch a fresh token).

use std::time::Duration;

use axum::{
    extract::{
        Path, Query, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use crdt_store_core::{DocId, StoreError};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::{
    AppState,
    auth::{Perm, Principal, now_secs},
    doc_actor::{Cmd, DocError, Outgoing},
    http::ApiError,
};

const PING_EVERY: Duration = Duration::from_secs(25);
/// Per-connection outgoing buffer. A connection that falls this far behind is dropped.
const OUTBOX: usize = 512;

/// Close codes in the 4000–4999 application range.
pub const CLOSE_NOT_FOUND: u16 = 4404;
pub const CLOSE_POLICY: u16 = 4400;
pub const CLOSE_UNAVAILABLE: u16 = 4503;

#[derive(Deserialize)]
pub struct WsQuery {
    token: Option<String>,
}

pub async fn upgrade(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let id = DocId::new(id).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let token = q.token.ok_or(ApiError::Unauthorized)?;
    let principal = state
        .auth
        .authenticate(&token, now_secs())
        .map_err(|_| ApiError::Unauthorized)?;
    if !principal.allows(id.as_str(), Perm::Read) {
        return Err(ApiError::Forbidden);
    }
    let perm = match principal {
        Principal::Server => Perm::Write,
        Principal::Client(c) => c.perm,
    };
    Ok(ws
        .max_message_size(state.config.max_update_bytes)
        .on_upgrade(move |socket| run(socket, state, id, perm)))
}

async fn run(socket: WebSocket, state: AppState, id: DocId, perm: Perm) {
    let registry = state.registry;
    let conn = registry.next_conn_id();
    let (out_tx, mut out_rx) = mpsc::channel(OUTBOX);
    let (mut sink, mut stream) = socket.split();

    let joined = registry
        .request(&id, |reply| Cmd::Join {
            conn,
            perm,
            out: out_tx.clone(),
            reply,
        })
        .await;
    drop(out_tx);
    if let Err(e) = joined {
        let (code, reason) = match e {
            DocError::Store(StoreError::NotFound(_)) => (CLOSE_NOT_FOUND, "doc not found"),
            _ => (CLOSE_UNAVAILABLE, "doc unavailable"),
        };
        let _ = sink.send(close(code, reason)).await;
        return;
    }
    tracing::debug!(doc = %id, conn, ?perm, "connected");

    // Writer: actor → socket, plus keepalive pings. Ends when the actor drops our sender
    // (we left, or it gave up on us) or asks us to close.
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            tokio::select! {
                out = out_rx.recv() => match out {
                    Some(Outgoing::Binary(b)) => {
                        if sink.send(Message::Binary(b)).await.is_err() { break; }
                    }
                    Some(Outgoing::Close(reason)) => {
                        let _ = sink.send(close(CLOSE_POLICY, reason)).await;
                        break;
                    }
                    None => {
                        let _ = sink.send(Message::Close(None)).await;
                        break;
                    }
                },
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() { break; }
                }
            }
        }
    });

    // Reader: socket → actor. `send().await` waits when the doc's inbox is full, which
    // backpressures this client instead of buffering without bound.
    let inbox = registry.sender(&id);
    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Binary(msg) => {
                if inbox.send(Cmd::Ws { conn, msg }).await.is_err() {
                    break;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    let _ = inbox.send(Cmd::Leave { conn }).await;
    // The actor drops our outbox sender on Leave, which ends the writer. Don't wait forever
    // if the peer stopped reading.
    let abort = writer.abort_handle();
    if tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .is_err()
    {
        tracing::debug!(doc = %id, conn, "writer did not finish; aborting");
        abort.abort();
    }
    tracing::debug!(doc = %id, conn, "disconnected");
}

fn close(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}
