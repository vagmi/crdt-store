//! Shared helpers: an in-process server and a y-protocols WebSocket client built on yrs.

#![allow(dead_code)]

use std::{net::SocketAddr, sync::Arc, time::Duration};

use crdt_store_core::{BlobStore, DocId, DocStore, StorageBackend, StorageConfig};
use crdt_store_server::{
    AppState, Config,
    doc_actor::{ActorConfig, MSG_PERSISTED},
    maintenance::MaintenanceConfig,
    serve,
};
use futures::{SinkExt, StreamExt};
use object_store::{memory::InMemory, path::Path};
use sqlx::PgPool;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite};
use yrs::{
    Doc, GetString, ReadTxn, StateVector, Text, TextRef, Transact, Update,
    encoding::read::Read,
    sync::{AwarenessUpdate, Message, SyncMessage},
    updates::{
        decoder::{Decode, DecoderV1},
        encoder::Encode,
    },
};

pub const SERVER_TOKEN: &str = "test-server-token-0123456789abcdef";

pub struct TestServer {
    pub addr: SocketAddr,
    pub state: AppState,
    pub http: reqwest::Client,
}

pub fn test_config(actor: ActorConfig) -> Config {
    Config {
        database_url: String::new(),
        listen: ([127, 0, 0, 1], 0).into(),
        db_max_connections: 8,
        run_migrations: false,
        server_token: SERVER_TOKEN.into(),
        max_update_bytes: 4 << 20,
        cors_origins: vec![],
        actor,
        // Tests drive maintenance explicitly with `maintenance::run_once`.
        maintenance: MaintenanceConfig {
            interval: None,
            ..MaintenanceConfig::default()
        },
        storage: StorageConfig {
            backend: StorageBackend::Memory,
            bucket: String::new(),
            endpoint: None,
            location: Path::default(),
            region: None,
        },
    }
}

impl TestServer {
    pub async fn start(pool: PgPool) -> Self {
        Self::start_with(pool, ActorConfig::default()).await
    }

