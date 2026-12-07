//! Runs against the Postgres in `DATABASE_URL`. `sqlx::test` creates a throwaway database
//! per test and applies the migrations.

use sqlx::PgPool;

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn schema_has_expected_tables(pool: PgPool) {
    let tables: Vec<String> = sqlx::query_scalar(
        "select table_name::text from information_schema.tables
         where table_schema = 'public' and table_name not like '\\_sqlx%'
         order by table_name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(tables, ["doc_snapshots", "doc_updates", "docs"]);
}

#[sqlx::test(migrator = "crdt_store_core::db::MIGRATOR")]
async fn deleting_a_doc_cascades(pool: PgPool) {
    sqlx::query("insert into docs (id) values ('d1')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("insert into doc_updates (doc_id, seq, payload) values ('d1', 1, '\\x00')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("insert into doc_snapshots (doc_id, seq, state, state_vector) values ('d1', 1, '\\x00', '\\x00')")
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("delete from docs where id = 'd1'")
        .execute(&pool)
        .await
        .unwrap();

    let left: i64 = sqlx::query_scalar(
        "select (select count(*) from doc_updates) + (select count(*) from doc_snapshots)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}
