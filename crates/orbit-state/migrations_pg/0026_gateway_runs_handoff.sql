-- Phase P2: Durable gateway run lineage & context handoff storage (PostgreSQL + fail-closed RLS).

CREATE TABLE IF NOT EXISTS gateway_runs (
    run_id               TEXT PRIMARY KEY,
    tenant_id            TEXT NOT NULL DEFAULT 'default',
    project_id           TEXT,
    role                 TEXT,
    selected_key_name    TEXT,
    selected_provider    TEXT NOT NULL,
    selected_model       TEXT NOT NULL,
    parent_run_ids_json  TEXT NOT NULL DEFAULT '[]',
    summary_text         TEXT NOT NULL,
    artifact_digest      TEXT,
    payload_bytes        BIGINT NOT NULL DEFAULT 0,
    taint_state_json     TEXT NOT NULL DEFAULT '"clean"',
    created_at           TEXT NOT NULL,
    expires_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gateway_runs_tenant_proj_created
    ON gateway_runs(tenant_id, project_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_gateway_runs_expires
    ON gateway_runs(expires_at);

ALTER TABLE gateway_runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE gateway_runs FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON gateway_runs;
CREATE POLICY orbit_tenant_isolation ON gateway_runs
    USING ((NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL AND tenant_id = current_setting('orbit.current_tenant', true)) OR current_setting('orbit.bypass_rls', true) = '1')
    WITH CHECK ((NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL AND tenant_id = current_setting('orbit.current_tenant', true)) OR current_setting('orbit.bypass_rls', true) = '1');