    pub async fn start_with(pool: PgPool, actor: ActorConfig) -> Self {
        let blobs =
            BlobStore::with_location(Arc::new(InMemory::new()), Path::default(), "mem".into());
        let state = AppState::new(DocStore::new(pool, blobs), test_config(actor));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, state.clone(), std::future::pending()));
        Self {
            addr,
            state,
            http: reqwest::Client::new(),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    pub fn store(&self) -> &DocStore {
        self.state.registry.store()
    }

    pub async fn create_doc(&self, id: &str) {
        let r = self
            .http
            .post(self.url("/v1/docs"))
            .bearer_auth(SERVER_TOKEN)
            .json(&serde_json::json!({ "id": id }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    }

    pub async fn token(&self, doc: &str, perm: &str) -> String {
        let r: serde_json::Value = self
            .http
            .post(self.url(&format!("/v1/docs/{doc}/token")))
            .bearer_auth(SERVER_TOKEN)
            .json(&serde_json::json!({ "perm": perm }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        r["token"].as_str().unwrap().to_owned()
    }

    pub async fn connect(&self, doc: &str, token: &str) -> WsClient {
        WsClient::connect(&format!(
            "ws://{}/v1/docs/{doc}/ws?token={token}",
            self.addr
        ))
        .await
    }

    /// The doc as stored in Postgres (not the server's memory).
    pub async fn stored_text(&self, doc: &str) -> String {
        let state = self.store().load(&DocId::new(doc).unwrap()).await.unwrap();
        text_of(&state.build_doc().unwrap())
    }
}

pub fn text_of(doc: &Doc) -> String {
    doc.get_or_insert_text("t").get_string(&doc.transact())
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A minimal Yjs client: a doc with text "t", speaking y-protocols + MSG_PERSISTED.
pub struct WsClient {
    pub doc: Doc,
    pub text: TextRef,
    ws: Ws,
    /// Write messages (sync step 2 / update) sent.
    pub writes_sent: u64,
    /// Highest MSG_PERSISTED count received.
    pub persisted: u64,
    pub awareness: Vec<AwarenessUpdate>,
    pub closed: Option<(u16, String)>,
    /// Set once the server's sync step 2 (answer to our step 1) has arrived.
    pub synced: bool,
}

impl WsClient {
    pub async fn connect(url: &str) -> Self {
        let (ws, _) = connect_async(url).await.expect("ws connect");
        let doc = Doc::new();
        let text = doc.get_or_insert_text("t");
        let mut c = Self {
            doc,
            text,
            ws,
            writes_sent: 0,
            persisted: 0,
            awareness: vec![],
            closed: None,
            synced: false,
        };
        let sv = c.doc.transact().state_vector();
        c.send(Message::Sync(SyncMessage::SyncStep1(sv))).await;
        c
    }

    pub async fn send(&mut self, msg: Message) {
        if matches!(
            msg,
            Message::Sync(SyncMessage::SyncStep2(_) | SyncMessage::Update(_))
        ) {
            self.writes_sent += 1;
        }
        self.ws
            .send(tungstenite::Message::Binary(msg.encode_v1().into()))
            .await
            .unwrap();
    }

    pub async fn send_raw(&mut self, bytes: Vec<u8>) {
        let _ = self
            .ws
            .send(tungstenite::Message::Binary(bytes.into()))
            .await;
    }

    /// Appends `s` to the text and sends the update.
    pub async fn append(&mut self, s: &str) {
        let update = {
            let mut txn = self.doc.transact_mut();
            let before = txn.state_vector();
            let len = self.text.len(&txn);
            self.text.insert(&mut txn, len, s);
            txn.encode_state_as_update_v1(&before)
        };
        self.send(Message::Sync(SyncMessage::Update(update))).await;
    }

    pub fn text(&self) -> String {
        text_of(&self.doc)
    }

    /// Reads and handles messages until `done` holds, the socket closes, or 5s pass.
    pub async fn pump_until(&mut self, done: impl Fn(&Self) -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !done(self) {
            if self.closed.is_some() {
                return false;
            }
            let next = tokio::time::timeout_at(deadline, self.ws.next()).await;
            match next {
                Err(_) => return false,
                Ok(None) | Ok(Some(Err(_))) => {
                    self.closed.get_or_insert((1006, String::new()));
                    return false;
                }
                Ok(Some(Ok(msg))) => self.on_message(msg).await,
            }
        }
        true
    }

    /// Handles whatever arrives within `d`.
    pub async fn pump_for(&mut self, d: Duration) {
        let deadline = tokio::time::Instant::now() + d;
        while self.closed.is_none() {
            match tokio::time::timeout_at(deadline, self.ws.next()).await {
                Err(_) => return,
                Ok(Some(Ok(msg))) => self.on_message(msg).await,
                _ => {
                    self.closed.get_or_insert((1006, String::new()));
                }
            }
        }
    }

    pub async fn wait_persisted(&mut self) -> bool {
        let target = self.writes_sent;
        self.pump_until(|c| c.persisted >= target).await
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }

    async fn on_message(&mut self, msg: tungstenite::Message) {
        let bytes = match msg {
            tungstenite::Message::Binary(b) => b,
            tungstenite::Message::Close(frame) => {
                self.closed = Some(
                    frame
                        .map(|f| (u16::from(f.code), f.reason.to_string()))
                        .unwrap_or((1005, String::new())),
                );
                return;
            }
            _ => return,
        };
        match Message::decode_v1(&bytes).expect("server sent undecodable message") {
            Message::Sync(SyncMessage::SyncStep1(sv)) => {
                let diff = self.doc.transact().encode_state_as_update_v1(&sv);
                self.send(Message::Sync(SyncMessage::SyncStep2(diff))).await;
            }
            Message::Sync(SyncMessage::SyncStep2(u)) => {
                self.apply(&u);
                self.synced = true;
            }
            Message::Sync(SyncMessage::Update(u)) => self.apply(&u),
            Message::Awareness(u) => self.awareness.push(u),
            Message::Custom(MSG_PERSISTED, data) => {
                let n: u64 = DecoderV1::from(data.as_slice()).read_var().unwrap();
                assert!(n >= self.persisted, "persisted count went backwards");
                self.persisted = n;
            }
            _ => {}
        }
    }

    fn apply(&mut self, u: &[u8]) {
        self.doc
            .transact_mut()
            .apply_update(Update::decode_v1(u).unwrap())
            .unwrap();
    }
}

/// An update appending `s` to a fresh doc's text "t", authored by `client_id`.
pub fn standalone_update(client_id: u64, s: &str) -> Vec<u8> {
    let doc = Doc::with_client_id(client_id);
    let text = doc.get_or_insert_text("t");
    let mut txn = doc.transact_mut();
    text.insert(&mut txn, 0, s);
    txn.encode_state_as_update_v1(&StateVector::default())
}
