-- Phase 2 Step 2.5: OpenTelemetry Trace Context & Durable Usage / Metrics Persistence

CREATE TABLE IF NOT EXISTS usage_records (
    record_id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(task_id),
    attempt_epoch INTEGER NOT NULL,
    operation_kind TEXT NOT NULL,
    provider TEXT NOT NULL,
    target_name TEXT NOT NULL,
    usage_source TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cost_nano_usd INTEGER NOT NULL,
    replayed INTEGER NOT NULL DEFAULT 0,
    kernel_overhead_us INTEGER NOT NULL DEFAULT 0,
    upstream_latency_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_usage_records_task ON usage_records(task_id);
CREATE INDEX IF NOT EXISTS idx_usage_records_target ON usage_records(operation_kind, target_name);

ALTER TABLE tasks ADD COLUMN traceparent TEXT;
ALTER TABLE tasks ADD COLUMN queued_at TEXT;
ALTER TABLE tasks ADD COLUMN started_at TEXT;
ALTER TABLE tasks ADD COLUMN completed_at TEXT;
ALTER TABLE tasks ADD COLUMN last_recovery_started_at TEXT;
ALTER TABLE tasks ADD COLUMN last_recovery_completed_at TEXT;
