-- Phase B4: Spam-Proof Low-Balance Alert Watermarks

CREATE TABLE IF NOT EXISTS tenant_alert_watermarks (
    tenant_id           TEXT PRIMARY KEY,
    warned_low_balance  INTEGER NOT NULL DEFAULT 0,
    warned_zero_balance INTEGER NOT NULL DEFAULT 0,
    last_alert_kind     TEXT,
    last_alerted_at     TEXT,
    updated_at          TEXT NOT NULL
);
