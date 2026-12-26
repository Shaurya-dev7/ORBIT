-- Persist live BYOK verification HTTP status & safe message, plus per-project default model.
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS last_health_http_status INTEGER;
ALTER TABLE tenant_provider_keys ADD COLUMN IF NOT EXISTS last_health_message TEXT;
ALTER TABLE tenant_projects ADD COLUMN IF NOT EXISTS default_model TEXT;
