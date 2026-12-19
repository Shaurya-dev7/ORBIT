-- Universal Multi-Provider LLM Gateway: provider registry, optional upstream_model_id, and RLS.
-- Raw API keys are NEVER stored in the database; credentials live strictly in SecretVault / env.

CREATE TABLE IF NOT EXISTS providers (
    provider_id          TEXT PRIMARY KEY,
    tenant_id            TEXT NOT NULL DEFAULT 'default',
    display_name         TEXT NOT NULL,
    protocol             TEXT NOT NULL,
    base_url             TEXT NOT NULL,
    auth_scheme_json     TEXT NOT NULL,
    default_headers_json TEXT NOT NULL,
    quirks_json          TEXT NOT NULL,
    default_rpm          INTEGER,
    default_tpm          INTEGER,
    enabled              INTEGER NOT NULL DEFAULT 1,
    builtin              INTEGER NOT NULL DEFAULT 0,
    created_at           TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_providers_tenant_enabled ON providers(tenant_id, enabled);

ALTER TABLE models ADD COLUMN IF NOT EXISTS upstream_model_id TEXT;

ALTER TABLE providers ENABLE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS orbit_tenant_isolation ON providers;
CREATE POLICY orbit_tenant_isolation ON providers
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
