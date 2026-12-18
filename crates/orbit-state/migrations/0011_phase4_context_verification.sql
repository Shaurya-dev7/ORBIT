-- Phase 4 Step 4.3: Cross-Model Context Bundles & Verification Engine (`CAP-012`)

CREATE TABLE IF NOT EXISTS context_bundles (
    bundle_id        TEXT PRIMARY KEY,
    workflow_id      TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    target_task_id   TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    target_model_id  TEXT,
    context_digest   TEXT NOT NULL,
    bundle_json      TEXT NOT NULL,
    taint_state_json TEXT NOT NULL,
    inline_bytes     INTEGER NOT NULL,
    omitted_bytes    INTEGER NOT NULL,
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_context_bundles_workflow
    ON context_bundles(workflow_id, created_at DESC);

CREATE TABLE IF NOT EXISTS verifications (
    verification_id    TEXT PRIMARY KEY,
    workflow_id        TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    plan_id            TEXT REFERENCES execution_plans(plan_id) ON DELETE SET NULL,
    task_id            TEXT REFERENCES tasks(task_id) ON DELETE SET NULL,
    verdict            TEXT NOT NULL,
    policy_json        TEXT NOT NULL,
    outcomes_json      TEXT NOT NULL,
    remediation_count  INTEGER NOT NULL DEFAULT 0,
    verifier_model_id  TEXT,
    detail             TEXT NOT NULL,
    created_at         TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_verifications_workflow
    ON verifications(workflow_id, created_at DESC);
