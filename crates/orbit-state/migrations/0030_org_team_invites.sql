-- Phase B5: Organization Team Membership & Invites

CREATE TABLE IF NOT EXISTS tenant_members (
    member_id        TEXT PRIMARY KEY,
    tenant_id        TEXT NOT NULL,
    email            TEXT NOT NULL,
    role             TEXT NOT NULL,
    status           TEXT NOT NULL DEFAULT 'active',
    invited_by_email TEXT,
    joined_at        TEXT NOT NULL,
    UNIQUE(tenant_id, email)
);

CREATE INDEX IF NOT EXISTS idx_tenant_members_email
    ON tenant_members(email);

CREATE INDEX IF NOT EXISTS idx_tenant_members_tenant_status
    ON tenant_members(tenant_id, status);

CREATE TABLE IF NOT EXISTS tenant_invites (
    invite_id        TEXT PRIMARY KEY,
    tenant_id        TEXT NOT NULL,
    email            TEXT NOT NULL,
    role             TEXT NOT NULL,
    token_sha256     TEXT NOT NULL UNIQUE,
    status           TEXT NOT NULL,
    invited_by_email TEXT NOT NULL,
    expires_at       TEXT NOT NULL,
    accepted_at      TEXT,
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tenant_invites_tenant_status
    ON tenant_invites(tenant_id, status);

CREATE INDEX IF NOT EXISTS idx_tenant_invites_email_status
    ON tenant_invites(email, status);
