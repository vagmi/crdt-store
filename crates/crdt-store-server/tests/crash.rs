//! Crash test: run the real binary, stream edits over WebSocket, `kill -9` it while writes
//! are in flight, restart it, and check that every acknowledged edit survived.

mod common;

use std::{collections::HashSet, process::Stdio, time::Duration};

use common::*;
use sqlx::PgPool;
use tokio::process::{Child, Command};

fn test_db_url(pool: &PgPool) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let mut url = url::Url::parse(&base).unwrap();
    url.set_path(pool.connect_options().get_database().expect("test db name"));
    url.to_string()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn spawn_server(db_url: &str, port: u16) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crdt-store-server"));
    for (k, _) in std::env::vars() {
        if k.starts_with("CRDT_STORE_") {
            cmd.env_remove(k);
        }
    }
    let child = cmd
        .env("DATABASE_URL", db_url)
        .env("CRDT_STORE_LISTEN", format!("127.0.0.1:{port}"))
        .env("CRDT_STORE_SERVER_TOKEN", SERVER_TOKEN)
        .env("CRDT_STORE_BACKEND", "memory")
        .env("CRDT_STORE_MIGRATE", "false")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let http = reqwest::Client::new();
    for _ in 0..100 {
        if let Ok(r) = http
            .get(format!("http://127.0.0.1:{port}/readyz"))
            .send()
            .await
            && r.status().is_success()
        {
            return child;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server did not become ready");
}

async fn api(port: u16, path: &str, body: serde_json::Value) -> serde_json::Value {
    reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}{path}"))
        .bearer_auth(SERVER_TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn markers(text: &str) -> HashSet<String> {
    text.split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn acked_edits_survive_kill_9(pool: PgPool) {
    let db_url = test_db_url(&pool);
    let port = free_port();
    let mut server = spawn_server(&db_url, port).await;
    api(port, "/v1/docs", serde_json::json!({ "id": "crash" })).await;

    let mut acked_total = Vec::new();
    for round in 0..3 {
        let token = api(port, "/v1/docs/crash/token", serde_json::json!({})).await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut c = WsClient::connect(&format!(
            "ws://127.0.0.1:{port}/v1/docs/crash/ws?token={token}"
        ))
        .await;
        assert!(c.pump_until(|c| c.synced).await, "round {round}: no sync");
        // Writes sent so far are handshake messages; edits are numbered after them.
        let base = c.writes_sent;

        // Stream edits in bursts without waiting for acks, then kill mid-flight.
        let mut sent = Vec::new();
        for burst in 0..20 {
            for k in 0..15 {
                let marker = format!("r{round}b{burst}k{k}");
                c.append(&format!("{marker},")).await;
                sent.push(marker);
            }
            c.pump_for(Duration::from_millis(2)).await;
        }
        server.start_kill().unwrap(); // SIGKILL
        server.wait().await.unwrap();
        // Drain acks that were already on the wire before the kill.
        c.pump_for(Duration::from_millis(200)).await;

        let acked = (c.persisted.saturating_sub(base)) as usize;
        println!(
            "round {round}: sent {}, acked {acked} before kill",
            sent.len()
        );
        assert!(
            acked < sent.len(),
            "round {round}: everything was acked; kill came too late to test anything"
        );
        acked_total.extend(sent.into_iter().take(acked));

        server = spawn_server(&db_url, port).await;
    }

    // A fresh client on the restarted server must see every acked edit.
    let token = api(port, "/v1/docs/crash/token", serde_json::json!({})).await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut fresh = WsClient::connect(&format!(
        "ws://127.0.0.1:{port}/v1/docs/crash/ws?token={token}"
    ))
    .await;
    assert!(fresh.pump_until(|c| c.synced).await);
    let present = markers(&fresh.text());
    let missing: Vec<_> = acked_total
        .iter()
        .filter(|m| !present.contains(*m))
        .collect();
    assert!(
        missing.is_empty(),
        "acked edits lost after kill -9: {missing:?}"
    );
    assert!(
        !acked_total.is_empty(),
        "nothing was acked; test proves nothing"
    );
}
