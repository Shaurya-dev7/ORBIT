-- Phase 3 Step 3.1: Fair-Share DRR Scheduler, Placement Constraints & Deadlines

ALTER TABLE tasks ADD COLUMN deadline_at TEXT;
ALTER TABLE tasks ADD COLUMN required_tags_json TEXT NOT NULL DEFAULT '[]';

ALTER TABLE workers ADD COLUMN capabilities_tags_json TEXT NOT NULL DEFAULT '[]';
