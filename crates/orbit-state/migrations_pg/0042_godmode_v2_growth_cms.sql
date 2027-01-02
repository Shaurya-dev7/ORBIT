-- Additive PostgreSQL 17 migration: God-Mode v2 Part 1B
-- Coupons/Promo Codes (with RLS on coupon_redemptions), Live CMS revisions & media assets,
-- Status Incidents, Public Changelog entries, and Server-Authoritative Credit Packs.

-- 1. Coupons / Promo Codes & Redemptions
CREATE TABLE IF NOT EXISTS coupons (
    coupon_id TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL,
    credit_amount_nano_usd BIGINT NOT NULL DEFAULT 0,
    bonus_bps INTEGER NOT NULL DEFAULT 0,
    discount_bps INTEGER NOT NULL DEFAULT 0,
    min_topup_nano_usd BIGINT NOT NULL DEFAULT 0,
    max_redemptions BIGINT,
    redeemed_count BIGINT NOT NULL DEFAULT 0,
    per_tenant_limit BIGINT NOT NULL DEFAULT 1,
    first_time_only BOOLEAN NOT NULL DEFAULT FALSE,
    allowed_tenant_ids_json TEXT NOT NULL DEFAULT '[]',
    starts_at TEXT,
    expires_at TEXT,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_coupons_active_code
    ON coupons (active, code);

CREATE TABLE IF NOT EXISTS coupon_redemptions (
    redemption_id TEXT PRIMARY KEY,
    coupon_id TEXT NOT NULL REFERENCES coupons(coupon_id) ON DELETE CASCADE,
    code TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    credited_nano_usd BIGINT NOT NULL DEFAULT 0,
    applied_to_order_id TEXT,
    ledger_entry_id TEXT,
    redeemed_by TEXT NOT NULL,
    redeemed_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_coupon_redemptions_coupon_tenant
    ON coupon_redemptions (coupon_id, tenant_id);
CREATE INDEX IF NOT EXISTS idx_coupon_redemptions_tenant_time
    ON coupon_redemptions (tenant_id, redeemed_at DESC);

ALTER TABLE coupon_redemptions ENABLE ROW LEVEL SECURITY;
ALTER TABLE coupon_redemptions FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON coupon_redemptions;
CREATE POLICY orbit_tenant_isolation ON coupon_redemptions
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

-- 2. Live CMS revisions (Draft -> Publish -> Rollback)
CREATE TABLE IF NOT EXISTS site_cms_revisions (
    revision_id TEXT PRIMARY KEY,
    version_seq BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'draft',
    content_json TEXT NOT NULL DEFAULT '{}',
    change_note TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    published_by TEXT,
    created_at TEXT NOT NULL,
    published_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_site_cms_revisions_status_seq
    ON site_cms_revisions (status, version_seq DESC);

-- 3. Uploaded media library (content-addressed in ArtifactStore)
CREATE TABLE IF NOT EXISTS site_media_assets (
    media_id TEXT PRIMARY KEY,
    slot_key TEXT,
    alt_text TEXT NOT NULL DEFAULT '',
    content_type TEXT NOT NULL,
    byte_size BIGINT NOT NULL,
    sha256 TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    uploaded_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_site_media_assets_created
    ON site_media_assets (created_at DESC);

-- 4. Public status incidents & scheduled maintenance windows
CREATE TABLE IF NOT EXISTS status_incidents (
    incident_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    message TEXT NOT NULL,
    severity TEXT NOT NULL DEFAULT 'minor',
    status TEXT NOT NULL DEFAULT 'investigating',
    is_maintenance BOOLEAN NOT NULL DEFAULT FALSE,
    affected_components_json TEXT NOT NULL DEFAULT '[]',
    updates_json TEXT NOT NULL DEFAULT '[]',
    scheduled_start_at TEXT,
    scheduled_end_at TEXT,
    resolved_at TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_status_incidents_status_time
    ON status_incidents (status, updated_at DESC);

-- 5. Public changelog entries
CREATE TABLE IF NOT EXISTS changelog_entries (
    entry_id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    version_tag TEXT,
    title TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT 'feature',
    summary_md TEXT NOT NULL,
    published BOOLEAN NOT NULL DEFAULT FALSE,
    published_at TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_changelog_entries_pub_time
    ON changelog_entries (published, published_at DESC);

-- 6. Server-authoritative credit packs editor
CREATE TABLE IF NOT EXISTS credit_packs (
    pack_id TEXT PRIMARY KEY,
    currency TEXT NOT NULL,
    label TEXT NOT NULL,
    amount_minor BIGINT NOT NULL,
    credit_value_nano_usd BIGINT NOT NULL,
    bonus_bps INTEGER NOT NULL DEFAULT 0,
    badge_text TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_credit_packs_active_order
    ON credit_packs (active, sort_order ASC);
