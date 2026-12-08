# crdt-store — Architecture & Plan

Status: draft, 2026-12-08. Phases 0–3 done, phase 4 (TS packages + demo app) mostly done. `migrations/` holds the live schema;
`crates/crdt-store-core/src/doc_store.rs` documents the storage invariants.

A Rust service that stores and syncs Yjs (yrs) documents. Postgres is the hot store and
object storage (GCS first, via `object_store`) is the cold store. It ships with TypeScript and
Rust clients.

---

## 1. Design basics

- **Wire protocol:** standard y-protocols (sync step 1/2, update, awareness) over WebSocket, so
  stock Yjs providers work. One optional extension message for persistence acks (§3.2).
- **Auth:** a server token for backends; backends mint short-lived client tokens scoped to one
  doc and a permission (§6).
- **Doc lifecycle:** one in-memory `yrs::Doc` per active doc, evicted when idle (§3.6).
- **Persistence:** an append-only log of updates in Postgres, compacted into snapshots and
  archived to object storage (§3.4, §3.5). Updates are never acked before they are committed,
  and storage is never rewritten wholesale.
- **yrs:** 0.28, storing raw v1 updates directly (no `yrs-kvstore`).

---

## 2. Guarantees we want

- **G1 Durable ack:** The server broadcasts an update to peers, or acks it to the sender, only
  after the update is committed to Postgres.
- **G2 No lost edits on crash:** After `kill -9`, every acked update survives. Unacked updates
  are re-sent by clients on reconnect (Yjs sync step 1/2 does this already when the client still
  has its state).
- **G3 Multi-writer safe:** Any number of server processes can accept writes for the same doc
  without losing data. CRDT updates commute, so the log only needs to append. Single-writer
  coordination is needed only for compaction.
- **G4 Bounded hot storage:** Docs that go cold move to object storage, and Postgres keeps only
  a metadata row.
- **G5 History:** Optional point-in-time snapshots in object storage.

---

## 3. Components

```
 browser / node                      rust app
 ┌──────────────────┐               ┌──────────────────┐
 │ @crdt-store/      │               │ crdt-store-client │
 │  client (provider)│               │  (sdk + sync)     │
 │  sdk (server-side)│               └────────┬─────────┘
 └────────┬─────────┘                        │
          │  WS (y-protocols + ack ext) / HTTP│
 ┌────────▼───────────────────────────────────▼────────────┐
 │                  crdt-store-server (axum)                │
 │  auth ─ router ─ DocRegistry ─ DocActor (per active doc) │
 │                     │            │  yrs::Doc + awareness │
 │                     │            │  group-commit writer  │
 │            Compactor│  Archiver  │  broadcast            │
 └─────────────────────┼────────────┼──────────────────────┘
          LISTEN/NOTIFY│            │ INSERT update log
 ┌─────────────────────▼────────────▼───┐   ┌──────────────────────┐
 │ Postgres (hot)                       │   │ object_store (cold)   │
 │ docs, doc_updates, doc_snapshots     │──▶│ GCS / S3 / Azure / fs │
 └──────────────────────────────────────┘   └──────────────────────┘
```

### 3.1 DocActor (one per active doc, one tokio task)

All mutations of a doc go through a single task, which avoids lock juggling on `yrs::Doc`.

Write path for an incoming `SyncStep2` or `Update` message:

1. Decode and validate it with `Update::decode_v1`. Malformed or oversized updates are rejected
   before anything touches storage.
2. Push it into a **group-commit buffer**. The actor flushes the buffer every ≤5ms (configurable)
   or when it reaches N bytes: one `INSERT ... VALUES (...), (...)` in one transaction, which
   returns the assigned `seq` values.
3. After the commit: apply the update to the in-memory doc, broadcast it to local peers, send an
   ack to the sender, and `NOTIFY` other nodes.
4. If the commit fails, apply nothing, send the sender an error, and close the connection. The
   client re-syncs on reconnect, and its state vector sync re-sends the missing data.

Reads (`SyncStep1` from a new client) are answered from the in-memory doc. The doc only ever
contains committed data, so a read can never show state that might be lost.

### 3.2 Ack extension (optional for clients)

