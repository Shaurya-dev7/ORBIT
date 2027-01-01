-- Additive SQLite migration: Feature 1 Phase F1.1 workspace leases, versioned files,
-- read sets, and commit ledger.

CREATE TABLE IF NOT EXISTS workspaces (
    workspace_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    project_id TEXT,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL,
    enforcement_policy TEXT NOT NULL DEFAULT 'strict_os_enforced',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_workspaces_tenant_project
    ON workspaces (tenant_id, project_id);

CREATE INDEX IF NOT EXISTS idx_workspaces_tenant_created
    ON workspaces (tenant_id, created_at);

CREATE TABLE IF NOT EXISTS workspace_files (
    workspace_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    rel_path TEXT NOT NULL,
    file_version INTEGER NOT NULL DEFAULT 0,
    content_sha256 TEXT NOT NULL,
    byte_len INTEGER NOT NULL DEFAULT 0,
    updated_by_task_id TEXT,
    updated_by_epoch INTEGER,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_files_tenant_workspace
    ON workspace_files (tenant_id, workspace_id);

CREATE TABLE IF NOT EXISTS workspace_read_sets (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_epoch INTEGER NOT NULL,
    rel_path TEXT NOT NULL,
    observed_version INTEGER NOT NULL,
    observed_sha256 TEXT,
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (task_id, attempt_epoch, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_read_sets_tenant_ws_task_epoch
    ON workspace_read_sets (tenant_id, workspace_id, task_id, attempt_epoch);

CREATE TABLE IF NOT EXISTS workspace_commits (
    commit_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_epoch INTEGER NOT NULL,
    base_tree_sha TEXT,
    post_tree_sha TEXT,
    diff_artifact_ref TEXT,
    sandbox_enforcement_tier TEXT NOT NULL,
    status TEXT NOT NULL, -- 'applied', 'conflicted', 'quarantined'
    conflict_details_json TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_workspace_commits_tenant_ws_created
    ON workspace_commits (tenant_id, workspace_id, created_at);

CREATE INDEX IF NOT EXISTS idx_workspace_commits_tenant_task_epoch
    ON workspace_commits (tenant_id, task_id, attempt_epoch);
