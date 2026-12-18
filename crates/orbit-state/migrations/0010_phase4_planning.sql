-- Phase 4 Step 4.2: Execution Plans & Append-Only Plan Revisions

CREATE TABLE IF NOT EXISTS execution_plans (
    plan_id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL,
    goal TEXT NOT NULL,
    plan_version INTEGER NOT NULL,
    schema_version INTEGER NOT NULL,
    planner_model_id TEXT NOT NULL,
    planner_config_json TEXT NOT NULL,
    capability_ceiling_json TEXT NOT NULL,
    plan_json TEXT NOT NULL,
    status TEXT NOT NULL,
    replan_count INTEGER NOT NULL DEFAULT 0,
    rejection_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_execution_plans_workflow ON execution_plans(workflow_id);
CREATE INDEX IF NOT EXISTS idx_execution_plans_status ON execution_plans(status, updated_at);

CREATE TABLE IF NOT EXISTS plan_revisions (
    revision_id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL REFERENCES execution_plans(plan_id) ON DELETE CASCADE,
    plan_version INTEGER NOT NULL,
    planner_model_id TEXT NOT NULL,
    status TEXT NOT NULL,
    plan_json TEXT NOT NULL,
    reason TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_plan_revisions_plan ON plan_revisions(plan_id, plan_version);
