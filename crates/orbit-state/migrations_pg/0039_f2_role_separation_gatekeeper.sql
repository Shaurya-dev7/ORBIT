-- Additive PostgreSQL migration: Feature 2 Phase F2.2 3-plane role separation,
-- evidence-only verifier attestations, and atomic one-shot Gatekeeper release tokens
-- with fail-closed Row-Level Security matching 0038_f2_worker_cards.sql conventions.

CREATE TABLE IF NOT EXISTS verifier_attestations (
    attestation_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
    receipt_id TEXT NOT NULL,
    card_digest TEXT NOT NULL,
    worker_model_pin TEXT NOT NULL,
    verifier_model_family TEXT NOT NULL,
    verdict TEXT NOT NULL, -- 'pass' | 'fail' | 'escalate'
    evidence_sha256 TEXT NOT NULL,
    rationale_codes_json TEXT NOT NULL,
    evidence_summary_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_verifier_attestations_tenant_task_time
    ON verifier_attestations (tenant_id, task_id, created_at DESC);

ALTER TABLE verifier_attestations ENABLE ROW LEVEL SECURITY;
ALTER TABLE verifier_attestations FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON verifier_attestations;
CREATE POLICY orbit_tenant_isolation ON verifier_attestations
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

CREATE TABLE IF NOT EXISTS gatekeeper_release_tokens (
    release_token_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
    card_digest TEXT NOT NULL,
    tool_id TEXT NOT NULL,
    action_class TEXT NOT NULL,
    target_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    token_hmac_sha256 TEXT NOT NULL UNIQUE,
    approved_via TEXT NOT NULL,
    approved_by TEXT,
    receipt_id TEXT,
    attestation_id TEXT,
    issued_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    consumed_at TEXT,
    consumed_by_effect_id TEXT
);

CREATE INDEX IF NOT EXISTS idx_gatekeeper_tokens_tenant_task_time
    ON gatekeeper_release_tokens (tenant_id, task_id, issued_at DESC);

ALTER TABLE gatekeeper_release_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE gatekeeper_release_tokens FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON gatekeeper_release_tokens;
CREATE POLICY orbit_tenant_isolation ON gatekeeper_release_tokens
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
