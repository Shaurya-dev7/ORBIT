-- Additive migration: Agent Role Cards + Smart Goal Runner persistence.

ALTER TABLE agents ADD COLUMN description TEXT NOT NULL DEFAULT '';
ALTER TABLE agents ADD COLUMN skills_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE agents ADD COLUMN input_schema_json TEXT;
ALTER TABLE agents ADD COLUMN output_schema_json TEXT;

CREATE TABLE IF NOT EXISTS goals (
    goal_id                   TEXT PRIMARY KEY,
    tenant_id                 TEXT NOT NULL DEFAULT 'default',
    project_id                TEXT,
    goal_text                 TEXT NOT NULL,
    execution_mode            TEXT NOT NULL DEFAULT 'auto',
    routing_decision_json     TEXT NOT NULL,
    status                    TEXT NOT NULL,
    plan_id                   TEXT,
    workflow_id               TEXT,
    root_task_id              TEXT,
    verification_result_json  TEXT,
    final_output_json         TEXT,
    final_artifact_ref        TEXT,
    error_message             TEXT,
    created_at                TEXT NOT NULL,
    updated_at                TEXT NOT NULL,
    completed_at              TEXT
);

CREATE INDEX IF NOT EXISTS idx_goals_tenant_created
    ON goals (tenant_id, created_at DESC);
