-- Phase U2: Hybrid Memory Retrieval (BM25 + Dense Vector RRF)
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS embedding_blob BYTEA;
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS embedding_dim INTEGER;
ALTER TABLE shared_state ADD COLUMN IF NOT EXISTS embedding_model TEXT;
