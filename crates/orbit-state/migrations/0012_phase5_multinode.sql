-- Phase 5 Step 5.4: Multi-node worker placement telemetry, drain state, and preemption support.

ALTER TABLE workers ADD COLUMN is_remote INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN hostname TEXT;
ALTER TABLE workers ADD COLUMN labels_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE workers ADD COLUMN max_concurrency INTEGER NOT NULL DEFAULT 1;
ALTER TABLE workers ADD COLUMN active_tasks INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN cpu_load_pct REAL;
ALTER TABLE workers ADD COLUMN memory_rss_bytes INTEGER;
ALTER TABLE workers ADD COLUMN draining INTEGER NOT NULL DEFAULT 0;
