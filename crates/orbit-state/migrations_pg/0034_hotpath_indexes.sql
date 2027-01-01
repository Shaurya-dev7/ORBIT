-- P2.2: Additive PostgreSQL composite indexes for SQL GROUP BY metrics & hot-path status queries.
-- Avoids duplicating existing indexes (idx_tasks_tenant_status_created, idx_capability_grants_task, checkpoints PK).

CREATE INDEX IF NOT EXISTS idx_tasks_status_wf
    ON tasks(status, workflow_id);

CREATE INDEX IF NOT EXISTS idx_usage_records_agg
    ON usage_records(operation_kind, target_name, usage_source, replayed, cache_hit);

CREATE INDEX IF NOT EXISTS idx_events_kind
    ON events(event_kind);
