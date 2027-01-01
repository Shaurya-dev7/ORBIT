-- Additive SQLite migration: CaMeL value-level capability provenance tracking (P2.1).
CREATE TABLE IF NOT EXISTS value_provenance (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    task_id TEXT NOT NULL,
    value_ref TEXT NOT NULL,
    provenance_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, task_id, value_ref)
);

CREATE INDEX IF NOT EXISTS idx_value_provenance_tenant_task
    ON value_provenance (tenant_id, task_id);
