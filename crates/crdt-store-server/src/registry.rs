//! Active documents: one `DocActor` per doc that has connections or recent requests.
//!
//! Eviction is race-free without a per-request lock: an idle actor removes its own entry only
//! while holding the map lock *and* seeing an empty inbox. A request that still slips into the
//! old inbox afterwards is dropped with its reply channel, which `request` treats as "actor
//! gone" and retries against a fresh actor. Commands without a reply channel (`Ws`, `Leave`)
//! come only from joined connections, and an actor with connections never evicts itself.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use crdt_store_core::{DocId, DocStore};
use tokio::sync::{mpsc, oneshot};

use crate::doc_actor::{ActorConfig, Cmd, ConnId, DocActor, DocError};

/// Inbox size per doc. Senders wait when it is full, which backpressures socket readers.
const INBOX: usize = 1024;

#[derive(Clone)]
pub struct Registry {
    inner: Arc<Inner>,
}

struct Inner {
    docs: Mutex<HashMap<DocId, Entry>>,
    store: DocStore,
    cfg: ActorConfig,
    next_epoch: AtomicU64,
    next_conn: AtomicU64,
}

struct Entry {
    tx: mpsc::Sender<Cmd>,
    epoch: u64,
}

impl Registry {
    pub fn new(store: DocStore, cfg: ActorConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                docs: Mutex::new(HashMap::new()),
                store,
                cfg,
                next_epoch: AtomicU64::new(1),
                next_conn: AtomicU64::new(1),
            }),
        }
    }

    pub fn store(&self) -> &DocStore {
        &self.inner.store
    }

    pub fn next_conn_id(&self) -> ConnId {
        self.inner.next_conn.fetch_add(1, Ordering::Relaxed)
    }

    /// Whether `id` has a running actor (open connections or recent requests).
    pub fn is_active(&self, id: &DocId) -> bool {
        self.inner
            .docs
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|e| !e.tx.is_closed())
    }

    /// Number of docs with a running actor.
    pub fn active(&self) -> usize {
        self.inner.docs.lock().unwrap().len()
    }

    /// The inbox for `id`, starting an actor if none is running.
    pub fn sender(&self, id: &DocId) -> mpsc::Sender<Cmd> {
        let mut docs = self.inner.docs.lock().unwrap();
        if let Some(e) = docs.get(id)
            && !e.tx.is_closed()
        {
            return e.tx.clone();
        }
        let (tx, rx) = mpsc::channel(INBOX);
        let epoch = self.inner.next_epoch.fetch_add(1, Ordering::Relaxed);
        let actor = DocActor::new(
            id.clone(),
            self.inner.store.clone(),
            self.clone(),
            epoch,
            self.inner.cfg.clone(),
            rx,
        );
        tokio::spawn(actor.run());
        docs.insert(
            id.clone(),
            Entry {
                tx: tx.clone(),
                epoch,
            },
        );
        tx
    }

    /// Sends a command built around a reply channel and waits for the reply, retrying if the
    /// actor went away in between (eviction race). Retrying a write is safe: Yjs updates are
    /// idempotent.
    pub async fn request<T>(
        &self,
        id: &DocId,
        make: impl Fn(oneshot::Sender<Result<T, DocError>>) -> Cmd,
    ) -> Result<T, DocError> {
        for _ in 0..3 {
            let (reply, rx) = oneshot::channel();
            if self.sender(id).send(make(reply)).await.is_err() {
                continue;
            }
            match rx.await {
                Ok(result) => return result,
                Err(_) => continue,
            }
        }
        Err(DocError::Unavailable)
    }

    /// Called by an idle actor. Removes its entry if nothing is queued; returns whether the
    /// actor should stop.
    pub(crate) fn remove_if_idle(&self, id: &DocId, epoch: u64, rx: &mpsc::Receiver<Cmd>) -> bool {
        let mut docs = self.inner.docs.lock().unwrap();
        match docs.get(id) {
            Some(e) if e.epoch == epoch => {
                if !rx.is_empty() {
                    return false;
                }
                docs.remove(id);
                true
            }
            // Replaced or removed already (e.g. by `shutdown_doc`): just stop.
            _ => true,
        }
    }

    pub(crate) fn remove(&self, id: &DocId, epoch: u64) {
        let mut docs = self.inner.docs.lock().unwrap();
        if docs.get(id).is_some_and(|e| e.epoch == epoch) {
            docs.remove(id);
        }
    }

    /// Stops the doc's actor, disconnecting everyone. Used before deleting a doc.
    pub async fn shutdown_doc(&self, id: &DocId) {
        let entry = self.inner.docs.lock().unwrap().remove(id);
        if let Some(e) = entry {
            let (reply, rx) = oneshot::channel();
            if e.tx.send(Cmd::Shutdown { reply }).await.is_ok() {
                let _ = rx.await;
            }
        }
    }
}
