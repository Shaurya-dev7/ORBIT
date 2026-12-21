-- Upgrade Phase 1.2: Durable Steering Inbox for live mid-flight task nudges & self-healing.

CREATE TABLE IF NOT EXISTS task_steering_directives (
    directive_id           TEXT PRIMARY KEY,
    tenant_id              TEXT NOT NULL DEFAULT 'default',
    task_id                TEXT NOT NULL,
    source                 TEXT NOT NULL,
    actor                  TEXT NOT NULL,
    message                TEXT NOT NULL,
    status                 TEXT NOT NULL DEFAULT 'pending',
    created_at             TEXT NOT NULL,
    consumed_at            TEXT,
    consumed_attempt_epoch INTEGER
);

CREATE INDEX IF NOT EXISTS idx_task_steering_pending
    ON task_steering_directives(tenant_id, task_id, status, created_at);
