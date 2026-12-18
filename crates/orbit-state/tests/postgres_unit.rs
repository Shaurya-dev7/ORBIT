//! Always-run `$0` unit tests for PostgreSQL configuration, URL redaction,
//! PgBouncer options, and embedded `migrations_pg` validity (no live Postgres required).

use orbit_state::{
    parse_database_url, redact_database_url, DatabaseBackend, PostgresConfig, MIGRATOR_PG,
};
use std::collections::HashSet;

#[test]
fn parse_database_url_supports_sqlite_postgres_and_rejects_unknown() {
    match parse_database_url("sqlite://.orbit-data/orbit.db").unwrap() {
        DatabaseBackend::Sqlite { path, .. } => assert_eq!(path, ".orbit-data/orbit.db"),
        other => panic!("expected sqlite backend, got {other:?}"),
    }
    match parse_database_url("sqlite::memory:").unwrap() {
        DatabaseBackend::Sqlite { path, .. } => assert_eq!(path, ":memory:"),
        other => panic!("expected sqlite memory backend, got {other:?}"),
    }
    match parse_database_url("postgres://orbit:secret@db.internal:5432/orbit").unwrap() {
        DatabaseBackend::Postgres(cfg) => assert!(cfg.url.starts_with("postgres://")),
        other => panic!("expected postgres backend, got {other:?}"),
    }
    match parse_database_url("postgresql://orbit:secret@db.internal:5432/orbit").unwrap() {
        DatabaseBackend::Postgres(cfg) => assert!(cfg.url.starts_with("postgresql://")),
        other => panic!("expected postgres backend, got {other:?}"),
    }
    assert!(parse_database_url("mysql://user:pass@localhost/orbit").is_err());
    assert!(parse_database_url("redis://localhost:6379").is_err());
}

#[test]
fn redact_database_url_hides_credentials_strictly() {
    assert_eq!(
        redact_database_url("postgres://orbit:supersecret@db.internal:5432/orbit?sslmode=require"),
        "postgres://orbit:***@db.internal:5432/orbit?sslmode=require"
    );
    assert_eq!(
        redact_database_url("postgresql://onlytoken@localhost:5432/orbit"),
        "postgresql://***@localhost:5432/orbit"
    );
    assert_eq!(
        redact_database_url("postgres://localhost:5432/orbit"),
        "postgres://localhost:5432/orbit"
    );
    assert_eq!(
        redact_database_url("sqlite://.orbit-data/orbit.db"),
        "sqlite://.orbit-data/orbit.db"
    );
}

#[test]
fn embedded_postgres_migrations_load_cleanly_and_pgbouncer_options_build() {
    let migrations: Vec<_> = MIGRATOR_PG.iter().collect();
    assert!(
        !migrations.is_empty(),
        "expected >= 1 embedded pg migration"
    );
    let mut versions = HashSet::new();
    for m in &migrations {
        assert!(
            versions.insert(m.version),
            "duplicate migration version {}",
            m.version
        );
        let sql_text = m.sql.as_str();
        assert!(
            !sql_text.trim().is_empty(),
            "empty migration SQL for {}",
            m.version
        );
        if m.version == 1 {
            assert!(
                sql_text.contains("CREATE TABLE IF NOT EXISTS tasks"),
                "expected tasks table in migration {}",
                m.version
            );
            assert!(
                sql_text.contains("FOR UPDATE SKIP LOCKED")
                    || sql_text.contains("idx_tasks_queued_dispatch"),
                "expected dispatch partial index in migration"
            );
        }
    }

    let mut cfg = PostgresConfig::from_url("postgres://orbit:secret@localhost:5432/orbit");
    cfg.pgbouncer_compatible = true;
    let opts = cfg
        .connect_options()
        .expect("pgbouncer connect options build");
    assert_eq!(opts.get_host(), "localhost");
    assert_eq!(opts.get_port(), 5432);
    assert_eq!(opts.get_username(), "orbit");
}
