-- Object-store keys for a doc live under docs/{id}/{generation}/. A new generation is drawn
-- every time a doc row is created, so if a doc is deleted and re-created with the same id,
-- snapshots from the old incarnation (e.g. left behind by a crash mid-delete) can never be
-- mistaken for the new one's.
alter table docs add column generation uuid not null default gen_random_uuid();

-- docs.tier now records where the doc's base snapshot lives:
--   'hot'  : latest base is a doc_snapshots row (or there is no snapshot yet)
--   'cold' : latest base is the object-store snapshot at cold_seq
