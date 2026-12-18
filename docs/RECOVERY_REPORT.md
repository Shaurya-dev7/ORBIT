# ORBIT Phase 2 Recovery & Durability Report

> **Scope:** SQLite `3.54.1` WAL storage hardening, startup crash reconciliation, 120-scenario seeded chaos harness, and zero-network recorded replay.

---

## 1. Storage Hardening (`crates/orbit-state`)

- **SQLite Version Pin:** Bundled `libsqlite3-sys 0.40.0` (`SQLite 3.54.1`), enforcing `MIN_SQLITE_VERSION = (3, 54, 0)` on boot (`StateError::UnsupportedSqliteVersion` if violated).
- **Reader / Writer Split:**
  - `writer_pool`: `max_connections(1)`, `WAL`, `foreign_keys = ON`, `synchronous = FULL`, `busy_timeout = 5000ms`, explicit `BEGIN IMMEDIATE` write transactions.
  - `reader_pool`: `max_connections(4)`, `read_only(true)`, `PRAGMA query_only = ON`.
- **Startup Crash Reconciliation (`reconcile_on_startup`):**
  1. Transitions any `in_flight` side effects to `outcome_unknown` and pauses their owning tasks (`PAUSED`) to prevent blind retries.
  2. Transitions remaining `running` tasks to `recovering`.
  3. Releases orphaned `budget_reservations` for non-running tasks.
  4. Marks previously active `workers` as `offline`.
- **Artifact Store Hardening:** Atomic temp-file + `sync_all` + rename writes, startup cleanup of orphaned `*.tmp` files, and read-time SHA-256 verification.

---

## 2. 120-Scenario Seeded Chaos Harness (`crates/orbit-worker/tests/chaos_100.rs`)

Executed deterministically (`120 / 120` scenarios passed):

| Failure Category | Scenarios | Passed | Verified Invariant |
| --- | --- | --- | --- |
| Worker crashes (`SIGKILL` / abrupt exit, multi-epoch `1->2->3`) | 20 | **20** | Checkpoints survive; completed steps are not re-executed |
| Stale / zombie worker fencing (`epoch < current_epoch`) | 20 | **20** | 100% rejected with `STALE_EPOCH` + `ZombieEpochRejected` audit event |
| Mid-effect crashes (`OUTCOME_UNKNOWN`) | 20 | **20** | Task transitions to `PAUSED`; blind retry blocked (`BLIND_RETRY_FORBIDDEN`) |
| IPC disconnects & heartbeat timeouts | 20 | **20** | Supervisor cleans up lease and triggers `Recovering` |
| Daemon restart mid-flight (`reconcile_on_startup`) | 20 | **20** | Committed state preserved; orphaned reservations released |
| Corrupt / incompatible checkpoints | 20 | **20** | Fail-closed (`CHECKPOINT_CORRUPT` / `CHECKPOINT_INCOMPATIBLE`) |
| **Total** | **120** | **120** | **100% pass rate** |

---

## 3. Zero-Network Recorded Replay & Hybrid Fork

- **Recorded Replay (`ExecutionMode::RecordedReplay`):** Verified in `crates/orbit-gateway/tests/replay_e2e.rs` and `sdk/python/tests/test_replay_e2e.py` — replays recorded LLM and tool checkpoints with **0 outbound network calls**, failing closed on missing recordings (`REPLAY_RECORDING_MISSING`) or prompt/input divergence (`REPLAY_DIVERGENCE`).
- **Hybrid Fork (`ExecutionMode::HybridFork`):** Replays prefix checkpoints up through `fork_after_step` at `$0` cost, then executes downstream steps live against configured upstream providers/tools.
