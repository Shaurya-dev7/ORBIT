-- Fail-closed PostgreSQL Row-Level Security hardening across all multi-tenant tables.
-- Removes the legacy fail-open (current_setting IS NULL OR '') clause and enforces
-- FORCE ROW LEVEL SECURITY + WITH CHECK on every tenant-scoped table.
-- System/bootstrap paths that intentionally span tenants must explicitly set
-- SET LOCAL orbit.bypass_rls = '1' within a scoped transaction.

DO $$
DECLARE
    tbl TEXT;
    tables TEXT[] := ARRAY[
        'agents',
        'workflows',
        'tasks',
        'tools',
        'execution_plans',
        'events',
        'shared_state',
        'checkpoints',
        'tenant_provider_keys',
        'tenant_projects',
        'tenant_credit_ledger',
        'billing_invoices',
        'tenant_guardrails',
        'tenant_members',
        'tenant_invites',
        'gateway_usage_events'
    ];
BEGIN
    FOREACH tbl IN ARRAY tables LOOP
        IF to_regclass(tbl) IS NOT NULL THEN
            EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
            EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', tbl);
            EXECUTE format('DROP POLICY IF EXISTS orbit_tenant_isolation ON %I', tbl);
            EXECUTE format(
                'CREATE POLICY orbit_tenant_isolation ON %I USING ((NULLIF(current_setting(''orbit.current_tenant'', true), '''') IS NOT NULL AND tenant_id = current_setting(''orbit.current_tenant'', true)) OR current_setting(''orbit.bypass_rls'', true) = ''1'') WITH CHECK ((NULLIF(current_setting(''orbit.current_tenant'', true), '''') IS NOT NULL AND tenant_id = current_setting(''orbit.current_tenant'', true)) OR current_setting(''orbit.bypass_rls'', true) = ''1'')',
                tbl
            );
        END IF;
    END LOOP;
END $$;
