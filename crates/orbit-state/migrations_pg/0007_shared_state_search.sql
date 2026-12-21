-- Smart Shared-Memory Search & 1-Level Progressive Disclosure (PostgreSQL tsvector + GIN)

ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS tenant_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS summary TEXT NOT NULL DEFAULT '';
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS tags_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS tags_text TEXT NOT NULL DEFAULT '';
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS searchable_text TEXT NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS idx_shared_state_tenant ON shared_state (tenant_id, scope_kind, scope_id);

ALTER TABLE shared_state
  ADD COLUMN IF NOT EXISTS search_tsv tsvector
  GENERATED ALWAYS AS (
    setweight(to_tsvector('english', coalesce(state_key, '')), 'A') ||
    setweight(to_tsvector('english', coalesce(summary, '')), 'A') ||
    setweight(to_tsvector('english', coalesce(tags_text, '')), 'B') ||
    setweight(to_tsvector('english', coalesce(searchable_text, '')), 'C')
  ) STORED;

CREATE INDEX IF NOT EXISTS idx_shared_state_search_tsv ON shared_state USING GIN (search_tsv);
