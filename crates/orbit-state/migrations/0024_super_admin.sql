CREATE TABLE IF NOT EXISTS admin_audit_log (
    seq_id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id TEXT NOT NULL UNIQUE,
    actor TEXT NOT NULL,
    actor_ip TEXT,
    action TEXT NOT NULL,
    target_tenant_id TEXT,
    target_resource TEXT,
    reason TEXT NOT NULL,
    before_json TEXT,
    after_json TEXT,
    prev_hash TEXT NOT NULL,
    entry_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_admin_audit_tenant_seq
    ON admin_audit_log(target_tenant_id, seq_id DESC);

CREATE INDEX IF NOT EXISTS idx_admin_audit_action_seq
    ON admin_audit_log(action, seq_id DESC);

CREATE TABLE IF NOT EXISTS platform_settings (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    settings_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
