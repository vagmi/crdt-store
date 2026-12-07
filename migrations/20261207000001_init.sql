-- Documents. One row per doc, hot or cold.
create table docs (
    id          text        primary key,
    created_at  timestamptz not null default now(),
    updated_at  timestamptz not null default now(),
    tier        text        not null default 'hot' check (tier in ('hot', 'cold')),
    -- next seq to hand out for doc_updates; allocated inside the group-commit transaction
    next_seq    bigint      not null default 1 check (next_seq >= 1),
    -- highest seq covered by the latest snapshot in object storage (null = never archived)
    cold_seq    bigint,
    metadata    jsonb       not null default '{}'::jsonb
);

-- Append-only log of Yjs v1 updates. Rows are deleted only by compaction.
create table doc_updates (
    doc_id      text        not null references docs (id) on delete cascade,
    seq         bigint      not null,
    payload     bytea       not null,
    origin      text,
    created_at  timestamptz not null default now(),
    primary key (doc_id, seq)
);

-- Compacted state. A row at seq S covers every update with seq <= S.
create table doc_snapshots (
    doc_id       text        not null references docs (id) on delete cascade,
    seq          bigint      not null,
    state        bytea       not null,
    state_vector bytea       not null,
    created_at   timestamptz not null default now(),
    primary key (doc_id, seq)
);

-- Archiver scans for idle hot docs.
create index docs_tier_updated_at on docs (tier, updated_at);
