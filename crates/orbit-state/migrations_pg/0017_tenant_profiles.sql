-- Progressive Individual vs Organization onboarding, DPDP consent & GST billing profile

CREATE TABLE IF NOT EXISTS tenant_profiles (
    tenant_id            TEXT PRIMARY KEY,
    account_type         TEXT NOT NULL,
    workspace_name       TEXT NOT NULL,
    organization_name    TEXT,
    onboarding_completed BOOLEAN NOT NULL DEFAULT FALSE,
    profile_json         TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tenant_profiles_account_type
    ON tenant_profiles(account_type, updated_at DESC);

ALTER TABLE tenant_profiles ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_profiles;
CREATE POLICY orbit_tenant_isolation ON tenant_profiles
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
