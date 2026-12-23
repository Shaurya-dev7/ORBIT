-- Phase B4: Spam-Proof Low-Balance Alert Watermarks

CREATE TABLE IF NOT EXISTS tenant_alert_watermarks (
    tenant_id           TEXT PRIMARY KEY,
    warned_low_balance  BOOLEAN NOT NULL DEFAULT FALSE,
    warned_zero_balance BOOLEAN NOT NULL DEFAULT FALSE,
    last_alert_kind     TEXT,
    last_alerted_at     TEXT,
    updated_at          TEXT NOT NULL
);

ALTER TABLE tenant_alert_watermarks ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS orbit_tenant_isolation ON tenant_alert_watermarks;
CREATE POLICY orbit_tenant_isolation ON tenant_alert_watermarks
    USING (current_setting('orbit.current_tenant', true) IS NULL OR current_setting('orbit.current_tenant', true) = '' OR tenant_id = current_setting('orbit.current_tenant', true));
