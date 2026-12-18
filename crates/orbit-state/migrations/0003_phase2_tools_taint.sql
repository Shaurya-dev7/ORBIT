-- Phase 2 Step 2.4: External Tool Registry, Cryptographic Pinning & Dynamic Taint Tracking

CREATE TABLE IF NOT EXISTS tools (
    tool_id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    description TEXT NOT NULL,
    input_schema_json TEXT NOT NULL,
    pinned_definition_digest TEXT NOT NULL,
    trust_level TEXT NOT NULL,
    side_effect_class TEXT NOT NULL,
    default_replay_policy TEXT NOT NULL,
    endpoint_url TEXT,
    root_dir TEXT,
    quarantined INTEGER NOT NULL DEFAULT 0,
    timeout_ms INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

ALTER TABLE tasks ADD COLUMN taint_state_json TEXT NOT NULL DEFAULT '{"level":"clean"}';
