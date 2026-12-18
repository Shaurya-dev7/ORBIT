-- Phase 4 Step 4.1: Model Registry, Safe Exact-Key LLM Response Cache,
-- and Efficiency Metrics Columns

CREATE TABLE IF NOT EXISTS models (
    model_id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    display_name TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    context_window_tokens INTEGER NOT NULL,
    cost_tier TEXT NOT NULL,
    input_nano_usd_per_token INTEGER NOT NULL,
    output_nano_usd_per_token INTEGER NOT NULL,
    expected_latency_ms INTEGER NOT NULL,
    health TEXT NOT NULL DEFAULT 'healthy',
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_models_provider_health ON models(provider, health, enabled);

CREATE TABLE IF NOT EXISTS llm_response_cache (
    cache_key TEXT PRIMARY KEY,
    model_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    response_json TEXT NOT NULL,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    saved_cost_nano_usd INTEGER NOT NULL DEFAULT 0,
    hit_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_llm_cache_expires ON llm_response_cache(expires_at);

ALTER TABLE usage_records ADD COLUMN cache_hit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_records ADD COLUMN fallback_used INTEGER NOT NULL DEFAULT 0;
