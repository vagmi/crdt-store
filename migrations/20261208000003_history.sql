-- Version history: the newest object-store snapshot taken for history (or by archiving),
-- so the maintenance task can skip docs that have not changed since.
alter table docs add column history_seq bigint;
alter table docs add column history_at timestamptz;
