-- ORBIT Phase 1–4 Consolidated PostgreSQL Schema (Production Backend)
-- Covers 100% of tables & columns from SQLite migrations 0001..0011 plus
-- production partial indexes for multi-dispatcher `FOR UPDATE SKIP LOCKED` claiming.

CREATE TABLE IF NOT EXISTS agents (
    agent_id                  TEXT NOT NULL,
    version                   TEXT NOT NULL,
    name                      TEXT NOT NULL,
    runtime                   TEXT NOT NULL,
    entrypoint                TEXT NOT NULL,
    capability_ceiling_json   TEXT NOT NULL,
    default_budget_json       TEXT NOT NULL,
    checkpoint_schema_version INTEGER NOT NULL,
    status                    TEXT NOT NULL,
    created_at                TEXT NOT NULL,
    PRIMARY KEY (agent_id, version)
);

CREATE TABLE IF NOT EXISTS workflows (
    workflow_id             TEXT PRIMARY KEY,
    budget_limits_json      TEXT NOT NULL,
    budget_usage_json       TEXT NOT NULL,
    status                  TEXT NOT NULL,
    supervision_policy_json TEXT NOT NULL DEFAULT '{"kind":"isolate_failed_branch"}',
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    task_id                  TEXT PRIMARY KEY,
    workflow_id              TEXT NOT NULL REFERENCES workflows(workflow_id),
    agent_id                 TEXT NOT NULL,
    agent_version            TEXT NOT NULL,
    status                   TEXT NOT NULL,
    attempt_epoch            BIGINT NOT NULL,
    priority                 TEXT NOT NULL,
    idempotency_key          TEXT NOT NULL,
    request_digest           TEXT NOT NULL,
    input_json               TEXT NOT NULL,
    output_json              TEXT,
    budget_limits_json       TEXT NOT NULL,
    budget_usage_json        TEXT NOT NULL,
    execution_mode           TEXT NOT NULL DEFAULT 'live',
    source_task_id           TEXT REFERENCES tasks(task_id),
    fork_after_step          TEXT,
    taint_state_json         TEXT NOT NULL DEFAULT '{"level":"clean"}',
    traceparent              TEXT,
    queued_at                TEXT,
    started_at               TEXT,
    completed_at             TEXT,
    last_recovery_started_at TEXT,
    last_recovery_completed_at TEXT,
    deadline_at              TEXT,
    required_tags_json       TEXT NOT NULL DEFAULT '[]',
    parent_task_id           TEXT REFERENCES tasks(task_id),
    dag_node_key             TEXT,
    dag_failure_policy       TEXT NOT NULL DEFAULT 'fail_fast',
    supervision_restarts     INTEGER NOT NULL DEFAULT 0,
    created_at               TEXT NOT NULL,
    updated_at               TEXT NOT NULL,
    UNIQUE (workflow_id, idempotency_key),
    FOREIGN KEY (agent_id, agent_version) REFERENCES agents(agent_id, version)
);

-- Production partial index for fast `FOR UPDATE SKIP LOCKED` dispatch claiming
CREATE INDEX IF NOT EXISTS idx_tasks_queued_dispatch
    ON tasks (priority, created_at)
    WHERE status = 'queued';
CREATE INDEX IF NOT EXISTS idx_tasks_status_priority ON tasks (status, priority);
CREATE INDEX IF NOT EXISTS idx_tasks_source_task_id ON tasks (source_task_id);
CREATE INDEX IF NOT EXISTS idx_tasks_workflow ON tasks (workflow_id);

