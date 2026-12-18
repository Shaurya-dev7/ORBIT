-- Phase 2 Step 2.3: Deterministic Zero-Network Recorded Replay & Hybrid Fork

ALTER TABLE tasks ADD COLUMN execution_mode TEXT NOT NULL DEFAULT 'live';
ALTER TABLE tasks ADD COLUMN source_task_id TEXT REFERENCES tasks(task_id);
ALTER TABLE tasks ADD COLUMN fork_after_step TEXT;

CREATE INDEX IF NOT EXISTS idx_tasks_source_task_id ON tasks(source_task_id);

ALTER TABLE checkpoints ADD COLUMN request_digest TEXT;
