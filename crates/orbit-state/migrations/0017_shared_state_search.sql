-- Smart Shared-Memory Search & 1-Level Progressive Disclosure (SQLite FTS5)

ALTER TABLE shared_state ADD COLUMN tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE shared_state ADD COLUMN summary TEXT NOT NULL DEFAULT '';
ALTER TABLE shared_state ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE shared_state ADD COLUMN tags_text TEXT NOT NULL DEFAULT '';
ALTER TABLE shared_state ADD COLUMN searchable_text TEXT NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS idx_shared_state_tenant ON shared_state (tenant_id, scope_kind, scope_id);

CREATE VIRTUAL TABLE IF NOT EXISTS shared_state_fts USING fts5(
    state_key,
    summary,
    tags_text,
    searchable_text,
    content='shared_state',
    content_rowid='rowid',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS trg_shared_state_ai AFTER INSERT ON shared_state BEGIN
    INSERT INTO shared_state_fts(rowid, state_key, summary, tags_text, searchable_text)
    VALUES (new.rowid, new.state_key, new.summary, new.tags_text, new.searchable_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_shared_state_ad AFTER DELETE ON shared_state BEGIN
    INSERT INTO shared_state_fts(shared_state_fts, rowid, state_key, summary, tags_text, searchable_text)
    VALUES ('delete', old.rowid, old.state_key, old.summary, old.tags_text, old.searchable_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_shared_state_au AFTER UPDATE ON shared_state BEGIN
    INSERT INTO shared_state_fts(shared_state_fts, rowid, state_key, summary, tags_text, searchable_text)
    VALUES ('delete', old.rowid, old.state_key, old.summary, old.tags_text, old.searchable_text);
    INSERT INTO shared_state_fts(rowid, state_key, summary, tags_text, searchable_text)
    VALUES (new.rowid, new.state_key, new.summary, new.tags_text, new.searchable_text);
END;

INSERT INTO shared_state_fts(shared_state_fts) VALUES('rebuild');
