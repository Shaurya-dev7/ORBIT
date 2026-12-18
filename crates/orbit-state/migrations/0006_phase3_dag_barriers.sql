-- Phase 3 Step 3.2: Acyclic Task DAGs, Child Spawning & Quorum Barriers

ALTER TABLE tasks ADD COLUMN parent_task_id TEXT REFERENCES tasks(task_id);
ALTER TABLE tasks ADD COLUMN dag_node_key TEXT;
ALTER TABLE tasks ADD COLUMN dag_failure_policy TEXT NOT NULL DEFAULT 'fail_fast';

CREATE TABLE IF NOT EXISTS task_dependencies (
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    depends_on_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, depends_on_task_id)
);

CREATE INDEX IF NOT EXISTS idx_task_deps_workflow ON task_dependencies (workflow_id);
CREATE INDEX IF NOT EXISTS idx_task_deps_upstream ON task_dependencies (depends_on_task_id);

CREATE TABLE IF NOT EXISTS barriers (
    barrier_id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    owner_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    barrier_key TEXT,
    watched_task_ids_json TEXT NOT NULL,
    quorum_count INTEGER NOT NULL,
    on_timeout TEXT NOT NULL DEFAULT 'fail',
    timeout_at TEXT,
    status TEXT NOT NULL DEFAULT 'waiting',
    result_json TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_barriers_status ON barriers (status, timeout_at);
CREATE INDEX IF NOT EXISTS idx_barriers_owner ON barriers (owner_task_id, created_at);
