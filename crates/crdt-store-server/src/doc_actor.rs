//! One task per active document.
//!
//! The actor owns the in-memory `yrs` doc and every connection to it. All writes go through
//! it, and it never lets anything be seen that is not committed:
//!
//! 1. Incoming updates are validated and buffered.
//! 2. The buffer is flushed with one `DocStore::append` (one Postgres transaction). Whatever
//!    arrives while a flush is in progress forms the next batch, so batching adapts to load
//!    without a timer: an idle doc commits each update immediately, a busy one amortises.
//! 3. Only after the commit: apply to the in-memory doc, broadcast to the other connections,
//!    and acknowledge to the sender (a `MSG_PERSISTED` message, or the HTTP response).
//!
//! If a commit fails, the senders in that batch are disconnected and nothing is applied.
//! Clients resend on reconnect (Yjs sync step 2), so nothing acknowledged is ever lost and
//! nothing unacknowledged is ever shown to others.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use crdt_store_core::{DocId, DocStore, StoreError, yjs};
use tokio::sync::{mpsc, oneshot};
use yrs::{
    ClientID, Doc, ReadTxn, StateVector, Transact, Update,
    encoding::write::Write,
    sync::{AwarenessUpdate, Message, SyncMessage},
    updates::{
        decoder::Decode,
        encoder::{Encode, Encoder, EncoderV1},
    },
};

use crate::{auth::Perm, presence::Presence, registry::Registry};

/// Message type for "your first N write messages are durable". Outside the y-protocols range
/// (0–3); stock clients ignore it.
pub const MSG_PERSISTED: u8 = 100;

pub type ConnId = u64;

/// Outgoing frames for a connection.
#[derive(Debug)]
pub enum Outgoing {
    Binary(Bytes),
    /// Close the socket with this reason.
    Close(&'static str),
}

#[derive(Debug, thiserror::Error)]
pub enum DocError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("invalid update: {0}")]
    InvalidUpdate(String),
    /// The doc was deleted or the actor shut down while the request was queued.
    #[error("doc is unavailable")]
    Unavailable,
}

pub enum Cmd {
    Join {
        conn: ConnId,
        perm: Perm,
        out: mpsc::Sender<Outgoing>,
        reply: oneshot::Sender<Result<(), DocError>>,
    },
    Leave {
        conn: ConnId,
    },
    /// A binary y-protocols message from a connection.
    Ws {
        conn: ConnId,
        msg: Bytes,
    },
    /// A v1 update over HTTP; replies once it is durable.
    Update {
        update: Vec<u8>,
        reply: oneshot::Sender<Result<(), DocError>>,
    },
    /// Full state, or the diff against a state vector.
    State {
        sv: StateVector,
        reply: oneshot::Sender<Result<Vec<u8>, DocError>>,
    },
    /// Disconnect everyone and stop (used when the doc is deleted).
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

#[derive(Debug, Clone)]
pub struct ActorConfig {
    /// Stop the actor after this long with no connections and no requests.
    pub idle_evict: Duration,
    /// Start a compaction after this many updates have been appended since the last one.
    pub compact_after: usize,
    /// Most write messages folded into one commit.
    pub max_batch: usize,
}

impl Default for ActorConfig {
    fn default() -> Self {
        Self {
            idle_evict: Duration::from_secs(60),
            compact_after: 500,
            max_batch: 256,
        }
    }
}

struct Conn {
    /// `None` once we have given up on the connection (slow or closed). Dropping the sender
    /// makes the socket task close the socket and send `Leave`, which cleans up presence.
    out: Option<mpsc::Sender<Outgoing>>,
    perm: Perm,
    /// Write messages (sync step 2 / update) received so far, durable or not.
    writes_received: u64,
    /// Awareness client ids announced over this connection; cleared on leave.
    awareness_clients: HashSet<ClientID>,
}

enum Source {
    Conn(ConnId),
    Http(oneshot::Sender<Result<(), DocError>>),
}

#[derive(Default)]
struct Batch {
    /// Non-empty updates to commit, with where they came from.
    updates: Vec<(Vec<u8>, Option<ConnId>)>,
    http: Vec<oneshot::Sender<Result<(), DocError>>>,
    /// Connections that sent write messages in this batch (acked after commit).
    acked: HashSet<ConnId>,
    messages: usize,
}

impl Batch {
    fn is_empty(&self) -> bool {
        self.messages == 0
    }

