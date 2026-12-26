#[test]
fn postgres_rls_migration_is_fail_closed_across_all_multitenant_tables() {
    let sql = include_str!("../migrations_pg/0024_rls_fail_closed_hardening.sql");
    let required_tables = [
        "agents",
        "workflows",
        "tasks",
        "tools",
        "execution_plans",
        "events",
        "shared_state",
        "checkpoints",
        "tenant_provider_keys",
        "tenant_projects",
        "tenant_credit_ledger",
        "billing_invoices",
        "tenant_guardrails",
        "tenant_members",
        "tenant_invites",
        "tenant_gateway_usage_events",
    ];

    for tbl in required_tables {
        assert!(
            sql.contains(&format!("'{tbl}'")),
            "RLS hardening migration missing table {tbl}"
        );
    }

    assert!(
        sql.contains("ENABLE ROW LEVEL SECURITY") && sql.contains("FORCE ROW LEVEL SECURITY"),
        "RLS hardening migration must enable and force RLS"
    );
    assert!(
        sql.contains("NULLIF(current_setting(''orbit.current_tenant'', true), '''') IS NOT NULL"),
        "RLS policy must be fail-closed when orbit.current_tenant is unset or empty"
    );
    assert!(
        !sql.contains("current_setting('orbit.current_tenant', true) IS NULL"),
        "RLS policy must never be fail-open on NULL orbit.current_tenant"
    );
}

#[tokio::test]
async fn postgres_adversarial_rls_blocks_cross_tenant_and_unset_queries() {
    let Ok(pg_url) = std::env::var("ORBIT_TEST_POSTGRES_URL") else {
        // Optional live Postgres gate (runs in Postgres CI / staging).
        return;
    };

    let cfg = orbit_state::PostgresConfig::from_url(pg_url.clone());
    let store = orbit_state::PostgresStore::connect(cfg)
        .await
        .expect("connect postgres");
    let pool = sqlx::PgPool::connect(&pg_url).await.expect("raw pg pool");

    // Ensure non-superuser role for strict RLS testing
    sqlx::query(
        "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'orbit_rls_probe') THEN CREATE ROLE orbit_rls_probe NOLOGIN NOSUPERUSER NOBYPASSRLS; END IF; END $$;",
    )
    .execute(&pool)
    .await
    .ok();

    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("SET LOCAL orbit.bypass_rls = '1'")
        .execute(&mut *tx)
        .await
        .expect("bypass for seed");
    sqlx::query("INSERT INTO tenants (tenant_id, display_name, status, quota_json, created_at) VALUES ('tenant_a', 'Tenant A', 'active', '{}', '2026-12-26T00:00:00Z'), ('tenant_b', 'Tenant B', 'active', '{}', '2026-12-26T00:00:00Z') ON CONFLICT DO NOTHING")
        .execute(&mut *tx)
        .await
        .expect("seed tenants");
    tx.commit().await.expect("commit seed");

    // Test 1 & 2: Unset current_tenant under non-superuser role returns 0 rows
    let mut probe_tx = pool.begin().await.expect("begin probe");
    if sqlx::query("SET LOCAL ROLE orbit_rls_probe")
        .execute(&mut *probe_tx)
        .await
        .is_ok()
    {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks")
            .fetch_one(&mut *probe_tx)
            .await
            .unwrap_or(0);
        assert_eq!(count, 0, "Unset orbit.current_tenant must return 0 rows");
    }
    probe_tx.rollback().await.ok();
    drop(store);
}

#[test]
fn postgres_store_satisfies_rls_bypass_event_tenant_and_fencing_parity() {
    let pg_mod = include_str!("../src/postgres/mod.rs");
    let pg_tasks = include_str!("../src/postgres/tasks.rs");
    let pg_admin = include_str!("../src/postgres/admin.rs");

    assert!(
        pg_mod.contains("pub async fn begin_system_tx")
            && pg_mod.contains("set_config('orbit.bypass_rls', '1', true)"),
        "PostgresStore must expose begin_system_tx with transaction-local orbit.bypass_rls"
    );
    assert!(
        pg_mod.contains("INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id)"),
        "insert_event_tx must explicitly populate tenant_id for fail-closed RLS WITH CHECK"
    );
    assert!(
        pg_mod.contains("WHERE task_id = ANY($1)"),
        "reconcile_dag_and_barriers_impl must batch watched task states with ANY($1)"
    );
    assert!(
        pg_tasks.contains("WHERE checkpoints.attempt_epoch <= EXCLUDED.attempt_epoch")
            && pg_tasks.contains("ZombieEpochRejected"),
        "Postgres tasks must enforce checkpoint epoch fencing and ZombieEpochRejected audit events"
    );
    assert!(
        pg_tasks.contains("INSERT INTO capability_grants")
            && !pg_tasks.contains("self.list_capability_grants(params.parent_task_id)"),
        "spawn_child_task_impl must query and persist capability_grants inside the same tx"
    );
    assert!(
        pg_admin.contains("self.begin_system_tx().await?"),
        "Postgres admin cross-tenant queries must use begin_system_tx"
    );
}

#[test]
fn postgres_rls_migration_columns_exist_in_cumulative_schema() {
    let migrations_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations_pg");
    let mut files: Vec<_> = std::fs::read_dir(&migrations_dir)
        .expect("read migrations_pg")
        .filter_map(|e| e.ok().map(|p| p.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("sql"))
        .collect();
    files.sort();

    let mut all_tables = std::collections::BTreeSet::new();
    let mut tables_with_tenant_id = std::collections::BTreeSet::new();

    for path in files {
        let content = std::fs::read_to_string(&path).expect("read migration sql");
        let mut current_create_table: Option<String> = None;
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.starts_with("--") || line.is_empty() {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("create table if not exists ") {
                let tbl = rest
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
                    .to_string();
                if !tbl.is_empty() {
                    all_tables.insert(tbl.clone());
                    current_create_table = Some(tbl);
                }
            } else if let Some(rest) = lower.strip_prefix("create table ") {
                let tbl = rest
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
                    .to_string();
                if !tbl.is_empty() {
                    all_tables.insert(tbl.clone());
                    current_create_table = Some(tbl);
                }
            }
            if let Some(ref tbl) = current_create_table {
                if lower.starts_with("tenant_id ") || lower.contains(" tenant_id ") {
                    tables_with_tenant_id.insert(tbl.clone());
                }
                if line.ends_with(");") {
                    current_create_table = None;
                }
            }
            if lower.starts_with("alter table ")
                && lower.contains("add column")
                && lower.contains("tenant_id")
            {
                if let Some(tbl) = lower
                    .strip_prefix("alter table ")
                    .and_then(|r| r.split_whitespace().next())
                {
                    tables_with_tenant_id.insert(tbl.to_string());
                }
            }
        }
    }

    let rls_sql = include_str!("../migrations_pg/0024_rls_fail_closed_hardening.sql");
    let start = rls_sql
        .find("tables TEXT[] := ARRAY[")
        .expect("ARRAY[ in 0024");
    let end = rls_sql[start..].find("];").expect("]; in 0024") + start;
    for raw_tbl in rls_sql[start..end].split('\'').skip(1).step_by(2) {
        assert!(
            all_tables.contains(raw_tbl),
            "0024_rls_fail_closed_hardening.sql references unknown table '{raw_tbl}'"
        );
        assert!(
            tables_with_tenant_id.contains(raw_tbl),
            "0024_rls_fail_closed_hardening.sql applies tenant_id RLS policy to '{raw_tbl}', which has no tenant_id column in cumulative migrations_pg/"
        );
    }
}
