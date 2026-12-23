CREATE TABLE IF NOT EXISTS tenant_provider_keys (
    tenant_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    key_hint TEXT NOT NULL,
    nonce_b64 TEXT NOT NULL,
    ciphertext_b64 TEXT NOT NULL,
    key_version INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, provider)
);

CREATE TABLE IF NOT EXISTS tenant_credit_accounts (
    tenant_id TEXT PRIMARY KEY,
    balance_nano_usd BIGINT NOT NULL DEFAULT 0,
    lifetime_credited_nano_usd BIGINT NOT NULL DEFAULT 0,
    lifetime_debited_nano_usd BIGINT NOT NULL DEFAULT 0,
    low_balance_threshold_nano_usd BIGINT NOT NULL DEFAULT 5000000000,
    grace_hours INTEGER NOT NULL DEFAULT 0,
    max_inflight_overdraft_nano_usd BIGINT NOT NULL DEFAULT 100000000,
    soft_grace_started_at TEXT,
    enforced BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tenant_credit_ledger (
    entry_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    amount_nano_usd BIGINT NOT NULL,
    balance_after_nano_usd BIGINT NOT NULL,
    external_ref TEXT,
    description TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_credit_ledger_ext_ref
    ON tenant_credit_ledger(tenant_id, external_ref)
    WHERE external_ref IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_credit_ledger_tenant_ts
    ON tenant_credit_ledger(tenant_id, created_at DESC);

CREATE TABLE IF NOT EXISTS tenant_guardrails (
    tenant_id TEXT PRIMARY KEY,
    policy_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

ALTER TABLE tenant_provider_keys ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_provider_keys;
CREATE POLICY orbit_tenant_isolation ON tenant_provider_keys
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

ALTER TABLE tenant_credit_accounts ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_credit_accounts;
CREATE POLICY orbit_tenant_isolation ON tenant_credit_accounts
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

ALTER TABLE tenant_credit_ledger ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_credit_ledger;
CREATE POLICY orbit_tenant_isolation ON tenant_credit_ledger
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));

ALTER TABLE tenant_guardrails ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_guardrails;
CREATE POLICY orbit_tenant_isolation ON tenant_guardrails
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