    fn push(&mut self, update: Option<Vec<u8>>, source: Source) {
        self.messages += 1;
        let origin = match source {
            Source::Conn(c) => {
                self.acked.insert(c);
                Some(c)
            }
            Source::Http(reply) => {
                self.http.push(reply);
                None
            }
        };
        if let Some(u) = update {
            self.updates.push((u, origin));
        }
    }
}

/// The live state the actor owns: the committed doc and current presence.
struct Live {
    doc: Doc,
    presence: Presence,
}

pub struct DocActor {
    id: DocId,
    store: DocStore,
    registry: Registry,
    /// Identifies this actor's registry entry, so it only ever removes its own.
    epoch: u64,
    cfg: ActorConfig,
    rx: mpsc::Receiver<Cmd>,
    conns: HashMap<ConnId, Conn>,
    since_compact: usize,
    compacting: Arc<AtomicBool>,
}

impl DocActor {
    pub fn new(
        id: DocId,
        store: DocStore,
        registry: Registry,
        epoch: u64,
        cfg: ActorConfig,
        rx: mpsc::Receiver<Cmd>,
    ) -> Self {
        Self {
            id,
            store,
            registry,
            epoch,
            cfg,
            rx,
            conns: HashMap::new(),
            since_compact: 0,
            compacting: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn run(mut self) {
        let mut live = match self.load().await {
            Ok(a) => a,
            Err(e) => {
                tracing::debug!(doc = %self.id, error = %e, "failed to load doc");
                self.fail_pending(e).await;
                return;
            }
        };
        tracing::debug!(doc = %self.id, "doc actor started");

        loop {
            let idle = self.conns.is_empty();
            let cmd = tokio::select! {
                cmd = self.rx.recv() => cmd,
                _ = tokio::time::sleep(self.cfg.idle_evict), if idle => {
                    if self.registry.remove_if_idle(&self.id, self.epoch, &self.rx) {
                        break;
                    }
                    continue;
                }
            };
            let Some(cmd) = cmd else { break };

            let mut batch = Batch::default();
            let mut stop = self.handle(&mut live, cmd, &mut batch);
            while !stop && batch.messages < self.cfg.max_batch {
                match self.rx.try_recv() {
                    Ok(cmd) => stop = self.handle(&mut live, cmd, &mut batch),
                    Err(_) => break,
                }
            }
            if !batch.is_empty() {
                self.flush(&mut live, batch).await;
            }
            if stop {
                break;
            }
        }
        tracing::debug!(doc = %self.id, "doc actor stopped");
    }

    async fn load(&mut self) -> Result<Live, DocError> {
        let state = self.store.load(&self.id).await?;
        self.since_compact = state.updates.len();
        Ok(Live {
            doc: state.build_doc()?,
            presence: Presence::default(),
        })
    }

    /// Replies to everything queued when the doc cannot be loaded, then deregisters.
    async fn fail_pending(&mut self, e: DocError) {
        let not_found = matches!(e, DocError::Store(StoreError::NotFound(_)));
        self.rx.close();
        while let Some(cmd) = self.rx.recv().await {
            let err = || {
                if not_found {
                    DocError::Store(StoreError::NotFound(self.id.clone()))
                } else {
                    DocError::Unavailable
                }
            };
            match cmd {
                Cmd::Join { reply, .. } | Cmd::Update { reply, .. } => {
                    let _ = reply.send(Err(err()));
                }
                Cmd::State { reply, .. } => {
                    let _ = reply.send(Err(err()));
                }
                Cmd::Shutdown { reply } => {
                    let _ = reply.send(());
                }
                Cmd::Leave { .. } | Cmd::Ws { .. } => {}
            }
        }
        self.registry.remove(&self.id, self.epoch);
    }

    /// Handles one command. Returns true if the actor should stop.
    fn handle(&mut self, live: &mut Live, cmd: Cmd, batch: &mut Batch) -> bool {
        match cmd {
            Cmd::Join {
                conn,
                perm,
                out,
                reply,
            } => {
                let sv = live.doc.transact().state_vector();
                let mut hello = vec![Message::Sync(SyncMessage::SyncStep1(sv)).encode_v1()];
                let present = live.presence.snapshot();
                if !present.clients.is_empty() {
                    hello.push(Message::Awareness(present).encode_v1());
                }
                self.conns.insert(
                    conn,
                    Conn {
                        out: Some(out),
                        perm,
                        writes_received: 0,
                        awareness_clients: HashSet::new(),
                    },
                );
                for m in hello {
                    self.send(conn, m);
                }
                let _ = reply.send(Ok(()));
            }
            Cmd::Leave { conn } => self.leave(live, conn),
            Cmd::Ws { conn, msg } => self.on_ws(live, conn, &msg, batch),
            Cmd::Update { update, reply } => match decode_update(&update) {
                Ok(u) if u.is_empty() => {
                    let _ = reply.send(Ok(()));
                }
                Ok(_) => batch.push(Some(update), Source::Http(reply)),
                Err(e) => {
                    let _ = reply.send(Err(DocError::InvalidUpdate(e)));
                }
            },
            Cmd::State { sv, reply } => {
                let txn = live.doc.transact();
                let _ = reply.send(Ok(txn.encode_state_as_update_v1(&sv)));
            }
            Cmd::Shutdown { reply } => {
                for (_, c) in self.conns.drain() {
                    if let Some(out) = c.out {
                        let _ = out.try_send(Outgoing::Close("document deleted"));
                    }
                }
                self.rx.close();
                let _ = reply.send(());
                return true;
            }
        }
        false
    }

    fn on_ws(&mut self, live: &mut Live, conn: ConnId, raw: &[u8], batch: &mut Batch) {
        let Some(perm) = self.conns.get(&conn).map(|c| c.perm) else {
            return; // already left or dropped
        };
        let msg = match Message::decode_v1(raw) {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!(doc = %self.id, conn, error = %e, "undecodable message");
                self.drop_conn(live, conn, "malformed message");
                return;
            }
        };
        match msg {
            Message::Sync(SyncMessage::SyncStep1(sv)) => {
                let diff = live.doc.transact().encode_state_as_update_v1(&sv);
                self.send(
                    conn,
                    Message::Sync(SyncMessage::SyncStep2(diff)).encode_v1(),
                );
            }
            Message::Sync(SyncMessage::SyncStep2(update) | SyncMessage::Update(update)) => {
                if !perm.can_write() {
                    // Read-only clients still send an (empty) step 2 on connect. Ack it like
                    // any write so their "saved" state settles; anything non-empty is a
                    // protocol violation.
                    if matches!(decode_update(&update), Ok(u) if u.is_empty()) {
                        if let Some(c) = self.conns.get_mut(&conn) {
                            c.writes_received += 1;
                        }
                        batch.push(None, Source::Conn(conn));
                    } else {
                        self.drop_conn(live, conn, "read-only token");
                    }
                    return;
                }
                match decode_update(&update) {
                    Ok(u) => {
                        if let Some(c) = self.conns.get_mut(&conn) {
                            c.writes_received += 1;
                        }
                        let payload = (!u.is_empty()).then_some(update);
                        batch.push(payload, Source::Conn(conn));
                    }
                    Err(e) => {
                        tracing::debug!(doc = %self.id, conn, error = %e, "invalid update");
                        self.drop_conn(live, conn, "invalid update");
                    }
                }
            }
            Message::Awareness(update) => self.on_awareness(live, conn, &update, raw),
            Message::AwarenessQuery => {
                let present = live.presence.snapshot();
                self.send(conn, Message::Awareness(present).encode_v1());
            }
            Message::Auth(_) | Message::Custom(..) => {}
        }
    }

    fn on_awareness(
        &mut self,
        live: &mut Live,
        conn: ConnId,
        update: &AwarenessUpdate,
        raw: &[u8],
    ) {
        let changed = live.presence.apply(update);
        if let Some(c) = self.conns.get_mut(&conn) {
            for (id, present) in &changed {
                if *present {
                    c.awareness_clients.insert(*id);
                } else {
                    c.awareness_clients.remove(id);
                }
            }
        }
        // Presence is ephemeral: relay right away, no persistence. Relay the original bytes
        // even if some entries were stale; clients apply the same clock rules.
        if !changed.is_empty() {
            self.broadcast(Some(conn), Bytes::copy_from_slice(raw));
        }
    }

    fn leave(&mut self, live: &mut Live, conn: ConnId) {
        let Some(c) = self.conns.remove(&conn) else {
            return;
        };
        // Tell everyone else this connection's users are gone.
        if let Some(gone) = live.presence.remove(c.awareness_clients) {
            self.broadcast(None, Bytes::from(Message::Awareness(gone).encode_v1()));
        }
    }

    fn drop_conn(&mut self, live: &mut Live, conn: ConnId, reason: &'static str) {
        if let Some(out) = self.conns.get(&conn).and_then(|c| c.out.as_ref()) {
            let _ = out.try_send(Outgoing::Close(reason));
        }
        self.leave(live, conn);
    }

    async fn flush(&mut self, live: &mut Live, batch: Batch) {
        let Batch {
            updates,
            http,
            acked,
            ..
        } = batch;

        if !updates.is_empty() {
            let payloads: Vec<&[u8]> = updates.iter().map(|(u, _)| u.as_slice()).collect();
            if let Err(e) = self.store.append(&self.id, &payloads, None).await {
                tracing::error!(doc = %self.id, error = %e, n = updates.len(), "commit failed");
                // Nothing was applied or shown. Disconnect the writers so they resend on
                // reconnect, and fail the HTTP requests.
                for conn in acked {
                    self.drop_conn(live, conn, "storage error, please reconnect");
                }
                for reply in http {
                    let _ = reply.send(Err(DocError::Unavailable));
                }
                return;
            }
        }

        // Committed. Now apply, broadcast and acknowledge.
        {
            let mut txn = live.doc.transact_mut();
            for (u, _) in &updates {
                if let Ok(update) = Update::decode_v1(u)
                    && let Err(e) = txn.apply_update(update)
                {
                    tracing::warn!(doc = %self.id, error = %e, "committed update failed to apply");
                }
            }
        }
        repair_pending(&mut live.doc);

        for (u, origin) in &updates {
            let msg = Bytes::from(Message::Sync(SyncMessage::Update(u.clone())).encode_v1());
            self.broadcast(*origin, msg);
        }
        for conn in acked {
            if let Some(n) = self.conns.get(&conn).map(|c| c.writes_received) {
                self.send(conn, persisted_message(n));
            }
        }
        for reply in http {
            let _ = reply.send(Ok(()));
        }

        self.since_compact += updates.len();
        self.maybe_compact();
    }

    fn maybe_compact(&mut self) {
        if self.since_compact < self.cfg.compact_after
            || self.compacting.swap(true, Ordering::SeqCst)
        {
            return;
        }
        self.since_compact = 0;
        let (store, id, flag) = (self.store.clone(), self.id.clone(), self.compacting.clone());
        tokio::spawn(async move {
            match store.compact(&id).await {
                Ok(outcome) => tracing::debug!(doc = %id, ?outcome, "compaction"),
                Err(e) => tracing::warn!(doc = %id, error = %e, "compaction failed"),
            }
            flag.store(false, Ordering::SeqCst);
        });
    }

    fn send(&mut self, conn: ConnId, msg: impl Into<Bytes>) {
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        let Some(out) = &c.out else { return };
        if out.try_send(Outgoing::Binary(msg.into())).is_err() {
            // Full (slow consumer) or closed. Giving up keeps one slow client from holding
            // memory for everyone; it resyncs on reconnect.
            tracing::debug!(doc = %self.id, conn, "dropping slow or closed connection");
            c.out = None;
        }
    }

    fn broadcast(&mut self, except: Option<ConnId>, msg: Bytes) {
        let targets: Vec<ConnId> = self
            .conns
            .keys()
            .copied()
            .filter(|c| Some(*c) != except)
            .collect();
        for conn in targets {
            self.send(conn, msg.clone());
        }
    }
}

fn decode_update(bytes: &[u8]) -> Result<Update, String> {
    Update::decode_v1(bytes).map_err(|e| e.to_string())
}

/// `[MSG_PERSISTED, varbuf(varuint n)]`, the same framing yrs uses for custom messages.
pub fn persisted_message(n: u64) -> Vec<u8> {
    let mut inner = EncoderV1::new();
    inner.write_var(n);
    Message::Custom(MSG_PERSISTED, inner.to_vec()).encode_v1()
}

/// See `yjs::build_doc`: yrs can leave updates stuck pending. Rebuild the doc from its own
/// encoded state when that happens and it helps. Safe because nothing else holds the doc.
fn repair_pending(doc: &mut Doc) {
    let (state, sv) = {
        let txn = doc.transact();
        if !txn.has_missing_updates() {
            return;
        }
        (
            txn.encode_state_as_update_v1(&StateVector::default()),
            txn.state_vector(),
        )
    };
    match yjs::build_doc(Some(&state), []) {
        Ok(fresh) if fresh.transact().state_vector() != sv => {
            tracing::debug!("rebuilt doc to integrate stuck pending updates");
            *doc = fresh;
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "failed to rebuild doc"),
    }
}

impl From<yjs::InvalidUpdate> for DocError {
    fn from(e: yjs::InvalidUpdate) -> Self {
        DocError::InvalidUpdate(e.0)
    }
}
