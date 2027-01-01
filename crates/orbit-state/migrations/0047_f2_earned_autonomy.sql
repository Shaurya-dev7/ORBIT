-- Additive SQLite migration: Feature 2 Phase F2.3 earned automation gates,
-- evidence window reset, trust promotion requests, append-only audit log,
-- and policy-guarded Worker Card schedules.

ALTER TABLE action_outcome_evidence ADD COLUMN card_digest TEXT;

CREATE INDEX IF NOT EXISTS idx_action_outcome_evidence_tenant_card_time
    ON action_outcome_evidence (tenant_id, card_digest, action_class, recorded_at);

ALTER TABLE worker_card_trust_states ADD COLUMN evidence_window_reset_at TEXT;

CREATE TABLE IF NOT EXISTS trust_promotion_requests (
    request_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    card_id TEXT NOT NULL,
    card_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    from_tier TEXT NOT NULL,
    to_tier TEXT NOT NULL,
    stage TEXT NOT NULL,
    eligibility_snapshot_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'approved' | 'rejected'
    requested_by TEXT NOT NULL,
    reviewed_by TEXT,
    review_note TEXT,
    created_at TEXT NOT NULL,
    reviewed_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_trust_promotions_tenant_status_time
    ON trust_promotion_requests (tenant_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS trust_tier_audit_log (
    audit_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    card_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    from_tier TEXT NOT NULL,
    to_tier TEXT NOT NULL,
    trigger_kind TEXT NOT NULL, -- 'human_promotion' | 'human_demotion' | 'zero_tolerance_fault' | 'cusum_drift'
    actor TEXT NOT NULL,
    reason TEXT NOT NULL,
    evidence_window_reset_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_trust_audit_tenant_card_time
    ON trust_tier_audit_log (tenant_id, card_digest, created_at DESC);

CREATE TABLE IF NOT EXISTS worker_card_schedules (
    schedule_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    card_id TEXT NOT NULL,
    pinned_card_digest TEXT NOT NULL,
    action_risk_class TEXT NOT NULL,
    interval_seconds INTEGER NOT NULL,
    input_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    audit_probe_bps INTEGER NOT NULL DEFAULT 1000,
    run_seq INTEGER NOT NULL DEFAULT 0,
    last_run_at TEXT,
    next_run_at TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_worker_card_schedules_tenant_enabled_next
    ON worker_card_schedules (tenant_id, enabled, next_run_at);
