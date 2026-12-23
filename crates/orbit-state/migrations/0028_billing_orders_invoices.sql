-- Phase B3: Self-Serve Checkout Orders & CGST Rule 46 Sequential Invoicing

CREATE TABLE IF NOT EXISTS payment_checkout_orders (
    order_id            TEXT PRIMARY KEY,
    tenant_id           TEXT NOT NULL,
    provider            TEXT NOT NULL,
    pack_id             TEXT NOT NULL,
    currency            TEXT NOT NULL,
    amount_minor_units  INTEGER NOT NULL,
    expected_nano_usd   INTEGER NOT NULL,
    status              TEXT NOT NULL,
    external_payment_id TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_payment_checkout_orders_tenant
    ON payment_checkout_orders(tenant_id, created_at DESC);

CREATE TABLE IF NOT EXISTS invoice_fy_sequences (
    fy_code  TEXT PRIMARY KEY,
    last_seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS billing_invoices (
    invoice_id          TEXT PRIMARY KEY,
    invoice_number      TEXT NOT NULL UNIQUE,
    fy_code             TEXT NOT NULL,
    sequence_no         INTEGER NOT NULL,
    tenant_id           TEXT NOT NULL,
    external_ref        TEXT NOT NULL UNIQUE,
    provider            TEXT NOT NULL,
    external_payment_id TEXT NOT NULL,
    document_kind       TEXT NOT NULL,
    currency            TEXT NOT NULL,
    total_minor_units   INTEGER NOT NULL,
    credited_nano_usd   INTEGER NOT NULL,
    invoice_json        TEXT NOT NULL,
    issued_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_billing_invoices_tenant
    ON billing_invoices(tenant_id, issued_at DESC);

CREATE INDEX IF NOT EXISTS idx_billing_invoices_fy_seq
    ON billing_invoices(fy_code, sequence_no DESC);
