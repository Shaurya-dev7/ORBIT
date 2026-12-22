CREATE TABLE IF NOT EXISTS license_clock_watermark (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    high_water_unix_secs BIGINT NOT NULL,
    license_id TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
