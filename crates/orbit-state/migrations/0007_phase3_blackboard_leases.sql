-- Phase 3 Step 3.3: Versioned Shared Blackboard, Conflict Ledger & TTL Resource Leases

CREATE TABLE IF NOT EXISTS shared_state (
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    state_key TEXT NOT NULL,
    version INTEGER NOT NULL,
    owner_principal TEXT NOT NULL,
    acl_json TEXT NOT NULL,
    conflict_policy TEXT NOT NULL DEFAULT 'reject_stale',
    payload_ref_json TEXT NOT NULL,
    taint_state_json TEXT NOT NULL DEFAULT '{"level":"clean"}',
    expires_at TEXT,
    updated_by_task_id TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (scope_kind, scope_id, state_key)
);

CREATE INDEX IF NOT EXISTS idx_shared_state_expires ON shared_state (expires_at);

CREATE TABLE IF NOT EXISTS state_conflicts (
    conflict_id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    attempt_epoch INTEGER NOT NULL,
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    state_key TEXT NOT NULL,
    policy TEXT NOT NULL,
    expected_version INTEGER NOT NULL,
    current_version INTEGER NOT NULL,
    resolution_status TEXT NOT NULL,
    detail_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_state_conflicts_key
    ON state_conflicts (scope_kind, scope_id, state_key, created_at);
CREATE INDEX IF NOT EXISTS idx_state_conflicts_wf
    ON state_conflicts (workflow_id, created_at);

CREATE TABLE IF NOT EXISTS leases (
    resource_key TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    holder_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    attempt_epoch INTEGER NOT NULL,
    fencing_token INTEGER NOT NULL,
    acquired_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_leases_expires ON leases (expires_at);
CREATE INDEX IF NOT EXISTS idx_leases_holder ON leases (holder_task_id);

CREATE TABLE IF NOT EXISTS lease_tokens (
    resource_key TEXT PRIMARY KEY,
    last_fencing_token INTEGER NOT NULL
);