The y-protocols message type namespace is open. We add one server→client message:
`MSG_PERSISTED = 100`, framed like yrs custom messages (`[100, varbuf(varuint n)]`). `n` is
cumulative per connection: "the first `n` write messages you sent on this connection are
durable". A write message is any sync step 2 or update, including empty ones (so read-only
clients, whose handshake step 2 is empty, settle too). The counter resets with each
connection; unacked writes are resent by the next handshake's step 2.

- Stock `y-websocket` clients ignore unknown types, so they still work. They get G1 implicitly,
  because peers only see committed data, but they cannot tell when their own edit is saved.
- `@crdt-store/client` uses the ack for its `saved` state: true exactly when every local
  change has been acked (edits made offline count as unsaved until the reconnect handshake
  that carries them is acked).

Presence (awareness) is relayed without persistence. The server keeps its own small presence
map (`presence.rs`) because `yrs::sync::Awareness` is not `Send`; it applies y-protocols'
clock rules and announces a connection's clients as removed (clock + 1) when it closes.

### 3.3 Cross-node fanout (G3)

Every node can serve every doc. Postgres is the source of truth.

- After a commit, run `NOTIFY doc_updates, '<doc_id>:<seq>'`. The payload is small; the 8KB
  limit is not an issue.
- Each node `LISTEN`s once. When a doc is active locally and the notified seq is greater than
  that doc's `applied_seq`, the actor fetches `WHERE seq > applied_seq` and applies the rows.
- Lost notifications are harmless: each actor also polls its doc every few seconds as a safety
  net. Updates are idempotent, so applying one twice is a no-op in Yjs.

**Deferred:** v1 is single-server (decision 2026-12-07). The storage design stays
multi-writer-safe, so fanout can be added later without a data migration.

### 3.4 Compactor

The log grows without bound, so it has to be compacted.

- Trigger: a doc has more than `COMPACT_MAX_ROWS` uncompacted updates or more than
  `COMPACT_MAX_BYTES` of them, or it is being evicted.
- Run it in one transaction holding `pg_try_advisory_xact_lock(hash(doc_id))`, so there is a
  single compactor per doc even with multiple nodes:
  1. load the latest snapshot plus the updates in `(snapshot_seq, S]`;
  2. merge them (`yrs` `merge_updates_v1`, or apply to a fresh Doc and `encode_state_as_update_v1`);
  3. write a new `doc_snapshots` row at `seq = S`;
  4. delete the `doc_updates` rows with `seq <= S`.
- Updates that arrive concurrently get `seq > S` and are left alone.

### 3.5 Archiver (hot → cold) and loader

- **Archive** (`DocStore::archive`, implemented): under the doc's advisory lock, fold base +
  updates, PUT the snapshot to
  `{location}/docs/{doc_id}/{generation}/snapshots/{seq:020}.ybin`, then in the same PG
  transaction set `docs.cold_seq = S, docs.tier = 'cold'` and delete the hot snapshot and
  update rows `<= S`. It also records the snapshot as the latest history version.
  - No manifest object: `docs.cold_seq` points at the current snapshot, and the zero-padded
    keys list in seq order, which is enough to recover the latest one without Postgres.
  - `generation` is a UUID drawn when the doc row is created. Deleting a doc and re-creating
    the same id gets a new prefix, so snapshots left behind by a crash mid-delete can never be
    read as the new doc's.
  - Order matters. The object write must succeed **before** the PG delete. A crash in between
    leaves a duplicate, never a loss.
  - Snapshot keys include the seq, so they are never reused, and archiving runs under the
    doc's advisory lock. We do **not** rely on `PutMode::Create`: some S3-compatible stores ignore
    `If-None-Match: *` and overwrite (Garage v2.3 did, in testing). The startup probe detects
    this and logs a warning. GCS enforces it, so `put_if_absent` stays as a second line of defence.
- **History (G5)** (`DocStore::snapshot`): the same snapshot write, without deleting
  anything from Postgres. `docs.history_seq` / `history_at` record the newest snapshot so
  unchanged docs are skipped. History is simply the listing of `snapshots/`, archives
  included. `prune_snapshots(keep)` deletes all but the newest `keep`, never the one
  `cold_seq` points at.
