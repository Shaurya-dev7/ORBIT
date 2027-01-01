-- Additive PostgreSQL migration: CaMeL value-level capability provenance tracking (P2.1)
-- with fail-closed Row-Level Security matching 0024/0029/0031 conventions.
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

ALTER TABLE value_provenance ENABLE ROW LEVEL SECURITY;
ALTER TABLE value_provenance FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON value_provenance;
CREATE POLICY orbit_tenant_isolation ON value_provenance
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
