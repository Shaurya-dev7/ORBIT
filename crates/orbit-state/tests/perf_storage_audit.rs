use orbit_state::{PostgresConfig, SqliteConfig, SqliteStore};
use sqlx::Row;

#[tokio::test]
async fn pool_configs_reject_zero_and_invalid_bounds() {
    let mut pg = PostgresConfig::from_url("postgres://user:pass@127.0.0.1:5432/orbit");
    assert!(pg.validate().is_ok());

    pg.max_connections = 0;
    assert!(pg.validate().is_err());

    pg.max_connections = 4;
    pg.min_connections = 8;
    assert!(pg.validate().is_err());

    pg.min_connections = 2;
    pg.acquire_timeout_secs = 0;
    assert!(pg.validate().is_err());

    let mut sq = SqliteConfig::default();
    assert!(sq.validate().is_ok());

    sq.reader_max_connections = 0;
    assert!(sq.validate().is_err());

    sq.reader_max_connections = 4;
    sq.max_lifetime_secs = 0;
    assert!(sq.validate().is_err());
}

#[tokio::test]
async fn explain_query_plan_uses_indexes_for_high_frequency_tenant_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("perf_audit.db");
    let store = SqliteStore::connect(&db_path, false)
        .await
        .expect("connect sqlite");

    // Verify EXPLAIN QUERY PLAN for core tenant list queries uses an index (no full-table SCAN).
    let queries = [
        (
            "list_tasks_for_tenant",
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks WHERE tenant_id = 'default' AND status = 'queued' ORDER BY created_at DESC LIMIT 50",
        ),
        (
            "list_workflows",
            "EXPLAIN QUERY PLAN SELECT workflow_id FROM workflows WHERE tenant_id = 'default' AND status = 'running' ORDER BY created_at DESC LIMIT 50",
        ),
        (
            "list_provider_keys",
            "EXPLAIN QUERY PLAN SELECT key_id FROM tenant_provider_keys WHERE tenant_id = 'default' ORDER BY priority_rank ASC",
        ),
        (
            "list_credit_ledger",
            "EXPLAIN QUERY PLAN SELECT entry_id FROM tenant_credit_ledger WHERE tenant_id = 'default' ORDER BY created_at DESC LIMIT 50",
        ),
        (
            "list_audit_events",
            "EXPLAIN QUERY PLAN SELECT seq_id FROM events WHERE tenant_id = 'default' ORDER BY seq_id DESC LIMIT 50",
        ),
        (
            "list_approvals",
            "EXPLAIN QUERY PLAN SELECT plan_id FROM execution_plans WHERE tenant_id = 'default' AND status = 'pending_approval' ORDER BY updated_at DESC LIMIT 50",
        ),
    ];

    for (name, sql) in queries {
        let rows = sqlx::query(sql)
            .fetch_all(store.reader_pool())
            .await
            .unwrap_or_else(|e| panic!("EXPLAIN failed for {name}: {e}"));
        let details: Vec<String> = rows
            .into_iter()
            .map(|r| r.get::<String, _>("detail"))
            .collect();
        let joined = details.join(" | ");
        assert!(
            joined.contains("USING INDEX") || joined.contains("USING COVERING INDEX"),
            "Query {name} must use an index, got plan: {joined}"
        );
        assert!(
            !joined.starts_with("SCAN "),
            "Query {name} performed a full table SCAN: {joined}"
        );
    }
}
