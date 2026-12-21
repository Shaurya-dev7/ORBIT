-- Phase Option B: Swarm auto-steer topic subscriptions on tasks
ALTER TABLE tasks ADD COLUMN IF NOT EXISTS auto_steer_topics_json TEXT NOT NULL DEFAULT '[]';
