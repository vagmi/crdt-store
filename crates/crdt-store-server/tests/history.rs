//! Maintenance (archiving, history snapshots, pruning) and the snapshot API.

mod common;

use std::time::Duration;

use common::*;
use crdt_store_core::{DocId, Tier};
use crdt_store_server::{
    doc_actor::ActorConfig,
    maintenance::{MaintenanceConfig, Report, run_once},
};
use sqlx::PgPool;

fn fast_actors() -> ActorConfig {
    ActorConfig {
        idle_evict: Duration::from_millis(100),
        ..ActorConfig::default()
    }
}

/// Archive and snapshot anything changed, immediately.
fn eager(keep: usize) -> MaintenanceConfig {
    MaintenanceConfig {
        interval: None,
        archive_after: Some(Duration::ZERO),
        history_every: Some(Duration::ZERO),
        history_keep: keep,
    }
}

async fn wait_inactive(s: &TestServer, doc: &str) {
    let id = DocId::new(doc).unwrap();
    for _ in 0..60 {
        if !s.state.registry.is_active(&id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{doc} never went idle");
}

async fn write(s: &TestServer, doc: &str, text: &str) -> WsClient {
    let mut c = s.connect(doc, &s.token(doc, "write").await).await;
    assert!(c.pump_until(|c| c.synced).await);
    c.append(text).await;
    assert!(c.wait_persisted().await);
    c
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn maintenance_archives_idle_docs_and_skips_open_ones(pool: PgPool) {
    let s = TestServer::start_with(pool, fast_actors()).await;
    s.create_doc("idle").await;
    s.create_doc("open").await;
    s.create_doc("never-written").await;

    write(&s, "idle", "gone quiet").await.close().await;
    let _open = write(&s, "open", "still here").await;
    wait_inactive(&s, "idle").await;

    let cfg = MaintenanceConfig {
        history_every: None,
        ..eager(0)
    };
    let report = run_once(&s.state.registry, &cfg).await;
    assert_eq!(
        report,
        Report {
            archived: 1,
            skipped: 1,
            ..Report::default()
        }
    );
    let tier = |d: &str| {
        let store = s.store().clone();
        let id = DocId::new(d).unwrap();
        async move { store.tier(&id).await.unwrap() }
    };
    assert_eq!(tier("idle").await, Tier::Cold);
    assert_eq!(tier("open").await, Tier::Hot);

    // Nothing left to do for the archived doc.
    assert_eq!(run_once(&s.state.registry, &cfg).await.archived, 0);

    // The archived doc loads from the object store and takes new writes.
    let mut again = s.connect("idle", &s.token("idle", "write").await).await;
    assert!(again.pump_until(|c| c.text() == "gone quiet").await);
    again.append(" again").await;
    assert!(again.wait_persisted().await);
    assert_eq!(s.stored_text("idle").await, "gone quiet again");
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn history_snapshots_are_taken_listed_and_pruned(pool: PgPool) {
    let s = TestServer::start_with(pool, fast_actors()).await;
    s.create_doc("h").await;
    let mut c = write(&s, "h", "one").await;
    let cfg = MaintenanceConfig {
        archive_after: None,
        ..eager(2)
    };

    assert_eq!(run_once(&s.state.registry, &cfg).await.snapshotted, 1);
    assert_eq!(
        run_once(&s.state.registry, &cfg).await,
        Report::default(),
        "unchanged"
    );
    for word in [" two", " three"] {
        c.append(word).await;
        assert!(c.wait_persisted().await);
        let r = run_once(&s.state.registry, &cfg).await;
        assert_eq!(r.snapshotted, 1);
    }

    // keep = 2: the first version was pruned.
    let list: serde_json::Value = s
        .http
        .get(s.url("/v1/docs/h/snapshots"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let seqs: Vec<i64> = list["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs.len(), 2, "{list}");
    assert!(seqs[0] > seqs[1], "newest first");

    let newest = s
        .http
        .get(s.url(&format!("/v1/docs/h/snapshots/{}", seqs[0])))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let doc = crdt_store_core::yjs::build_doc(Some(&newest), []).unwrap();
    assert_eq!(text_of(&doc), "one two three");

    let older = s
        .http
        .get(s.url(&format!("/v1/docs/h/snapshots/{}", seqs[1])))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let doc = crdt_store_core::yjs::build_doc(Some(&older), []).unwrap();
    assert_eq!(text_of(&doc), "one two");
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn snapshot_api(pool: PgPool) {
    let s = TestServer::start(pool).await;
    s.create_doc("d").await;
    let http = &s.http;
    let reader = s.token("d", "read").await;
    let writer = s.token("d", "write").await;
    let post = |token: String| {
        let req = http.post(s.url("/v1/docs/d/snapshots")).bearer_auth(token);
        async move { req.send().await.unwrap() }
    };

    // Empty doc: nothing to snapshot.
    assert_eq!(post(writer.clone()).await.status(), 400);

    let _c = write(&s, "d", "saved version").await;
    let r = post(writer.clone()).await;
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(
        (body["seq"].as_i64(), body["created"].as_bool()),
        (Some(1), Some(true))
    );
    assert_eq!(post(writer.clone()).await.status(), 200, "unchanged");

    // Readers can list and fetch but not create.
    assert_eq!(post(reader.clone()).await.status(), 403);
    let r = http
        .get(s.url("/v1/docs/d/snapshots"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = http
        .get(s.url("/v1/docs/d/snapshots/1"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = http
        .get(s.url("/v1/docs/d/snapshots/99"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let r = http
        .get(s.url("/v1/docs/missing/snapshots"))
        .bearer_auth(SERVER_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}
