-- Retrievable encrypted project/workspace API keys + API-key attribution on gateway runs.
-- Plaintext `orb_...` keys are NEVER stored; only SHA-256 hash (auth) + AES-256-GCM blob (on-demand reveal).

ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS encrypted_secret_blob BYTEA;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS key_suffix TEXT;

ALTER TABLE gateway_runs ADD COLUMN IF NOT EXISTS api_key_id TEXT;
ALTER TABLE gateway_runs ADD COLUMN IF NOT EXISTS api_key_name TEXT;

CREATE INDEX IF NOT EXISTS idx_gateway_runs_proj_key_ts
    ON gateway_runs (tenant_id, project_id, created_at DESC);
