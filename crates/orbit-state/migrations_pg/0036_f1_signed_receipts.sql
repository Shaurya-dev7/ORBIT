-- Additive PostgreSQL migration: Feature 1 Phase F1.2 signed Run Receipts (`orbit.receipt.v1`),
-- signing key lifecycle metadata, and append-only `action_outcome_evidence` telemetry
-- with fail-closed Row-Level Security matching 0035_f1_workspaces.sql conventions.

CREATE TABLE IF NOT EXISTS receipt_signing_keys (
    kid TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    public_key_hex TEXT NOT NULL,
    signer_trust_tier TEXT NOT NULL,
    status TEXT NOT NULL, -- 'active', 'verify_only', 'revoked'
    created_at TEXT NOT NULL,
    rotated_at TEXT,
    revoked_at TEXT,
    revocation_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_receipt_signing_keys_tenant_status
    ON receipt_signing_keys (tenant_id, status);

ALTER TABLE receipt_signing_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE receipt_signing_keys FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON receipt_signing_keys;
CREATE POLICY orbit_tenant_isolation ON receipt_signing_keys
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

CREATE TABLE IF NOT EXISTS run_receipts (
    receipt_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
    workspace_id TEXT,
    commit_id TEXT,
    worker_id TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    signer_kid TEXT NOT NULL,
    signer_trust_tier TEXT NOT NULL,
    signer_seq BIGINT NOT NULL,
    pre_redaction_payload_sha256 TEXT NOT NULL,
    redacted BOOLEAN NOT NULL DEFAULT FALSE,
    envelope_json TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    signed_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_run_receipts_tenant_task
    ON run_receipts (tenant_id, task_id, attempt_epoch);

CREATE INDEX IF NOT EXISTS idx_run_receipts_tenant_workspace
    ON run_receipts (tenant_id, workspace_id, signed_at);

ALTER TABLE run_receipts ENABLE ROW LEVEL SECURITY;
ALTER TABLE run_receipts FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON run_receipts;
CREATE POLICY orbit_tenant_isolation ON run_receipts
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

CREATE TABLE IF NOT EXISTS action_outcome_evidence (
    evidence_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL DEFAULT 'default',
    receipt_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_epoch BIGINT NOT NULL,
    action_class TEXT NOT NULL,
    reversibility_class TEXT NOT NULL,
    verification_status TEXT NOT NULL,
    conflict_status TEXT NOT NULL,
    human_override TEXT,
    recorded_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_action_outcome_evidence_tenant_class_time
    ON action_outcome_evidence (tenant_id, action_class, recorded_at);

CREATE INDEX IF NOT EXISTS idx_action_outcome_evidence_tenant_receipt
    ON action_outcome_evidence (tenant_id, receipt_id);

ALTER TABLE action_outcome_evidence ENABLE ROW LEVEL SECURITY;
ALTER TABLE action_outcome_evidence FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON action_outcome_evidence;
CREATE POLICY orbit_tenant_isolation ON action_outcome_evidence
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
