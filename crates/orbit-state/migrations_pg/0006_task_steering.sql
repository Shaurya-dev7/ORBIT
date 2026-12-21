-- Upgrade Phase 1.2: Durable Steering Inbox + PostgreSQL RLS.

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
    consumed_attempt_epoch BIGINT
);

CREATE INDEX IF NOT EXISTS idx_task_steering_pending
    ON task_steering_directives(tenant_id, task_id, status, created_at);

ALTER TABLE task_steering_directives ENABLE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS orbit_tenant_isolation ON task_steering_directives;
CREATE POLICY orbit_tenant_isolation ON task_steering_directives
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
