-- Additive PostgreSQL migration: Feature 1 Phase F1.3 scoped CoW recovery,
-- per-file commit pre/post lineage, deterministic Saga compensators, and recovery audit log
-- with fail-closed Row-Level Security matching 0036_f1_signed_receipts.sql conventions.

CREATE TABLE IF NOT EXISTS workspace_commit_files (
    commit_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    op_kind TEXT NOT NULL, -- 'upsert' | 'delete'
    pre_version BIGINT NOT NULL DEFAULT 0,
    pre_sha256 TEXT,
    pre_artifact_ref TEXT,
    post_version BIGINT NOT NULL DEFAULT 0,
    post_sha256 TEXT,
    post_artifact_ref TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (commit_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_commit_files_tenant_ws_task
    ON workspace_commit_files (tenant_id, workspace_id, task_id);

CREATE INDEX IF NOT EXISTS idx_workspace_commit_files_tenant_ws_path_ver
    ON workspace_commit_files (tenant_id, workspace_id, rel_path, post_version);

ALTER TABLE workspace_commit_files ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_commit_files FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON workspace_commit_files;
CREATE POLICY orbit_tenant_isolation ON workspace_commit_files
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    );

CREATE TABLE IF NOT EXISTS saga_compensators (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    tool_id TEXT NOT NULL,
    compensator_tool_id TEXT NOT NULL,
    arg_mapping_json TEXT NOT NULL,
    reversibility_class TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, tool_id)
);

ALTER TABLE saga_compensators ENABLE ROW LEVEL SECURITY;
ALTER TABLE saga_compensators FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON saga_compensators;
CREATE POLICY orbit_tenant_isolation ON saga_compensators
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    );

CREATE TABLE IF NOT EXISTS recovery_executions (
    recovery_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    target_task_id TEXT NOT NULL,
    recovery_scope TEXT NOT NULL,
    status TEXT NOT NULL,
    reverted_files_json TEXT NOT NULL,
    skipped_conflicts_json TEXT NOT NULL,
    compensated_sagas_json TEXT NOT NULL,
    untouched_irreversible_json TEXT NOT NULL,
    actor TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_recovery_executions_tenant_ws_time
    ON recovery_executions (tenant_id, workspace_id, created_at);

ALTER TABLE recovery_executions ENABLE ROW LEVEL SECURITY;
ALTER TABLE recovery_executions FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON recovery_executions;
CREATE POLICY orbit_tenant_isolation ON recovery_executions
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    );
