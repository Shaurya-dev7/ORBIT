-- Phase 3 Step 3.4: Typed Agent Mailboxes, Pub-Sub Topics, DLQs & Workflow Subtree Supervision

CREATE TABLE IF NOT EXISTS topic_subscriptions (
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    topic TEXT NOT NULL,
    mailbox_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (workflow_id, topic, mailbox_id)
);

CREATE TABLE IF NOT EXISTS mailbox_messages (
    message_id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES workflows(workflow_id) ON DELETE CASCADE,
    sender_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    recipient_mailbox TEXT NOT NULL,
    topic TEXT,
    message_type TEXT NOT NULL,
    schema_version INTEGER NOT NULL DEFAULT 1,
    payload_ref_json TEXT NOT NULL,
    taint_state_json TEXT NOT NULL DEFAULT '{"level":"clean"}',
    idempotency_key TEXT,
    delivery_attempts INTEGER NOT NULL DEFAULT 0,
    max_deliveries INTEGER NOT NULL DEFAULT 3,
    status TEXT NOT NULL DEFAULT 'pending',
    dlq_reason TEXT,
    created_at TEXT NOT NULL,
    expires_at TEXT,
    acked_at TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_mailbox_messages_idem
    ON mailbox_messages (workflow_id, sender_task_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_mailbox_messages_pending
    ON mailbox_messages (workflow_id, recipient_mailbox, status, created_at);
CREATE INDEX IF NOT EXISTS idx_mailbox_messages_expires
    ON mailbox_messages (status, expires_at);

ALTER TABLE workflows
    ADD COLUMN supervision_policy_json TEXT NOT NULL DEFAULT '{"kind":"isolate_failed_branch"}';
ALTER TABLE tasks
    ADD COLUMN supervision_restarts INTEGER NOT NULL DEFAULT 0;
