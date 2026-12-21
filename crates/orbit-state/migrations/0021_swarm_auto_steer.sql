-- Phase Option B: Swarm auto-steer topic subscriptions on tasks
ALTER TABLE tasks ADD COLUMN auto_steer_topics_json TEXT NOT NULL DEFAULT '[]';
