-- Additive SQLite migration: Feature 1 Phase F1.3 scoped CoW recovery,
-- per-file commit pre/post lineage, deterministic Saga compensators, and recovery audit log.

CREATE TABLE IF NOT EXISTS workspace_commit_files (
    commit_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    op_kind TEXT NOT NULL, -- 'upsert' | 'delete'
    pre_version INTEGER NOT NULL DEFAULT 0,
    pre_sha256 TEXT,
    pre_artifact_ref TEXT,
    post_version INTEGER NOT NULL DEFAULT 0,
    post_sha256 TEXT,
    post_artifact_ref TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (commit_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_commit_files_tenant_ws_task
    ON workspace_commit_files (tenant_id, workspace_id, task_id);

CREATE INDEX IF NOT EXISTS idx_workspace_commit_files_tenant_ws_path_ver
    ON workspace_commit_files (tenant_id, workspace_id, rel_path, post_version);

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
