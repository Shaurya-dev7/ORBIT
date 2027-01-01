-- Additive SQLite migration: Feature 2 Phase F2.1 compiled, content-addressed Worker Cards
-- and per-(tenant_id, card_digest, action_risk_class) trust tier states.

CREATE TABLE IF NOT EXISTS worker_cards (
    card_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    slug TEXT NOT NULL,
    version_seq INTEGER NOT NULL,
    card_digest TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    harness_kind TEXT NOT NULL,
    model_pin TEXT NOT NULL,
    schedule_eligible INTEGER NOT NULL DEFAULT 0,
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

CREATE TABLE IF NOT EXISTS worker_card_trust_states (
    tenant_id TEXT NOT NULL DEFAULT 'default',
    card_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    trust_tier TEXT NOT NULL DEFAULT 'manual',
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, card_digest, action_risk_class)
);
