//! End-to-end tests: in-process server, Postgres from DATABASE_URL (throwaway DB per test),
//! in-memory object store, real WebSocket clients.

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use crdt_store_server::doc_actor::ActorConfig;
use sqlx::PgPool;
use yrs::{
    ClientID,
    sync::{AwarenessUpdate, Message, awareness::AwarenessUpdateEntry},
};

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn two_clients_converge_and_edits_are_durable_when_acked(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let token = s.token("d", "write").await;
    let mut a = s.connect("d", &token).await;
    let mut b = s.connect("d", &token).await;
    assert!(a.pump_until(|c| c.synced).await && b.pump_until(|c| c.synced).await);

    a.append("hello ").await;
    assert!(a.wait_persisted().await);
    // Acked means committed: Postgres already has it.
    assert_eq!(s.stored_text("d").await, "hello ");

    b.pump_until(|c| c.text() == "hello ").await;
    b.append("world").await;
    assert!(b.wait_persisted().await);
    assert!(
        a.pump_until(|c| c.text() == "hello world").await,
        "a: {:?}",
        a.text()
    );
    assert_eq!(s.stored_text("d").await, "hello world");
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn every_ack_is_backed_by_storage(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let mut c = s.connect("d", &s.token("d", "write").await).await;
    assert!(c.pump_until(|c| c.synced).await);

    for i in 0..40 {
        c.append(&format!("{i},")).await;
        if i % 7 == 0 {
            assert!(c.wait_persisted().await);
            let stored = s.stored_text("d").await;
            assert!(
                stored.ends_with(&format!("{i},")),
                "acked edit {i} missing: {stored}"
            );
        }
    }
    assert!(c.wait_persisted().await);
    assert_eq!(s.stored_text("d").await, c.text());
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn new_client_gets_existing_state(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let token = s.token("d", "write").await;
    let mut a = s.connect("d", &token).await;
    a.append("persisted text").await;
    assert!(a.wait_persisted().await);

    let mut late = s.connect("d", &token).await;
    assert!(
        late.pump_until(|c| c.synced && c.text() == "persisted text")
            .await
    );
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn read_only_clients_receive_but_cannot_write(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let mut writer = s.connect("d", &s.token("d", "write").await).await;
    let mut reader = s.connect("d", &s.token("d", "read").await).await;
    assert!(reader.pump_until(|c| c.synced).await);

    writer.append("from writer").await;
    assert!(writer.wait_persisted().await);
    assert!(reader.pump_until(|c| c.text() == "from writer").await);

    reader.append(" sneaky").await;
    reader.pump_for(Duration::from_millis(500)).await;
    assert_eq!(reader.closed.as_ref().map(|c| c.0), Some(4400));
    assert_eq!(s.stored_text("d").await, "from writer");
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn auth_rules(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    s.create_doc("other").await;
    let http = &s.http;
    let token = s.token("d", "write").await;

    // No / bad credentials.
    let r = http.get(s.url("/v1/docs")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = http
        .get(s.url("/v1/docs"))
        .bearer_auth("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // Client tokens cannot use server-only endpoints...
    let r = http
        .post(s.url("/v1/docs"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // ...or other docs.
    let r = http
        .get(s.url("/v1/docs/other/state"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // But can read their own.
    let r = http
        .get(s.url("/v1/docs/d/state"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // WebSocket upgrade is refused before the handshake completes.
    let refused = tokio_tungstenite::connect_async(format!("ws://{}/v1/docs/d/ws", s.addr)).await;
    assert!(refused.is_err());
    let refused =
        tokio_tungstenite::connect_async(format!("ws://{}/v1/docs/other/ws?token={token}", s.addr))
            .await;
    assert!(refused.is_err());

    // Tokens for missing docs are not minted.
    let r = http
        .post(s.url("/v1/docs/missing/token"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn rest_api(pool: PgPool) {
    let s = TestServer::start(pool).await;
    let http = &s.http;

    // Server-generated id.
    let r: serde_json::Value = http
        .post(s.url("/v1/docs"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let generated = r["id"].as_str().unwrap().to_owned();

    s.create_doc("mine").await;
    let r = http
        .post(s.url("/v1/docs"))
        .bearer_auth(SERVER_TOKEN)
        .json(&serde_json::json!({ "id": "mine" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let r = http
        .post(s.url("/v1/docs"))
        .bearer_auth(SERVER_TOKEN)
        .json(&serde_json::json!({ "id": "bad id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // A WS client sees updates posted over HTTP.
    let mut c = s.connect("mine", &s.token("mine", "write").await).await;
    assert!(c.pump_until(|c| c.synced).await);
    let r = http
        .post(s.url("/v1/docs/mine/updates"))
        .bearer_auth(SERVER_TOKEN)
        .body(standalone_update(42, "via http"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(s.stored_text("mine").await, "via http");
    assert!(c.pump_until(|c| c.text() == "via http").await);

    let r = http
        .post(s.url("/v1/docs/mine/updates"))
        .bearer_auth(SERVER_TOKEN)
        .body(vec![0xff, 0xff, 0xff])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // State endpoint returns a loadable update.
    let state = http
        .get(s.url("/v1/docs/mine/state"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let doc = crdt_store_core::yjs::build_doc(Some(&state), []).unwrap();
    assert_eq!(text_of(&doc), "via http");

    // Info and list.
    let info: serde_json::Value = http
        .get(s.url("/v1/docs/mine"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (info["tier"].as_str(), info["last_seq"].as_i64()),
        (Some("hot"), Some(1))
    );
    let list: serde_json::Value = http
        .get(s.url("/v1/docs?limit=10"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut ids: Vec<&str> = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    ids.sort();
    let mut expected = vec![generated.as_str(), "mine"];
    expected.sort();
    assert_eq!(ids, expected);
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn deleting_a_doc_disconnects_clients(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let mut c = s.connect("d", &s.token("d", "write").await).await;
    assert!(c.pump_until(|c| c.synced).await);

    let r = s
        .http
        .delete(s.url("/v1/docs/d"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    c.pump_for(Duration::from_millis(500)).await;
    assert!(c.closed.is_some());

    let r = s
        .http
        .delete(s.url("/v1/docs/d"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn connecting_to_a_missing_doc_closes_with_4404(pool: PgPool) {
    let s = TestServer::start(pool).await;
    // The server token is valid for any doc id, so the upgrade succeeds and the join fails.
    let mut c = s.connect("ghost", SERVER_TOKEN).await;
    c.pump_for(Duration::from_millis(500)).await;
    assert_eq!(c.closed.as_ref().map(|c| c.0), Some(4404));
}

fn presence(client: u64, clock: u32, json: &str) -> Message {
    Message::Awareness(AwarenessUpdate {
        clients: [(
            ClientID::new(client),
            AwarenessUpdateEntry {
                clock,
                json: Arc::from(json),
            },
        )]
        .into(),
    })
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn presence_is_relayed_and_cleared_on_disconnect(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let token = s.token("d", "write").await;
    let mut a = s.connect("d", &token).await;
    let mut b = s.connect("d", &token).await;
    assert!(a.pump_until(|c| c.synced).await && b.pump_until(|c| c.synced).await);

    a.send(presence(7, 1, r#"{"user":{"name":"Ada"}}"#)).await;
    assert!(
        b.pump_until(|c| c
            .awareness
            .iter()
            .any(|u| u.clients.contains_key(&ClientID::new(7))))
            .await
    );

    // A late joiner gets current presence on connect.
    let mut late = s.connect("d", &token).await;
    assert!(
        late.pump_until(|c| c
            .awareness
            .iter()
            .any(|u| u.clients.contains_key(&ClientID::new(7))))
            .await
    );

    a.close().await;
    let gone = |c: &WsClient| {
        c.awareness.iter().any(|u| {
            u.clients
                .get(&ClientID::new(7))
                .is_some_and(|e| &*e.json == "null")
        })
    };
    assert!(b.pump_until(gone).await, "b never saw client 7 leave");
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn idle_docs_are_evicted_and_reload_from_storage(pool: PgPool) {
    let s = TestServer::start_with(
        pool,
        ActorConfig {
            idle_evict: Duration::from_millis(200),
            ..ActorConfig::default()
        },
    )
    .await;
    s.create_doc("d").await;
    let token = s.token("d", "write").await;
    let mut c = s.connect("d", &token).await;
    c.append("before eviction").await;
    assert!(c.wait_persisted().await);
    assert_eq!(s.state.registry.active(), 1);
    c.close().await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while s.state.registry.active() > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(s.state.registry.active(), 0, "actor was not evicted");

    let mut again = s.connect("d", &token).await;
    assert!(again.pump_until(|c| c.text() == "before eviction").await);
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn compaction_runs_in_the_background(pool: PgPool) {
    let s = TestServer::start_with(
        pool,
        ActorConfig {
            compact_after: 10,
            ..ActorConfig::default()
        },
    )
    .await;
    s.create_doc("d").await;
    let mut c = s.connect("d", &s.token("d", "write").await).await;
    for i in 0..30 {
        c.append(&format!("{i} ")).await;
        assert!(c.wait_persisted().await);
    }
    // Let the spawned compaction finish.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let snapshots: i64 = sqlx::query_scalar("select count(*) from doc_snapshots")
        .fetch_one(s.store().pool())
        .await
        .unwrap();
    assert!(snapshots >= 1, "no compaction happened");
    assert_eq!(s.stored_text("d").await, c.text());
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn malformed_messages_close_the_connection(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let mut c = s.connect("d", &s.token("d", "write").await).await;
    assert!(c.pump_until(|c| c.synced).await);
    c.send_raw(vec![0x00, 0x02, 0x05, 0xff, 0xff]).await;
    c.pump_for(Duration::from_millis(500)).await;
    assert_eq!(c.closed.as_ref().map(|c| c.0), Some(4400));
}
