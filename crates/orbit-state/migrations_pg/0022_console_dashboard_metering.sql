-- Extend tenant_provider_keys with optional starting balance & OpenRouter reported balance
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS starting_balance_nano_usd BIGINT;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS provider_reported_remaining_nano_usd BIGINT;

-- Extend api_keys with usage tracking
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS last_used_at TEXT;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS total_requests BIGINT NOT NULL DEFAULT 0;

-- Gateway usage & incident metering events for dedicated /dashboard analytics
CREATE TABLE IF NOT EXISTS tenant_gateway_usage_events (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    project_id TEXT,
    api_key_id TEXT,
    provider_key_id TEXT,
    provider_key_name TEXT,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    status_code INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    failover_attempts INTEGER NOT NULL DEFAULT 0,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    cached_tokens BIGINT NOT NULL DEFAULT 0,
    tokens_exact BOOLEAN NOT NULL DEFAULT TRUE,
    estimated_provider_cost_nano_usd BIGINT NOT NULL DEFAULT 0,
    orbit_fee_nano_usd BIGINT NOT NULL DEFAULT 0,
    saved_nano_usd BIGINT NOT NULL DEFAULT 0,
    latency_ms BIGINT NOT NULL DEFAULT 0,
    task_id TEXT,
    attempt_epoch BIGINT,
    error_code TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_created
    ON tenant_gateway_usage_events (tenant_id, created_at);
CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_proj_created
    ON tenant_gateway_usage_events (tenant_id, project_id, created_at);
CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_pkey
    ON tenant_gateway_usage_events (tenant_id, provider_key_id);

ALTER TABLE tenant_gateway_usage_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_gateway_usage_events FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_gateway_usage_events;
CREATE POLICY orbit_tenant_isolation ON tenant_gateway_usage_events
    USING (
        current_setting('orbit.bypass_rls', true) = 'on'
        OR tenant_id = current_setting('orbit.tenant_id', true)
    )
    WITH CHECK (
        current_setting('orbit.bypass_rls', true) = 'on'
        OR tenant_id = current_setting('orbit.tenant_id', true)
    );
