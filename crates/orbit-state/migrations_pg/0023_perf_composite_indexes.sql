-- Additive composite indexes for high-frequency tenant list queries.
-- Write-overhead note: only high-selectivity (tenant_id, status, timestamp)
-- composite indexes are added; low-selectivity standalone booleans are avoided.

CREATE INDEX IF NOT EXISTS idx_tasks_tenant_status_created
    ON tasks(tenant_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_workflows_tenant_status_created
    ON workflows(tenant_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_plans_tenant_status_updated
    ON execution_plans(tenant_id, status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_effects_status_updated
    ON effects(status, updated_at DESC);