- **Maintenance task** (`maintenance.rs`, in the server): every
  `CRDT_STORE_MAINTENANCE_INTERVAL_SECS` (60s) it
  1. archives docs with data in Postgres and no writes for `CRDT_STORE_ARCHIVE_AFTER_SECS`
     (7 days), skipping docs that are open on this server;
  2. snapshots docs that changed since their latest snapshot, at most every
     `CRDT_STORE_HISTORY_INTERVAL_SECS` (1 hour; a doc that never had one is snapshotted on
     the next round);
  3. prunes to `CRDT_STORE_HISTORY_KEEP` snapshots per doc (0 = keep all).

  At most 100 docs per step per round. Every step takes the per-doc try-lock, so a busy doc
  is skipped and retried next round, and running it on several servers is safe. A doc can
  also be snapshotted on demand (`POST /v1/docs/:id/snapshots`, the app's "Save version").
- **Restore is not built.** A Yjs doc cannot be rolled back; restoring a version means
  computing edits that turn the current content into the old content (at the Lexical level
  for rich text) and applying them as new updates.
- **Load:** the base is whichever covers more of the latest hot snapshot and the cold
  snapshot at `cold_seq`; add `doc_updates` with `seq > base_seq`. Read in one REPEATABLE READ
  transaction so a concurrent compaction can't pair a new base with an old update list. A cold
  doc that receives a write keeps the cold base until the next compaction writes a hot
  snapshot (`tier` goes back to `'hot'`).

### 3.7 yrs pending-update bug (found in phase 1)

yrs 0.28.2 (latest at the time of writing) can leave an update *stuck pending* when updates are applied one
at a time out of causal order, even after every dependency has arrived; the visible doc then
lacks content. The data is not lost: `encode_state_as_update_v1` includes pending structs,
and decoding that into a fresh `Doc` integrates them.

- Storage is unaffected: `yjs::build_doc` (used by every load) re-encodes into a fresh doc
  while pending data remains and progress is made. Covered by
  `stuck_pending_updates_are_integrated` and a 1000-seed property test (5000 checked once).
- **Phase 2 must handle it for the live in-memory doc.** After applying an update, if
  `has_missing_updates()` is still true, the DocActor should rebuild its doc from the encoded
  state (and re-attach observers), or at least do so when a later update arrives.
- Related, expected behaviour: while updates are pending, re-encoding folds their delete sets
  in, so the visible text of a reloaded doc can differ temporarily from one that applied the
  same updates live. Both converge once the dependencies arrive.
- Worth reporting upstream with the seed-970 history as a repro.

### 3.6 Memory eviction

When a doc has had no connections and no writes for `IDLE_EVICT`
(for example 60s), the actor exits. Nothing needs flushing, because every update is already in PG.

---

## 4. Postgres schema (first cut)

```sql
create table docs (
  id            text primary key,           -- caller-supplied [A-Za-z0-9_-]{1,128}, or UUIDv7
  generation    uuid not null default gen_random_uuid(),  -- object-store prefix, see §3.5
  created_at    timestamptz not null default now(),
  updated_at    timestamptz not null default now(),
  tier          text not null default 'hot', -- where the base snapshot lives: 'hot' | 'cold'
  next_seq      bigint not null default 1,    -- allocator (see note)
  cold_seq      bigint,                       -- seq covered by latest cold snapshot
  metadata      jsonb not null default '{}'
);

create table doc_updates (
  doc_id   text   not null references docs(id) on delete cascade,
  seq      bigint not null,
  payload  bytea  not null,      -- yjs v1 update
  origin   text,                  -- optional client/connection id for audit
  created_at timestamptz not null default now(),
  primary key (doc_id, seq)
);

create table doc_snapshots (
  doc_id   text   not null references docs(id) on delete cascade,
  seq      bigint not null,      -- covers all updates <= seq
  state    bytea  not null,      -- encode_state_as_update_v1
  state_vector bytea not null,
  created_at timestamptz not null default now(),
  primary key (doc_id, seq)
);
```

Seq allocation: `UPDATE docs SET next_seq = next_seq + $n ... RETURNING` inside the
group-commit transaction. This serializes writers on the docs row, which is fine at one flush
every few ms per doc. A global `bigserial` would avoid that, but it leaves gaps, which are
acceptable but make the "fetch seq > x" logic a little subtler. **Recommend a per-doc counter.**

Migrations: `sqlx migrate`, embedded with `sqlx::migrate!()` and run at startup (behind a flag).

---

## 5. Configuration (env)

The object store is built with `object_store` builders from env vars, not hand-rolled clients.

| Var | Example | Notes |
|---|---|---|
| `DATABASE_URL` | `postgres://…` | already in `.envrc` |
| `CRDT_STORE_BACKEND` | `gcs` \| `s3` \| `fs` \| `memory` | selects the builder (azure later if needed) |
| `CRDT_STORE_BUCKET` | `my-docs` | bucket or container; for `fs`, the root dir |
| `CRDT_STORE_ENDPOINT` | `http://localhost:9000` | optional endpoint override (S3-compatible stores, fake GCS) |
| `CRDT_STORE_LOCATION` | `prod/docs` | folder path (key prefix) inside the bucket; may be empty |
| (backend creds) | `GOOGLE_SERVICE_ACCOUNT`, `AWS_*`, … | passed through to `*Builder::from_env()` |
| `CRDT_STORE_SERVER_TOKEN` | ≥ 24 chars | backend bearer token; client-token signing key is derived from it |
| `CRDT_STORE_LISTEN` | `0.0.0.0:8080` | default `127.0.0.1:8080` |
| `CRDT_STORE_MIGRATE` | `false` | skip migrations at startup (default: run them) |
| `CRDT_STORE_DB_MAX_CONNECTIONS` | `16` | |
| `CRDT_STORE_MAX_UPDATE_BYTES` | `4194304` | largest update / WS message |
| `CRDT_STORE_CORS_ORIGINS` | `https://app.example` | comma-separated; unset = no CORS |
| `CRDT_STORE_IDLE_EVICT_SECS` | `60` | unload a doc from memory after this long unused |
| `CRDT_STORE_COMPACT_AFTER` | `500` | compact after this many updates |
| `CRDT_STORE_MAINTENANCE_INTERVAL_SECS` | `60` | 0 disables maintenance |
| `CRDT_STORE_ARCHIVE_AFTER_SECS` | `604800` | idle time before archiving; 0 disables |
| `CRDT_STORE_HISTORY_INTERVAL_SECS` | `3600` | min time between history snapshots; 0 disables |
| `CRDT_STORE_HISTORY_KEEP` | `0` | snapshots kept per doc; 0 = all |

Config is parsed once into a typed `Config` struct (`envy` or `clap` with `env`). Startup fails
fast on invalid config and runs a `check_store` probe (write, then read, then delete a sentinel
object).

---

## 6. API surface (v1)

HTTP endpoints need the server token (backend → server) unless noted otherwise.

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/v1/docs` | create a doc (`{"id"?}`) |
| `GET` | `/v1/docs` | list (`?after=&limit=`), ordered by id |
| `GET` | `/v1/docs/:id` | info: tier, last_seq, created/updated (server or client token) |
| `POST` | `/v1/docs/:id/token` | mint a client token (`{"perm"?, "ttl_secs"?}`; default write, 1h, max 24h) |
| `GET` | `/v1/docs/:id/state` | full state as a v1 update (`?sv=` for a diff) |
| `POST` | `/v1/docs/:id/updates` | apply a v1 update; 204 once durable (goes through the doc actor, so live clients see it) |
| `GET` | `/v1/docs/:id/snapshots` | versions, newest first: `{seq, size, created_at}` (server or client token) |
| `POST` | `/v1/docs/:id/snapshots` | save a version now: 201 `{seq, created: true}`, or 200 if unchanged; 400 if empty (writer) |
| `GET` | `/v1/docs/:id/snapshots/:seq` | one version as a v1 update (server or client token) |
| `DELETE` | `/v1/docs/:id` | disconnect everyone, delete hot and cold data |
| `GET` | `/v1/docs/:id/ws?token=` | WebSocket sync. Auth checked before the upgrade; close codes 4400 policy, 4404 no such doc, 4503 unavailable |
| `GET` | `/healthz`, `/readyz` | liveness, and readiness (PG + store reachable) |

Tokens (`auth.rs`): `v1.<base64url(json {doc, perm, exp})>.<base64url(hmac-sha256)>`. The
signing key is derived from `CRDT_STORE_SERVER_TOKEN`, so rotating it revokes all client
tokens. A read-only connection that sends a non-empty update is closed (4400).

---

## 7. Repository layout

Convert to a Cargo workspace plus a pnpm workspace:

```
crates/
  crdt-store-core/     # DocStore (PG + object store), yjs helpers, config
  crdt-store-server/   # axum: http, ws, doc_actor, registry, presence, auth
  crdt-store-client/   # rust: HTTP sdk + yrs sync client — not built yet
packages/
  sdk/                 # @crdt-store/sdk: server-side TS (docs, tokens, state, updates)
  client/              # @crdt-store/client: CrdtStoreProvider (Lexical Provider-compatible)
apps/
  web/                 # React Router 8 + LexKit demo app, Playwright e2e
scripts/test-server.ts # vitest global setup: builds and runs the real server
migrations/
docs/
```

Key crates: `yrs 0.28`, `axum 0.8`, `tokio`, `sqlx 0.9 (postgres, runtime-tokio, macros)`,
`object_store 0.14 (gcp, aws, azure)`, `tracing`, `thiserror`/`anyhow`.

On `yrs-axum` / `yrs-warp`: their broadcast groups apply updates before any persistence hook
runs, which breaks G1. We implement the small amount of y-protocols handling ourselves, using
`yrs::sync` types for encoding.

---

## 8. Phases

| # | Deliverable | Exit criteria |
|---|---|---|
| **0** ✅ | Workspace skeleton, config, migrations, object store adapter; PG via existing `DATABASE_URL`, GCS bucket `crdt-store-prod` | `cargo test` is green against local PG; ignored object-store test passes against GCS |
| **1** ✅ | Core storage: `DocStore` (create, append, load, updates_since, compact, archive, delete) | Done: random-history test (30 seeds, against PG, out-of-order delivery), concurrency test, 1000-seed fold property test, GCS cold round-trip (ignored test) |
| **2** ✅ | Server: DocActor with group commit, WS sync, REST, tokens, presence, idle eviction, background compaction | Done: 12 in-process e2e tests (Rust WS clients); **crash test** kills the real binary with SIGKILL mid-stream 3× and every acked edit survives |
| **3** ✅ | Maintenance task (archive, history, prune), snapshot API + SDK, app version history | Done: core tests (snapshots, pruning keeps cold base, candidate selection), 3 server tests, SDK test, Playwright history test, GCS round-trip incl. history (ignored test). Left: restore |
| **4** ◐ | TS sdk + client ✅, demo app ✅, Rust client | Done: 6 sdk + 7 provider tests against the real server; Playwright e2e (two browsers, formatting, presence, persistence). Left: Rust client, CI |
| **5** | Ops: metrics (Prometheus), structured logs, graceful shutdown, limits/backpressure | Load test numbers documented |

Phases 1–2 are the core. Everything after that is incremental.

---

## 9. Decisions (2026-12-07)

1. `CRDT_STORE_LOCATION` is a folder path (key prefix) inside the bucket. The service never
   creates buckets.
2. v1 runs as a single server. Cross-node fanout (§3.3) is deferred; advisory-lock compaction
   stays, since it costs nothing.
3. The API is our own; no compatibility with other Yjs servers.
4. Auth uses only tokens issued by this service (server token + minted client tokens).
5. Doc IDs: callers may choose them (`[A-Za-z0-9_-]{1,128}`); otherwise the server generates a
   UUIDv7.
6. Local dev: Postgres via the existing `DATABASE_URL` (no docker). Object storage is GCS from the
   start (`gs://crdt-store-prod/prod`); regular tests use the in-memory store, and the ignored
   `object_store` test hits the real bucket. No local S3 emulator.

## 10. Open questions

1. **Client-side encryption** of the offline IndexedDB cache: in scope?
