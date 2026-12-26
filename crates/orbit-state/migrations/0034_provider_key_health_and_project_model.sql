-- Persist live BYOK verification HTTP status & safe message, plus per-project default model.
ALTER TABLE tenant_provider_keys ADD COLUMN last_health_http_status INTEGER;
ALTER TABLE tenant_provider_keys ADD COLUMN last_health_message TEXT;
ALTER TABLE tenant_projects ADD COLUMN default_model TEXT;
