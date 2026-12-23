CREATE TABLE IF NOT EXISTS platform_kill_switches (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    switches_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS platform_rate_overrides (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    overrides_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
