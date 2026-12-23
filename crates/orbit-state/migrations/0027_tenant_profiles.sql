-- Progressive Individual vs Organization onboarding, DPDP consent & GST billing profile

CREATE TABLE IF NOT EXISTS tenant_profiles (
    tenant_id            TEXT PRIMARY KEY,
    account_type         TEXT NOT NULL,
    workspace_name       TEXT NOT NULL,
    organization_name    TEXT,
    onboarding_completed INTEGER NOT NULL DEFAULT 0,
    profile_json         TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tenant_profiles_account_type
    ON tenant_profiles(account_type, updated_at DESC);
