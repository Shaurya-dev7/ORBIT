-- Additive PostgreSQL migration: Feature 2 Phase F2.1 compiled, content-addressed Worker Cards
-- and per-(tenant_id, card_digest, action_risk_class) trust tier states with fail-closed RLS.

CREATE TABLE IF NOT EXISTS worker_cards (
    card_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    slug TEXT NOT NULL,
    version_seq BIGINT NOT NULL,
    card_digest TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    harness_kind TEXT NOT NULL,
    model_pin TEXT NOT NULL,
    schedule_eligible BOOLEAN NOT NULL DEFAULT FALSE,
    status TEXT NOT NULL DEFAULT 'active', -- 'active' | 'revoked'
    manifest_json TEXT NOT NULL,
    compiled_policy_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    revocation_reason TEXT,
    UNIQUE (tenant_id, card_digest)
);

CREATE INDEX IF NOT EXISTS idx_worker_cards_tenant_slug_ver
    ON worker_cards (tenant_id, slug, version_seq DESC);

CREATE INDEX IF NOT EXISTS idx_worker_cards_tenant_status
    ON worker_cards (tenant_id, status);

ALTER TABLE worker_cards ENABLE ROW LEVEL SECURITY;
ALTER TABLE worker_cards FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON worker_cards;
CREATE POLICY orbit_tenant_isolation ON worker_cards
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

CREATE TABLE IF NOT EXISTS worker_card_trust_states (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    card_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    trust_tier TEXT NOT NULL DEFAULT 'manual',
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, card_digest, action_risk_class)
);

ALTER TABLE worker_card_trust_states ENABLE ROW LEVEL SECURITY;
ALTER TABLE worker_card_trust_states FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON worker_card_trust_states;
CREATE POLICY orbit_tenant_isolation ON worker_card_trust_states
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
