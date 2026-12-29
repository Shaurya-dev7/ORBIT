-- Additive PostgreSQL migration: Enable and force fail-closed RLS on `api_keys`
-- and `payment_webhook_deliveries`, matching the `0024`/`0029` policy convention.

DO $$
DECLARE
    tbl TEXT;
    tables TEXT[] := ARRAY[
        'api_keys',
        'payment_webhook_deliveries'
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
