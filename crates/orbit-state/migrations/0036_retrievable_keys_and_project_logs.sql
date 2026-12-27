-- Retrievable encrypted project/workspace API keys + API-key attribution on gateway runs.
-- Plaintext `orb_...` keys are NEVER stored; only SHA-256 hash (auth) + AES-256-GCM blob (on-demand reveal).

ALTER TABLE api_keys ADD COLUMN encrypted_secret_blob BLOB;
ALTER TABLE api_keys ADD COLUMN key_suffix TEXT;

ALTER TABLE gateway_runs ADD COLUMN api_key_id TEXT;
ALTER TABLE gateway_runs ADD COLUMN api_key_name TEXT;

CREATE INDEX IF NOT EXISTS idx_gateway_runs_proj_key_ts
    ON gateway_runs (tenant_id, project_id, created_at DESC);
