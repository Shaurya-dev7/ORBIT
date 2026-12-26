-- Upgrade tenant_provider_keys to 1-to-N named keys per tenant (keyed by key_id)
CREATE TABLE IF NOT EXISTS tenant_provider_keys_v2 (
    key_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    key_hint TEXT NOT NULL,
    nonce_b64 TEXT NOT NULL,
    ciphertext_b64 TEXT NOT NULL,
    key_version INTEGER NOT NULL DEFAULT 1,
    priority_rank INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    role_tags_json TEXT NOT NULL DEFAULT '[]',
    last_health_status TEXT,
    last_health_checked_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

INSERT INTO tenant_provider_keys_v2 (
    key_id,
    tenant_id,
    name,
    provider,
    key_hint,
    nonce_b64,
    ciphertext_b64,
    key_version,
    priority_rank,
    enabled,
    role_tags_json,
    created_at,
    updated_at
)
SELECT
    'pvk_' || lower(hex(randomblob(16))),
    tenant_id,
    upper(substr(provider, 1, 1)) || substr(provider, 2) || ' Key',
    provider,
    key_hint,
    nonce_b64,
    ciphertext_b64,
    key_version,
    0,
    1,
    '[]',
    updated_at,
    updated_at
FROM tenant_provider_keys;

DROP TABLE tenant_provider_keys;
ALTER TABLE tenant_provider_keys_v2 RENAME TO tenant_provider_keys;

CREATE UNIQUE INDEX IF NOT EXISTS idx_provider_keys_tenant_name
    ON tenant_provider_keys(tenant_id, lower(name));

CREATE INDEX IF NOT EXISTS idx_provider_keys_tenant_rank
    ON tenant_provider_keys(tenant_id, priority_rank ASC, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_provider_keys_tenant_provider
    ON tenant_provider_keys(tenant_id, provider);

-- Multi-project isolation and per-project daily spend caps
CREATE TABLE IF NOT EXISTS tenant_projects (
    project_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    daily_budget_nano_usd BIGINT,
    daily_spent_nano_usd BIGINT NOT NULL DEFAULT 0,
    budget_day_utc TEXT NOT NULL,
    protection_enabled INTEGER NOT NULL DEFAULT 1,
    pii_preset_override TEXT,
    routing_mode TEXT NOT NULL DEFAULT 'simple_auto_failover',
    pinned_provider_key_ids_json TEXT,
    routing_config_json TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(tenant_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_tenant_projects_tenant
    ON tenant_projects(tenant_id, created_at ASC);

-- Project scoping on API keys, workflows, tasks, and events
ALTER TABLE api_keys ADD COLUMN project_id TEXT;
ALTER TABLE workflows ADD COLUMN project_id TEXT;
ALTER TABLE tasks ADD COLUMN project_id TEXT;
ALTER TABLE events ADD COLUMN project_id TEXT;

CREATE INDEX IF NOT EXISTS idx_api_keys_project ON api_keys(tenant_id, project_id);
CREATE INDEX IF NOT EXISTS idx_workflows_project ON workflows(tenant_id, project_id);
CREATE INDEX IF NOT EXISTS idx_tasks_project_status ON tasks(tenant_id, project_id, status);
CREATE INDEX IF NOT EXISTS idx_events_project_seq ON events(tenant_id, project_id, seq_id);
