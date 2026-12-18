-- Phase 6 Step 6.1: Multi-tenancy, hashed API keys, and tenant-scoped indexes.

CREATE TABLE IF NOT EXISTS tenants (
    tenant_id    TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'active',
    quota_json   TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

INSERT OR IGNORE INTO tenants (tenant_id, display_name, status, quota_json, created_at)
VALUES ('default', 'Default Local Tenant', 'active', '{}', '1970-01-01T00:00:00Z');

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

ALTER TABLE agents ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE workflows ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE tasks ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE tools ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE execution_plans ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE events ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';

CREATE INDEX IF NOT EXISTS idx_agents_tenant ON agents(tenant_id);
CREATE INDEX IF NOT EXISTS idx_workflows_tenant ON workflows(tenant_id);
CREATE INDEX IF NOT EXISTS idx_tasks_tenant_status ON tasks(tenant_id, status);
CREATE INDEX IF NOT EXISTS idx_tools_tenant ON tools(tenant_id);
CREATE INDEX IF NOT EXISTS idx_plans_tenant ON execution_plans(tenant_id);
CREATE INDEX IF NOT EXISTS idx_events_tenant_seq ON events(tenant_id, seq_id);