CREATE TABLE IF NOT EXISTS capability_grants (
    grant_id        TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL REFERENCES tasks(task_id),
    capability_json TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    revoked_at      TEXT,
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_capability_grants_task ON capability_grants (task_id);

CREATE TABLE IF NOT EXISTS budget_reservations (
    reservation_id TEXT PRIMARY KEY,
    workflow_id    TEXT NOT NULL REFERENCES workflows(workflow_id),
    task_id        TEXT NOT NULL REFERENCES tasks(task_id),
    estimated_json TEXT NOT NULL,
    created_at     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_budget_reservations_wf ON budget_reservations (workflow_id);
CREATE INDEX IF NOT EXISTS idx_budget_reservations_task ON budget_reservations (task_id);

CREATE TABLE IF NOT EXISTS checkpoints (
    task_id          TEXT NOT NULL REFERENCES tasks(task_id),
    step_key         TEXT NOT NULL,
    attempt_epoch    BIGINT NOT NULL,
    schema_version   INTEGER NOT NULL,
    kind             TEXT NOT NULL,
    payload_ref_json TEXT NOT NULL,
    payload_digest   TEXT NOT NULL,
    request_digest   TEXT,
    cost_nano_usd    BIGINT NOT NULL,
    created_at       TEXT NOT NULL,
    PRIMARY KEY (task_id, step_key)
);

CREATE TABLE IF NOT EXISTS effects (
    effect_id        TEXT PRIMARY KEY,
    task_id          TEXT NOT NULL REFERENCES tasks(task_id),
    attempt_epoch    BIGINT NOT NULL,
    capability_json  TEXT NOT NULL,
    idempotency_key  TEXT NOT NULL UNIQUE,
    request_digest   TEXT NOT NULL,
    status           TEXT NOT NULL,
    receipt_ref_json TEXT,
    resolution_json  TEXT,
    updated_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_effects_task ON effects (task_id);
-- Partial index for fast INV-05 OUTCOME_UNKNOWN checks
CREATE INDEX IF NOT EXISTS idx_effects_outcome_unknown
    ON effects (task_id)
    WHERE status = 'outcome_unknown';

CREATE TABLE IF NOT EXISTS workers (
    worker_id              TEXT PRIMARY KEY,
    runtime                TEXT NOT NULL,
    pid                    BIGINT NOT NULL,
    status                 TEXT NOT NULL,
    capabilities_tags_json TEXT NOT NULL DEFAULT '[]',
    last_heartbeat_at      TEXT NOT NULL,
    registered_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    seq_id         BIGSERIAL PRIMARY KEY,
    ts             TEXT NOT NULL,
    workflow_id    TEXT NOT NULL,
    task_id        TEXT,
    attempt_epoch  BIGINT,
    execution_mode TEXT NOT NULL,
    event_kind     TEXT NOT NULL,
    detail_json    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_task_seq ON events (task_id, seq_id);
CREATE INDEX IF NOT EXISTS idx_events_workflow_seq ON events (workflow_id, seq_id);

CREATE TABLE IF NOT EXISTS tools (
    tool_id                  TEXT PRIMARY KEY,
    name                     TEXT NOT NULL UNIQUE,
    kind                     TEXT NOT NULL,
    description              TEXT NOT NULL,
    input_schema_json        TEXT NOT NULL,
    pinned_definition_digest TEXT NOT NULL,
    trust_level              TEXT NOT NULL,
    side_effect_class        TEXT NOT NULL,
    default_replay_policy    TEXT NOT NULL,
    endpoint_url             TEXT,
    root_dir                 TEXT,
    quarantined              INTEGER NOT NULL DEFAULT 0,
    timeout_ms               BIGINT NOT NULL,
    created_at               TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_records (
    record_id           TEXT PRIMARY KEY,
    workflow_id         TEXT NOT NULL,
    task_id             TEXT NOT NULL REFERENCES tasks(task_id),
    attempt_epoch       BIGINT NOT NULL,
    operation_kind      TEXT NOT NULL,
    provider            TEXT NOT NULL,
    target_name         TEXT NOT NULL,
    usage_source        TEXT NOT NULL,
    input_tokens        BIGINT NOT NULL,
    output_tokens       BIGINT NOT NULL,
    cost_nano_usd       BIGINT NOT NULL,
    replayed            INTEGER NOT NULL DEFAULT 0,
    kernel_overhead_us  BIGINT NOT NULL DEFAULT 0,
    upstream_latency_ms BIGINT NOT NULL DEFAULT 0,
    cache_hit           INTEGER NOT NULL DEFAULT 0,
    fallback_used       INTEGER NOT NULL DEFAULT 0,
    created_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_records_task ON usage_records (task_id);
CREATE INDEX IF NOT EXISTS idx_usage_records_target ON usage_records (operation_kind, target_name);

CREATE TABLE IF NOT EXISTS task_dependencies (
    workflow_id        TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    task_id            TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    depends_on_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, depends_on_task_id)
);
CREATE INDEX IF NOT EXISTS idx_task_deps_workflow ON task_dependencies (workflow_id);
CREATE INDEX IF NOT EXISTS idx_task_deps_upstream ON task_dependencies (depends_on_task_id);

CREATE TABLE IF NOT EXISTS barriers (
    barrier_id            TEXT PRIMARY KEY,
    workflow_id           TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    owner_task_id         TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    barrier_key           TEXT,
    watched_task_ids_json TEXT NOT NULL,
    quorum_count          INTEGER NOT NULL,
    on_timeout            TEXT NOT NULL DEFAULT 'fail',
    timeout_at            TEXT,
    status                TEXT NOT NULL DEFAULT 'waiting',
    result_json           TEXT,
    created_at            TEXT NOT NULL,
    resolved_at           TEXT
);
CREATE INDEX IF NOT EXISTS idx_barriers_status ON barriers (status, timeout_at);
CREATE INDEX IF NOT EXISTS idx_barriers_owner ON barriers (owner_task_id, created_at);

CREATE TABLE IF NOT EXISTS shared_state (
    scope_kind         TEXT NOT NULL,
    scope_id           TEXT NOT NULL,
    state_key          TEXT NOT NULL,
    version            BIGINT NOT NULL,
    owner_principal    TEXT NOT NULL,
    acl_json           TEXT NOT NULL,
    conflict_policy    TEXT NOT NULL DEFAULT 'reject_stale',
    payload_ref_json   TEXT NOT NULL,
    taint_state_json   TEXT NOT NULL DEFAULT '{"level":"clean"}',
    expires_at         TEXT,
    updated_by_task_id TEXT,
    updated_at         TEXT NOT NULL,
    PRIMARY KEY (scope_kind, scope_id, state_key)
);
CREATE INDEX IF NOT EXISTS idx_shared_state_expires ON shared_state (expires_at);

CREATE TABLE IF NOT EXISTS state_conflicts (
    conflict_id       TEXT PRIMARY KEY,
    workflow_id       TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    task_id           TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    attempt_epoch     BIGINT NOT NULL,
    scope_kind        TEXT NOT NULL,
    scope_id          TEXT NOT NULL,
    state_key         TEXT NOT NULL,
    policy            TEXT NOT NULL,
    expected_version  BIGINT NOT NULL,
    current_version   BIGINT NOT NULL,
    resolution_status TEXT NOT NULL,
    detail_json       TEXT NOT NULL,
    created_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_state_conflicts_key
    ON state_conflicts (scope_kind, scope_id, state_key, created_at);
CREATE INDEX IF NOT EXISTS idx_state_conflicts_wf
    ON state_conflicts (workflow_id, created_at);

CREATE TABLE IF NOT EXISTS leases (
    resource_key   TEXT PRIMARY KEY,
    workflow_id    TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    holder_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    attempt_epoch  BIGINT NOT NULL,
    fencing_token  BIGINT NOT NULL,
    acquired_at    TEXT NOT NULL,
    expires_at     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_leases_expires ON leases (expires_at);
CREATE INDEX IF NOT EXISTS idx_leases_holder ON leases (holder_task_id);

CREATE TABLE IF NOT EXISTS lease_tokens (
    resource_key       TEXT PRIMARY KEY,
    last_fencing_token BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS topic_subscriptions (
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    topic       TEXT NOT NULL,
    mailbox_id  TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    PRIMARY KEY (workflow_id, topic, mailbox_id)
);

CREATE TABLE IF NOT EXISTS mailbox_messages (
    message_id        TEXT PRIMARY KEY,
    workflow_id       TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    sender_task_id    TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    recipient_mailbox TEXT NOT NULL,
    topic             TEXT,
    message_type      TEXT NOT NULL,
    schema_version    INTEGER NOT NULL DEFAULT 1,
    payload_ref_json  TEXT NOT NULL,
    taint_state_json  TEXT NOT NULL DEFAULT '{"level":"clean"}',
    idempotency_key   TEXT,
    delivery_attempts INTEGER NOT NULL DEFAULT 0,
    max_deliveries    INTEGER NOT NULL DEFAULT 3,
    status            TEXT NOT NULL DEFAULT 'pending',
    dlq_reason        TEXT,
    created_at        TEXT NOT NULL,
    expires_at        TEXT,
    acked_at          TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_mailbox_messages_idem
    ON mailbox_messages (workflow_id, sender_task_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_mailbox_messages_pending
    ON mailbox_messages (workflow_id, recipient_mailbox, status, created_at);
CREATE INDEX IF NOT EXISTS idx_mailbox_messages_expires
    ON mailbox_messages (status, expires_at);

CREATE TABLE IF NOT EXISTS models (
    model_id                  TEXT PRIMARY KEY,
    provider                  TEXT NOT NULL,
    display_name              TEXT NOT NULL,
    capabilities_json         TEXT NOT NULL,
    context_window_tokens     INTEGER NOT NULL,
    cost_tier                 TEXT NOT NULL,
    input_nano_usd_per_token  BIGINT NOT NULL,
    output_nano_usd_per_token BIGINT NOT NULL,
    expected_latency_ms       INTEGER NOT NULL,
    health                    TEXT NOT NULL DEFAULT 'healthy',
    enabled                   INTEGER NOT NULL DEFAULT 1,
    updated_at                TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_models_provider_health ON models (provider, health, enabled);

CREATE TABLE IF NOT EXISTS llm_response_cache (
    cache_key           TEXT PRIMARY KEY,
    model_id            TEXT NOT NULL,
    provider            TEXT NOT NULL,
    response_json       TEXT NOT NULL,
    input_tokens        BIGINT NOT NULL DEFAULT 0,
    output_tokens       BIGINT NOT NULL DEFAULT 0,
    saved_cost_nano_usd BIGINT NOT NULL DEFAULT 0,
    hit_count           BIGINT NOT NULL DEFAULT 0,
    created_at          TEXT NOT NULL,
    expires_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_llm_cache_expires ON llm_response_cache (expires_at);

CREATE TABLE IF NOT EXISTS execution_plans (
    plan_id                 TEXT PRIMARY KEY,
    workflow_id             TEXT NOT NULL,
    goal                    TEXT NOT NULL,
    plan_version            INTEGER NOT NULL,
    schema_version          INTEGER NOT NULL,
    planner_model_id        TEXT NOT NULL,
    planner_config_json     TEXT NOT NULL,
    capability_ceiling_json TEXT NOT NULL,
    plan_json               TEXT NOT NULL,
    status                  TEXT NOT NULL,
    replan_count            INTEGER NOT NULL DEFAULT 0,
    rejection_reason        TEXT,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_execution_plans_workflow ON execution_plans (workflow_id);
CREATE INDEX IF NOT EXISTS idx_execution_plans_status ON execution_plans (status, updated_at);

CREATE TABLE IF NOT EXISTS plan_revisions (
    revision_id      TEXT PRIMARY KEY,
    plan_id          TEXT NOT NULL REFERENCES execution_plans(plan_id) ON DELETE CASCADE,
    plan_version     INTEGER NOT NULL,
    planner_model_id TEXT NOT NULL,
    status           TEXT NOT NULL,
    plan_json        TEXT NOT NULL,
    reason           TEXT,
    created_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_plan_revisions_plan ON plan_revisions (plan_id, plan_version);

CREATE TABLE IF NOT EXISTS context_bundles (
    bundle_id        TEXT PRIMARY KEY,
    workflow_id      TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    target_task_id   TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    target_model_id  TEXT,
    context_digest   TEXT NOT NULL,
    bundle_json      TEXT NOT NULL,
    taint_state_json TEXT NOT NULL,
    inline_bytes     BIGINT NOT NULL,
    omitted_bytes    BIGINT NOT NULL,
    created_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_context_bundles_workflow
    ON context_bundles (workflow_id, created_at DESC);

CREATE TABLE IF NOT EXISTS verifications (
    verification_id   TEXT PRIMARY KEY,
    workflow_id       TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    plan_id           TEXT REFERENCES execution_plans(plan_id) ON DELETE SET NULL,
    task_id           TEXT REFERENCES tasks(task_id) ON DELETE SET NULL,
    verdict           TEXT NOT NULL,
    policy_json       TEXT NOT NULL,
    outcomes_json     TEXT NOT NULL,
    remediation_count INTEGER NOT NULL DEFAULT 0,
    verifier_model_id TEXT,
    detail            TEXT NOT NULL,
    created_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_verifications_workflow
    ON verifications (workflow_id, created_at DESC);
