-- Drop duplicate index on gateway_runs and 4 prefix-redundant indexes (PostgreSQL).
DROP INDEX IF EXISTS idx_gateway_runs_proj_key_ts;
DROP INDEX IF EXISTS idx_api_keys_tenant;
DROP INDEX IF EXISTS idx_plans_tenant;
DROP INDEX IF EXISTS idx_tasks_tenant_status;
DROP INDEX IF EXISTS idx_workflows_tenant;
