-- ORBIT Phase 1 Initial Schema (SQLite WAL >= 3.51.3 / PostgreSQL-portable)

CREATE TABLE IF NOT EXISTS agents (
    agent_id                  TEXT NOT NULL,
    version                   TEXT NOT NULL,
    name                      TEXT NOT NULL,
    runtime                   TEXT NOT NULL,
    entrypoint                TEXT NOT NULL,
    capability_ceiling_json   TEXT NOT NULL,
    default_budget_json       TEXT NOT NULL,
    checkpoint_schema_version INTEGER NOT NULL,
    status                    TEXT NOT NULL,
    created_at                TEXT NOT NULL,
    PRIMARY KEY (agent_id, version)
);

CREATE TABLE IF NOT EXISTS workflows (
    workflow_id        TEXT PRIMARY KEY,
    budget_limits_json TEXT NOT NULL,
    budget_usage_json  TEXT NOT NULL,
    status             TEXT NOT NULL,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    task_id            TEXT PRIMARY KEY,
    workflow_id        TEXT NOT NULL REFERENCES workflows(workflow_id),
    agent_id           TEXT NOT NULL,
    agent_version      TEXT NOT NULL,
    status             TEXT NOT NULL,
    attempt_epoch      INTEGER NOT NULL,
    priority           TEXT NOT NULL,
    idempotency_key    TEXT NOT NULL,
    request_digest     TEXT NOT NULL,
    input_json         TEXT NOT NULL,
    output_json        TEXT,
    budget_limits_json TEXT NOT NULL,
    budget_usage_json  TEXT NOT NULL,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL,
    UNIQUE (workflow_id, idempotency_key),
    FOREIGN KEY (agent_id, agent_version) REFERENCES agents(agent_id, version)
);

CREATE INDEX IF NOT EXISTS idx_tasks_status_priority ON tasks(status, priority);

CREATE TABLE IF NOT EXISTS capability_grants (
    grant_id        TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL REFERENCES tasks(task_id),
    capability_json TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    revoked_at      TEXT,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS budget_reservations (
    reservation_id TEXT PRIMARY KEY,
    workflow_id    TEXT NOT NULL REFERENCES workflows(workflow_id),
    task_id        TEXT NOT NULL REFERENCES tasks(task_id),
    estimated_json TEXT NOT NULL,
    created_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS checkpoints (
    task_id          TEXT NOT NULL REFERENCES tasks(task_id),
    step_key         TEXT NOT NULL,
    attempt_epoch    INTEGER NOT NULL,
    schema_version   INTEGER NOT NULL,
    kind             TEXT NOT NULL,
    payload_ref_json TEXT NOT NULL,
    payload_digest   TEXT NOT NULL,
    cost_nano_usd    INTEGER NOT NULL,
    created_at       TEXT NOT NULL,
    PRIMARY KEY (task_id, step_key)
);

CREATE TABLE IF NOT EXISTS effects (
    effect_id        TEXT PRIMARY KEY,
    task_id          TEXT NOT NULL REFERENCES tasks(task_id),
    attempt_epoch    INTEGER NOT NULL,
    capability_json  TEXT NOT NULL,
    idempotency_key  TEXT NOT NULL UNIQUE,
    request_digest   TEXT NOT NULL,
    status           TEXT NOT NULL,
    receipt_ref_json TEXT,
    resolution_json  TEXT,
    updated_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_effects_task ON effects(task_id);

CREATE TABLE IF NOT EXISTS workers (
    worker_id         TEXT PRIMARY KEY,
    runtime           TEXT NOT NULL,
    pid               INTEGER NOT NULL,
    status            TEXT NOT NULL,
    last_heartbeat_at TEXT NOT NULL,
    registered_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    seq_id         INTEGER PRIMARY KEY AUTOINCREMENT,
    ts             TEXT NOT NULL,
    workflow_id    TEXT NOT NULL,
    task_id        TEXT,
    attempt_epoch  INTEGER,
    execution_mode TEXT NOT NULL,
    event_kind     TEXT NOT NULL,
    detail_json    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_task_seq ON events(task_id, seq_id);
CREATE INDEX IF NOT EXISTS idx_events_workflow_seq ON events(workflow_id, seq_id);
