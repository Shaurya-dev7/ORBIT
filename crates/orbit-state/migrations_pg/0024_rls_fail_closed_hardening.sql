-- Fail-closed PostgreSQL Row-Level Security hardening across all multi-tenant tables.
-- Removes the legacy fail-open (current_setting IS NULL OR '') clause and enforces
-- FORCE ROW LEVEL SECURITY + WITH CHECK on every tenant-scoped table.
-- System/bootstrap paths that intentionally span tenants must explicitly set
-- SET LOCAL orbit.bypass_rls = '1' within a scoped transaction.

-- Ensure child/meter tables covered by RLS carry tenant_id and backfill from parent tasks.
ALTER TABLE checkpoints ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
UPDATE checkpoints c
SET tenant_id = t.tenant_id
FROM tasks t
WHERE c.task_id = t.task_id
  AND c.tenant_id <> t.tenant_id;
CREATE INDEX IF NOT EXISTS idx_checkpoints_tenant ON checkpoints(tenant_id);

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
        'providers',
        'task_steering_directives',
        'tenant_provider_keys',
        'tenant_credit_accounts',
        'tenant_credit_ledger',
        'tenant_guardrails',
        'tenant_profiles',
        'payment_checkout_orders',
        'billing_invoices',
        'tenant_alert_watermarks',
        'tenant_members',
        'tenant_invites',
        'tenant_projects',
        'tenant_gateway_usage_events'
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
