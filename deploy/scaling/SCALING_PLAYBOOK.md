# ORBIT Pragmatic Scaling Playbook (Items 19–24)

This playbook documents **already-active** scalability controls in ORBIT and the exact workload thresholds and lag-safe runbooks required before activating heavyweight infrastructure (autoscaling, read replicas, and table partitioning).

> **Engineering Principle:** Single-binary `orbitd` + WAL SQLite (or single-primary Postgres) handles early/mid-stage traffic with zero operational overhead. Do **not** deploy Kubernetes HPA, Postgres read replicas, or partitioned DDL until the measured threshold below is crossed.

---

## 1. Already Active Scalability Controls (Verified in Code)

| Item | Mechanism | Where Implemented | Verification |
| :--- | :--- | :--- | :--- |
| **21. Exponential Backoff + Jitter** | Full-jitter exponential backoff (`retryWithBackoff`), circuit breaker, and SSE `Last-Event-ID` reconnect | `cloud/src/lib/resilience.ts`, `cloud/src/lib/useCloudStream.ts` | `cloud/tests/resilience.test.ts`, `cloud/tests/useCloudStream.test.ts` |
| **22. Object Storage Offloading** | S3/R2-compatible `ObjectArtifactStore` keeps large blobs, traces, and artifacts out of DB rows | `crates/orbit-state/src/artifacts.rs` | `cargo test -p orbit-state` |
| **24. Bounded Queue / Backpressure** | `ORBIT_MAX_QUEUE_DEPTH` enforces hard admission cap and returns `503` + `Retry-After` before OOM | `crates/orbit-api/src/handlers/tasks.rs`, `crates/orbit-worker/` | `cargo test -p orbit-api --test fair_scheduler_http` |

---

## 2. Threshold-Gated Infrastructure (Activate Only When Needed)

### Item 19 — Horizontal / Vertical Autoscaling (`orbitd` + BFF)
- **Activation Threshold:** Sustained `orbitd` CPU > **70%** for > 5 minutes, `p95` API latency > **250ms** on non-LLM routes, or repeated `ORBIT_MAX_QUEUE_DEPTH` (`503`) rejections during normal traffic.
- **Prerequisites:**
  1. Switch `orbitd` state backend from SQLite to Postgres (`DATABASE_URL`).
  2. Enable `ObjectArtifactStore` (S3/R2) so no local disk artifact state is pinned to a single pod.
  3. Enable optional `REDIS_URL` for shared rate-limit / metadata cache invalidation across replicas.
- **Runbook:**
  - Set `deploy/helm/orbit/values.yaml` `autoscaling.enabled: true`, `minReplicas: 2`, `maxReplicas: 10`, `targetCPUUtilizationPercentage: 65`.
  - When `orbitd` sits behind a trusted reverse proxy (Cloudflare/Nginx/ALB), set `ORBIT_TRUST_PROXY_HEADERS=1` so per-IP rate limiting reads `X-Forwarded-For`; leave it unset (`0`) for direct exposure so spoofed `X-Forwarded-For` headers are ignored.
  - Keep `SIGTERM` graceful drain (`--shutdown-grace-secs 30`) so in-flight worker tasks and `OUTCOME_UNKNOWN` ledgers flush cleanly before pod termination.

### Item 20 — Postgres Read Replicas & Lag-Safe Routing
- **Activation Threshold:** Primary Postgres read QPS > **5,000**, primary CPU > **65%**, or analytics/dashboard queries causing lock/I/O contention on transactional writes.
- **Lag-Safe Routing Rules (CRITICAL):**
  - **MUST stay on Primary (zero replication lag tolerance):**
    - Auth, RBAC, API key verification, and `attempt_epoch` fencing (`INV-02`).
    - Atomic `NanoUsd` budget pre-reservation & settlement (`INV-04`).
    - `OUTCOME_UNKNOWN` effect resolution & plan approval gates (`INV-05`).
    - Immediate post-write read-your-own-writes (`PUT /v1/tenant/profile`, `POST /provider-keys`).
  - **Safe for Read Replica (tolerates <= 1–2s lag):**
    - Historical `GET /v1/tenants/{id}/dashboard` aggregates & cost breakdowns.
    - `GET /v1/audit/export` and historical `GET /v1/executions/{id}/events` timelines.
- **Failover:** If replica lag exceeds `5s` (`pg_last_xact_replay_timestamp()`), automatically route reads back to Primary.

### Item 23 — Monthly Time-Range Table Partitioning
- **Activation Threshold:** Any append-only table (`events`, `effect_ledger`, `admin_audit_log`, `cloud_usage_ledger`) exceeds **50,000,000 rows** or **50 GB** on disk.
- **Target Tables:** `events`, `effect_ledger`, `admin_audit_log`.
- **Zero-Downtime Cutover Runbook:**
  1. Create a new `PARTITION BY RANGE (created_at)` table (`events_part`) with monthly child partitions (`events_y2026m12`, `events_y2027m01`, ...).
  2. Dual-write via trigger or application batch during backfill, creating indexes `CONCURRENTLY` on each child partition.
  3. Verify row counts and SHA-256 audit chain continuity (`admin_audit_log`) before atomic `ALTER TABLE ... RENAME` swap in a short transaction.
  4. Retain 12 months hot on SSD; archive older partitions to compressed Parquet in S3/R2 before `DETACH PARTITION`.
