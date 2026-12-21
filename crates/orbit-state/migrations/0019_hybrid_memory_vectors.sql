-- Phase U2: Hybrid Memory Retrieval (BM25 + Dense Vector RRF)
ALTER TABLE shared_state ADD COLUMN embedding_blob BLOB;
ALTER TABLE shared_state ADD COLUMN embedding_dim INTEGER;
ALTER TABLE shared_state ADD COLUMN embedding_model TEXT;
