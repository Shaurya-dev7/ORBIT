-- Upgrade tenant_provider_keys to 1-to-N named keys per tenant (keyed by key_id)
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS key_id TEXT;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS name TEXT;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS priority_rank INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS enabled BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS role_tags_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS last_health_status TEXT;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS last_health_checked_at TEXT;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS created_at TEXT;

UPDATE tenant_provider_keys
SET
    key_id = COALESCE(key_id, 'pvk_' || md5(tenant_id || ':' || provider || ':' || updated_at)),
    name = COALESCE(name, initcap(provider) || ' Key'),
    created_at = COALESCE(created_at, updated_at)
WHERE key_id IS NULL OR name IS NULL OR created_at IS NULL;

ALTER TABLE tenant_provider_keys ALTER COLUMN key_id SET NOT NULL;
ALTER TABLE tenant_provider_keys ALTER COLUMN name SET NOT NULL;
ALTER TABLE tenant_provider_keys ALTER COLUMN created_at SET NOT NULL;

ALTER TABLE tenant_provider_keys DROP CONSTRAINT IF EXISTS tenant_provider_keys_pkey;
ALTER TABLE tenant_provider_keys ADD PRIMARY KEY (key_id);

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
    protection_enabled BOOLEAN NOT NULL DEFAULT TRUE,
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

ALTER TABLE tenant_projects ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_projects;
CREATE POLICY orbit_tenant_isolation ON tenant_projects
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

-- Project scoping on API keys, workflows, tasks, and events
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS project_id TEXT;
ALTER TABLE workflows ADD COLUMN IF NOT EXISTS project_id TEXT;
ALTER TABLE tasks ADD COLUMN IF NOT EXISTS project_id TEXT;
ALTER TABLE events ADD COLUMN IF NOT EXISTS project_id TEXT;

CREATE INDEX IF NOT EXISTS idx_api_keys_project ON api_keys(tenant_id, project_id);
CREATE INDEX IF NOT EXISTS idx_workflows_project ON workflows(tenant_id, project_id);
CREATE INDEX IF NOT EXISTS idx_tasks_project_status ON tasks(tenant_id, project_id, status);
CREATE INDEX IF NOT EXISTS idx_events_project_seq ON events(tenant_id, project_id, seq_id);
