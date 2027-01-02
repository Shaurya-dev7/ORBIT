-- Additive PostgreSQL 17 migration: God-Mode v2 backend tables with fail-closed RLS
-- support_tickets, platform_error_groups/samples, rate_limit_events,
-- tenant_rate_limit_overrides, ip_access_rules, tenant_feature_flags,
-- tenant_notices/dismissals, and explicit platform_settings site columns.

-- 1. Support, complaint, bug & suggestion inbox
CREATE TABLE IF NOT EXISTS support_tickets (
    ticket_id TEXT PRIMARY KEY,
    tenant_id TEXT,
    user_email TEXT NOT NULL,
    user_name TEXT,
    source TEXT NOT NULL DEFAULT 'cloud',       -- 'cloud' | 'site' | 'web' | 'api'
    category TEXT NOT NULL DEFAULT 'bug',       -- 'complaint' | 'bug' | 'suggestion' | 'billing' | 'abuse_report'
    severity TEXT NOT NULL DEFAULT 'normal',    -- 'low' | 'normal' | 'high' | 'urgent'
    status TEXT NOT NULL DEFAULT 'open',        -- 'open' | 'investigating' | 'waiting_on_user' | 'resolved' | 'wont_fix'
    subject TEXT NOT NULL,
    description TEXT NOT NULL,
    page_url TEXT,
    app_version TEXT,
    request_id TEXT,
    task_id TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    admin_notes TEXT,
    resolution_note TEXT,
    resolved_by TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_support_tickets_status_created
    ON support_tickets (status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_support_tickets_tenant_created
    ON support_tickets (tenant_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_support_tickets_category_severity
    ON support_tickets (category, severity, created_at DESC);

ALTER TABLE support_tickets ENABLE ROW LEVEL SECURITY;
ALTER TABLE support_tickets FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON support_tickets;
CREATE POLICY orbit_tenant_isolation ON support_tickets
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    );

-- 2. Fingerprinted error & crash explorer (platform-wide ops telemetry; admin/system access)
CREATE TABLE IF NOT EXISTS platform_error_groups (
    fingerprint TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    error_code TEXT NOT NULL,
    http_status INTEGER,
    route TEXT,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    occurrence_count BIGINT NOT NULL DEFAULT 1,
    affected_tenants_count BIGINT NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    last_tenant_id TEXT,
    last_request_id TEXT,
    last_task_id TEXT,
    admin_notes TEXT,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_platform_error_groups_status_last_seen
    ON platform_error_groups (status, last_seen_at DESC);
CREATE INDEX IF NOT EXISTS idx_platform_error_groups_source_last_seen
    ON platform_error_groups (source, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS platform_error_samples (
    sample_id TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL REFERENCES platform_error_groups(fingerprint) ON DELETE CASCADE,
    tenant_id TEXT,
    request_id TEXT,
    task_id TEXT,
    http_status INTEGER,
    route TEXT,
    message TEXT NOT NULL,
    redacted_stack TEXT,
    context_json TEXT NOT NULL DEFAULT '{}',
    occurred_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_platform_error_samples_fp_time
    ON platform_error_samples (fingerprint, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_platform_error_samples_tenant_time
    ON platform_error_samples (tenant_id, occurred_at DESC);

-- 3. Rate-limit, spend-wall & abuse radar events (platform-wide ops telemetry)
CREATE TABLE IF NOT EXISTS rate_limit_events (
    event_id TEXT PRIMARY KEY,
    tenant_id TEXT,
    api_key_prefix TEXT,
    client_ip TEXT,
    route TEXT,
    limit_kind TEXT NOT NULL,
    observed_value BIGINT,
    limit_value BIGINT,
    retry_after_secs BIGINT,
    http_status INTEGER NOT NULL,
    occurred_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_rate_limit_events_time
    ON rate_limit_events (occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_rate_limit_events_tenant_time
    ON rate_limit_events (tenant_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_rate_limit_events_kind_time
    ON rate_limit_events (limit_kind, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_rate_limit_events_ip_time
    ON rate_limit_events (client_ip, occurred_at DESC);

-- 4. Per-tenant temporary surge boosts & custom rate-limit overrides
CREATE TABLE IF NOT EXISTS tenant_rate_limit_overrides (
    tenant_id TEXT PRIMARY KEY,
    rpm_limit BIGINT,
    burst_limit BIGINT,
    max_concurrent_tasks_override BIGINT,
    daily_spend_cap_override_nano_usd BIGINT,
    bypass_rate_limit BOOLEAN NOT NULL DEFAULT FALSE,
    reason TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    expires_at TEXT,
    updated_at TEXT NOT NULL
);

ALTER TABLE tenant_rate_limit_overrides ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_rate_limit_overrides FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_rate_limit_overrides;
CREATE POLICY orbit_tenant_isolation ON tenant_rate_limit_overrides
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        current_setting('orbit.bypass_rls', true) = '1'
    );

-- 5. Live IP / CIDR blocklist & allowlist rules (platform-wide security rules)
CREATE TABLE IF NOT EXISTS ip_access_rules (
    rule_id TEXT PRIMARY KEY,
    ip_or_cidr TEXT NOT NULL UNIQUE,
    action TEXT NOT NULL,
    reason TEXT NOT NULL,
    created_by TEXT NOT NULL,
    expires_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ip_access_rules_action_expires
    ON ip_access_rules (action, expires_at);

-- 6. Per-tenant feature flags (beta rollouts & emergency kill switches)
CREATE TABLE IF NOT EXISTS tenant_feature_flags (
    tenant_id TEXT NOT NULL,
    flag_key TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    reason TEXT NOT NULL DEFAULT '',
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, flag_key)
);

ALTER TABLE tenant_feature_flags ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_feature_flags FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_feature_flags;
CREATE POLICY orbit_tenant_isolation ON tenant_feature_flags
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        current_setting('orbit.bypass_rls', true) = '1'
    );

-- 7. Targeted in-app tenant & cohort notices + per-tenant dismissals
CREATE TABLE IF NOT EXISTS tenant_notices (
    notice_id TEXT PRIMARY KEY,
    target_scope TEXT NOT NULL,
    target_tenant_id TEXT,
    level TEXT NOT NULL DEFAULT 'info',
    title TEXT NOT NULL,
    message TEXT NOT NULL,
    cta_label TEXT,
    cta_url TEXT,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    expires_at TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tenant_notices_active_scope
    ON tenant_notices (active, target_scope, target_tenant_id);

ALTER TABLE tenant_notices ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_notices FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_notices;
CREATE POLICY orbit_tenant_isolation ON tenant_notices
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND (target_tenant_id = current_setting('orbit.current_tenant', true)
                OR target_scope IN ('all', 'low_balance', 'suspended')))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        current_setting('orbit.bypass_rls', true) = '1'
    );

CREATE TABLE IF NOT EXISTS tenant_notice_dismissals (
    notice_id TEXT NOT NULL REFERENCES tenant_notices(notice_id) ON DELETE CASCADE,
    tenant_id TEXT NOT NULL,
    dismissed_at TEXT NOT NULL,
    PRIMARY KEY (notice_id, tenant_id)
);

ALTER TABLE tenant_notice_dismissals ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_notice_dismissals FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_notice_dismissals;
CREATE POLICY orbit_tenant_isolation ON tenant_notice_dismissals
    USING (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    )
    WITH CHECK (
        (NULLIF(current_setting('orbit.current_tenant', true), '') IS NOT NULL
            AND tenant_id = current_setting('orbit.current_tenant', true))
        OR current_setting('orbit.bypass_rls', true) = '1'
    );

-- 8. Additive platform_settings columns mirroring public site controls
ALTER TABLE platform_settings ADD COLUMN IF NOT EXISTS maintenance_mode BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE platform_settings ADD COLUMN IF NOT EXISTS maintenance_message TEXT NOT NULL DEFAULT '';
ALTER TABLE platform_settings ADD COLUMN IF NOT EXISTS status_override TEXT NOT NULL DEFAULT 'auto';
ALTER TABLE platform_settings ADD COLUMN IF NOT EXISTS promo_badge_text TEXT NOT NULL DEFAULT '';
ALTER TABLE platform_settings ADD COLUMN IF NOT EXISTS site_updated_at TEXT NOT NULL DEFAULT '';
