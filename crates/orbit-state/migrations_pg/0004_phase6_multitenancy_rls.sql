-- Phase 6 Step 6.1: Multi-tenancy, hashed API keys, tenant indexes, and PostgreSQL RLS.

CREATE TABLE IF NOT EXISTS tenants (
    tenant_id    TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'active',
    quota_json   TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

INSERT INTO tenants (tenant_id, display_name, status, quota_json, created_at)
VALUES ('default', 'Default Local Tenant', 'active', '{}', '1970-01-01T00:00:00Z')
ON CONFLICT (tenant_id) DO NOTHING;

CREATE TABLE IF NOT EXISTS api_keys (
    key_id          TEXT PRIMARY KEY,
    tenant_id       TEXT NOT NULL REFERENCES tenants(tenant_id),
    name            TEXT NOT NULL,
    key_prefix      TEXT NOT NULL,
    key_hash_sha256 TEXT NOT NULL UNIQUE,
    roles_json      TEXT NOT NULL,
    expires_at      TEXT,
    revoked_at      TEXT,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_api_keys_tenant ON api_keys(tenant_id);

ALTER TABLE agents ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE workflows ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE tasks ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE tools ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE execution_plans ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE events ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';

CREATE INDEX IF NOT EXISTS idx_agents_tenant ON agents(tenant_id);
CREATE INDEX IF NOT EXISTS idx_workflows_tenant ON workflows(tenant_id);
CREATE INDEX IF NOT EXISTS idx_tasks_tenant_status ON tasks(tenant_id, status);
CREATE INDEX IF NOT EXISTS idx_tools_tenant ON tools(tenant_id);
CREATE INDEX IF NOT EXISTS idx_plans_tenant ON execution_plans(tenant_id);
CREATE INDEX IF NOT EXISTS idx_events_tenant_seq ON events(tenant_id, seq_id);

-- PostgreSQL Row-Level Security (enforces tenant isolation when orbit.current_tenant is set).
ALTER TABLE agents ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflows ENABLE ROW LEVEL SECURITY;
ALTER TABLE tasks ENABLE ROW LEVEL SECURITY;
ALTER TABLE tools ENABLE ROW LEVEL SECURITY;
ALTER TABLE execution_plans ENABLE ROW LEVEL SECURITY;
ALTER TABLE events ENABLE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS orbit_tenant_isolation ON agents;
CREATE POLICY orbit_tenant_isolation ON agents
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

DROP POLICY IF EXISTS orbit_tenant_isolation ON workflows;
CREATE POLICY orbit_tenant_isolation ON workflows
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

DROP POLICY IF EXISTS orbit_tenant_isolation ON tasks;
CREATE POLICY orbit_tenant_isolation ON tasks
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

DROP POLICY IF EXISTS orbit_tenant_isolation ON tools;
CREATE POLICY orbit_tenant_isolation ON tools
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

DROP POLICY IF EXISTS orbit_tenant_isolation ON execution_plans;
CREATE POLICY orbit_tenant_isolation ON execution_plans
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

DROP POLICY IF EXISTS orbit_tenant_isolation ON events;
CREATE POLICY orbit_tenant_isolation ON events
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
