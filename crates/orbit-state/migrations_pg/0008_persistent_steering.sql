-- Core Quality & Memory OS Upgrade: Persistent goal/constraint pinning on steering directives.
ALTER TABLE task_steering_directives ADD COLUMN IF NOT EXISTS persistent BOOLEAN NOT NULL DEFAULT FALSE;
