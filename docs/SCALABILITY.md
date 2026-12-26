# ORBIT Horizontal Scalability & Stateless Architecture

## 1. Stateless Control-Plane Replicas (`orbitd`)
- Every `orbitd` instance is stateless across HTTP requests:
  - **Shared Durable State:** PostgreSQL 17 with `FOR UPDATE SKIP LOCKED` task claiming and `LISTEN / NOTIFY` (`orbit_wakeup`) low-latency dispatch across replicas.
  - **Shared Artifacts:** S3 / Cloudflare R2 (`ObjectArtifactStore`) for large payloads and context bundles.
  - **Optional Shared Metadata Cache:** KV / Redis read-through cache (`cloud/worker/cache.ts`) with explicit write-invalidation; zero local state required for correctness.
  - **Worker BFF Replay Protection:** Backed by Cloudflare KV (`SITE_CONFIG_KV`) with bounded L1 acceleration so replayed webhooks are deduplicated across all edge PoPs.

## 2. Background Job Queues (Non-Blocking API Path)
- Long-running maintenance (database GC, passive WAL checkpoints, audit compaction, async webhook/email alerts) executes asynchronously on `tokio::spawn` background loops in `orbitd` and `ctx.waitUntil` / scheduled crons in Cloudflare Workers—never blocking interactive HTTP handlers.

## 3. Circuit Breakers & Recovery
- **Client (`cloud/src/lib/resilience.ts`):** `CircuitBreaker` (`failureThreshold = 3`, `cooldownMs = 8000`, `Closed -> Open -> Half-Open -> Closed`) + `retryWithBackoff` (`300ms -> 800ms -> 1800ms -> 4000ms` + jitter + `Retry-After`).
- **Gateway (`crates/orbit-gateway`):** Peak-EWMA provider health scoring with `Retry-After` cooldowns and automatic failover across `1..N` named BYOK keys.
