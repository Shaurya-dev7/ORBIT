-- Extend tenant_provider_keys with optional starting balance & OpenRouter reported balance
ALTER TABLE tenant_provider_keys ADD COLUMN starting_balance_nano_usd INTEGER;
ALTER TABLE tenant_provider_keys ADD COLUMN provider_reported_remaining_nano_usd INTEGER;

-- Extend api_keys with usage tracking
ALTER TABLE api_keys ADD COLUMN last_used_at TEXT;
ALTER TABLE api_keys ADD COLUMN total_requests INTEGER NOT NULL DEFAULT 0;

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
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cached_tokens INTEGER NOT NULL DEFAULT 0,
    tokens_exact INTEGER NOT NULL DEFAULT 1,
    estimated_provider_cost_nano_usd INTEGER NOT NULL DEFAULT 0,
    orbit_fee_nano_usd INTEGER NOT NULL DEFAULT 0,
    saved_nano_usd INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER NOT NULL DEFAULT 0,
    task_id TEXT,
    attempt_epoch INTEGER,
    error_code TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_created
    ON tenant_gateway_usage_events (tenant_id, created_at);
CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_proj_created
    ON tenant_gateway_usage_events (tenant_id, project_id, created_at);
CREATE INDEX IF NOT EXISTS idx_gw_usage_tenant_pkey
    ON tenant_gateway_usage_events (tenant_id, provider_key_id);
