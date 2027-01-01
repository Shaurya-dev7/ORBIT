-- Additive PostgreSQL migration: Feature 1 Phase F1.1 workspace leases, versioned files,
-- read sets, and commit ledger with fail-closed Row-Level Security matching 0024/0029/0031/0033 conventions.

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

ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspaces FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON workspaces;
CREATE POLICY orbit_tenant_isolation ON workspaces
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

CREATE TABLE IF NOT EXISTS workspace_files (
    workspace_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    rel_path TEXT NOT NULL,
    file_version BIGINT NOT NULL DEFAULT 0,
    content_sha256 TEXT NOT NULL,
    byte_len BIGINT NOT NULL DEFAULT 0,
    updated_by_task_id TEXT,
    updated_by_epoch BIGINT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_files_tenant_workspace
    ON workspace_files (tenant_id, workspace_id);

ALTER TABLE workspace_files ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_files FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON workspace_files;
CREATE POLICY orbit_tenant_isolation ON workspace_files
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

CREATE TABLE IF NOT EXISTS workspace_read_sets (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
    rel_path TEXT NOT NULL,
    observed_version BIGINT NOT NULL,
    observed_sha256 TEXT,
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (task_id, attempt_epoch, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_workspace_read_sets_tenant_ws_task_epoch
    ON workspace_read_sets (tenant_id, workspace_id, task_id, attempt_epoch);

ALTER TABLE workspace_read_sets ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_read_sets FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON workspace_read_sets;
CREATE POLICY orbit_tenant_isolation ON workspace_read_sets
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

CREATE TABLE IF NOT EXISTS workspace_commits (
    commit_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    workspace_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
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

ALTER TABLE workspace_commits ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_commits FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON workspace_commits;
CREATE POLICY orbit_tenant_isolation ON workspace_commits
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
