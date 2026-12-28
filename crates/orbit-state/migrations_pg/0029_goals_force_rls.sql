-- Additive PostgreSQL migration: Force fail-closed RLS on `goals` and standardize policy name.

ALTER TABLE goals ENABLE ROW LEVEL SECURITY;
ALTER TABLE goals FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS goals_tenant_isolation ON goals;
DROP POLICY IF EXISTS orbit_tenant_isolation ON goals;
CREATE POLICY orbit_tenant_isolation ON goals
    USING (
        current_setting('orbit.bypass_rls', true) = '1'
        OR tenant_id = NULLIF(current_setting('orbit.current_tenant', true), '')
    )
    WITH CHECK (
        current_setting('orbit.bypass_rls', true) = '1'
        OR tenant_id = NULLIF(current_setting('orbit.current_tenant', true), '')
    );
