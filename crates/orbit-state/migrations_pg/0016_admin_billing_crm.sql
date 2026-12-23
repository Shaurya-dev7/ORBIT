-- Phase A3: Payment Webhook Deliveries, Enterprise Leads CRM, and License Registry

CREATE TABLE IF NOT EXISTS payment_webhook_deliveries (
    delivery_id            TEXT PRIMARY KEY,
    provider               TEXT NOT NULL,
    event_type             TEXT NOT NULL,
    external_payment_id    TEXT NOT NULL,
    external_ref           TEXT NOT NULL,
    tenant_id              TEXT,
    currency               TEXT NOT NULL,
    amount_minor_units     BIGINT NOT NULL,
    computed_nano_usd      BIGINT NOT NULL,
    signature_verified     BOOLEAN NOT NULL DEFAULT FALSE,
    status                 TEXT NOT NULL,
    error_message          TEXT,
    payload_sanitized_json TEXT NOT NULL,
    replay_count           INTEGER NOT NULL DEFAULT 0,
    created_at             TEXT NOT NULL,
    last_replayed_at       TEXT
);

CREATE INDEX IF NOT EXISTS idx_pwd_provider_created
    ON payment_webhook_deliveries(provider, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_pwd_status_created
    ON payment_webhook_deliveries(status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_pwd_tenant_created
    ON payment_webhook_deliveries(tenant_id, created_at DESC);

CREATE TABLE IF NOT EXISTS enterprise_leads (
    lead_id               TEXT PRIMARY KEY,
    company_name          TEXT NOT NULL,
    contact_name          TEXT NOT NULL,
    email                 TEXT NOT NULL,
    deployment_model      TEXT NOT NULL,
    estimated_agents      INTEGER,
    compliance_needs_json TEXT NOT NULL DEFAULT '[]',
    notes                 TEXT,
    status                TEXT NOT NULL DEFAULT 'new',
    assigned_tenant_id    TEXT,
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_el_status_created
    ON enterprise_leads(status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_el_email
    ON enterprise_leads(email);

CREATE TABLE IF NOT EXISTS enterprise_license_registry (
    registry_id            TEXT PRIMARY KEY,
    license_id             TEXT NOT NULL UNIQUE,
    kid                    TEXT NOT NULL,
    subject                TEXT NOT NULL,
    tier                   TEXT NOT NULL,
    status                 TEXT NOT NULL DEFAULT 'active',
    issued_at              TEXT NOT NULL,
    expires_at             TEXT NOT NULL,
    grace_hours            INTEGER NOT NULL DEFAULT 0,
    max_tenants            INTEGER,
    max_concurrent_tasks   INTEGER,
    features_json          TEXT NOT NULL DEFAULT '[]',
    deployment_binding     TEXT,
    max_orbit_version      TEXT,
    ghcr_pull_token_issued BOOLEAN NOT NULL DEFAULT FALSE,
    eula_accepted_at       TEXT,
    notes                  TEXT,
    created_at             TEXT NOT NULL,
    updated_at             TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_elr_status_expires
    ON enterprise_license_registry(status, expires_at ASC);
