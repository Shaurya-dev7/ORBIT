# ORBIT Phase 1 + Phase 2 Master End-to-End Verification & Audit Report

> **Audit Mode:** Verification-only (zero production source or test assertion edits).  
> **Date:** 2026-12-18  
> **Overall Verdict:** **PASS WITH WARNINGS** *(All 57 Rust tests, 6 Python SDK E2E/contract tests, 240/240 dual-seed chaos scenarios, static checks, and live CLI smoke tests passed. Warnings: Docker is not installed locally so `docker compose config` was skipped; NTFS `synchronous = FULL` gateway overhead `p50 = 8.663 ms` exceeds the `< 5 ms` target; cold per-task Python process spawn `p50 = 2.41 s` motivates Phase 3 warm worker pools.)*

---

## 1. Environment & Toolchain Matrix

| Component | Verified Value |
| --- | --- |
| **OS** | `Microsoft Windows NT 10.0.26300.0` (NTFS) |
| **Rust (`rustc`)** | `rustc 1.100.1 (20ddd0171 2026-11-25)` |
| **Cargo** | `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| **`uv`** | `uv 0.11.15 (3cffe97c2 2026-05-18 x86_64-pc-windows-msvc)` |
| **Python (`sdk/python`)** | `Python 3.14.5` |
| **Bundled SQLite Crate** | `libsqlite3-sys v0.40.0` (single version across `sqlx-sqlite v0.9.1` & `sqlx-macros-core v0.9.1`) |
| **Runtime SQLite Version** | `3.54.1` (`WAL` mode, `foreign_keys = ON`, `synchronous = FULL`, `query_only = ON` on readers) |
| **Duplicate `sqlx-core` Check** | **0 duplicates** (`sqlx-core v0.9.1` only via `cargo tree -d`) |

### Architectural Boundary & Static Checks
- `crates/orbit-core/Cargo.toml`: Zero I/O, zero network, zero async runtime dependencies (`serde`, `thiserror`, `uuid`, `time` only).
- `crates/orbit-protocol/Cargo.toml`: Zero network I/O dependencies (`orbit-core`, `serde`, `serde_json`, `thiserror`, `time`, `uuid` only).
- `crates/orbit-cli/Cargo.toml`: `ratatui = "0.29"` and `crossterm = "0.28"` isolated strictly to `orbit-cli`.
- `cargo fmt --all -- --check`: **PASS** (`exit 0`)
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (`exit 0`, 0 warnings)
- `uv run --directory sdk/python ruff check .`: **PASS** (`exit 0`, `All checks passed!`)
- `cargo build --bin orbitd --bin orbit`: **PASS** (`4.50s`)
- `cargo build --release --bin orbitd --bin orbit`: **PASS** (`13.54s`)

---

## 2. Crate-by-Crate & Suite-by-Suite Test Results

### Rust Workspace (`cargo test --workspace` — **57 passed, 0 failed, 0 ignored**)

| Crate | Test Suite | Passed | Failed | Ignored | Duration |
| --- | --- | --- | --- | --- | --- |
| `orbit-core` | `budget_capability_props.rs` | 11 | 0 | 0 | 0.12s |
| `orbit-core` | `registry_checkpoint_effect_props.rs` | 7 | 0 | 0 | 0.13s |
| `orbit-core` | `task_fsm_props.rs` | 6 | 0 | 0 | 0.21s |
| `orbit-protocol` | `contract_roundtrip.rs` | 3 | 0 | 0 | 0.00s |
| `orbit-state` | `sqlite_durability.rs` | 3 | 0 | 0 | 0.23s |
| `orbit-state` | `storage_hardening.rs` | 8 | 0 | 0 | 0.90s |
| `orbit-worker` | `chaos_100.rs` (120 scenarios) | 1 | 0 | 0 | 15.52s |
| `orbit-worker` | `worker_supervision.rs` | 4 | 0 | 0 | 0.84s |
| `orbit-gateway` | `gateway_e2e.rs` | 3 | 0 | 0 | 1.10s |
| `orbit-gateway` | `replay_e2e.rs` | 3 | 0 | 0 | 0.33s |
| `orbit-gateway` | `tool_gateway_e2e.rs` | 3 | 0 | 0 | 0.65s |
| `orbit-gateway` | `observability_metrics_watchdog.rs` | 2 | 0 | 0 | 0.30s |
| `orbit-api` | `http_e2e.rs` | 1 | 0 | 0 | 0.37s |
| `orbit-api` | `observability_e2e.rs` | 1 | 0 | 0 | 0.25s |
| `orbit-cli` | `cli_e2e.rs` (`status`, `agents`, `tasks`, `trace`, `approve`, `kill`, `top --once`) | 1 | 0 | 0 | 3.31s |
| **Total Rust** | **15 integration/prop suites** | **57** | **0** | **0** | — |

### Python SDK (`uv run --directory sdk/python pytest -v --durations=0` — **6 passed in 31.72s**)

| Test File | Test Name | Status | Duration |
| --- | --- | --- | --- |
| `tests/test_contract_fixtures.py` | `test_golden_v1_fixtures_roundtrip` | PASSED | 0.06s |
| `tests/test_e2e_python_kernel.py` | `test_real_orbitd_python_worker_crash_recovery_e2e` | PASSED | 2.85s |
| `tests/test_e2e_python_kernel.py` | `test_python_zero_cost_recorded_llm_crash_recovery_e2e` | PASSED | 3.80s |
| `tests/test_observability_e2e.py` | `test_python_metrics_workers_and_cli` | PASSED | 2.76s |
| `tests/test_replay_e2e.py` | `test_python_recorded_replay_hybrid_fork_and_cli` | PASSED | 12.21s |
| `tests/test_tool_gateway_e2e.py` | `test_python_tool_gateway_paging_cli_and_zero_network_replay` | PASSED | 8.71s |

---

## 3. Six Kernel Invariants Audit (`INV-01` – `INV-06`)

| Invariant | Verified Behavior | Backing Passing Test Proof(s) |
| --- | --- | --- |
| **INV-01: Durable-First** | State transitions, checkpoints, `in_flight` effects, and causal events commit atomically in `BEGIN IMMEDIATE` SQLite WAL transactions before ack; survive daemon restart. | `sqlite_durability.rs`, `storage_hardening.rs`, `chaos_100.rs` (`daemon_restart_mid_flight`) |
| **INV-02: Fencing (`attempt_epoch`)** | `Queued -> Running` increments `attempt_epoch`; stale writes (`epoch < current_epoch`) rejected with `STALE_EPOCH` + `ZombieEpochRejected` audit event. | `task_fsm_props.rs`, `worker_supervision.rs`, `chaos_100.rs` (`zombie_epoch_fencing`) |
| **INV-03: Mandatory Syscall Boundary** | LLM and tool/MCP calls pass through `/v1/llm/chat/completions` and `/v1/tools/invoke`; workers receive scrubbed envs with zero raw API keys. | `worker_supervision.rs` (`worker_env_scrubs_raw_provider_api_keys`), `gateway_e2e.rs`, `tool_gateway_e2e.rs`, `test_e2e_python_kernel.py` |
| **INV-04: Atomic Zero-Overshoot Budgets** | Nested `Fleet -> Workflow -> Task` `NanoUsd` pre-reservation mutates zero tiers on failure; 20 concurrent calls vs. 5-call cap yields 0.00 overshoot. | `budget_capability_props.rs`, `gateway_e2e.rs` (`atomic_zero_overshoot_budget_race_20_concurrent`) |
| **INV-05: No Blind Retry on `OUTCOME_UNKNOWN`** | Mid-effect crash/timeout marks effect `outcome_unknown` and pauses task (`PAUSED`); direct retry returns `BLIND_RETRY_FORBIDDEN` until `resolve_effect` / `orbit approve`. | `registry_checkpoint_effect_props.rs`, `sqlite_durability.rs`, `worker_supervision.rs`, `tool_gateway_e2e.rs`, `chaos_100.rs` |
| **INV-06: Capability Attenuation** | Default-deny; `child_caps ⊆ parent_caps` and `child_expires_at <= parent_expires_at`; escalation and traversal paths rejected. | `budget_capability_props.rs`, `registry_checkpoint_effect_props.rs`, `tool_gateway_e2e.rs` |

---

## 4. Security & Defense-in-Depth Matrix

| Control | Status | Verification Evidence |
| --- | --- | --- |
| Worker Env Secret Scrubbing | **PASS** | `OPENAI_API_KEY` scrubbed from spawned Rust/Python workers (`worker_supervision.rs`, `test_e2e_python_kernel.py`) |
| `SecretVault` Injection & Redaction | **PASS** | Outbound bearer injected upstream and redacted from response/error bodies (`gateway_e2e.rs`) |
| Out-of-Band Capability Denial & Live Revocation | **PASS** | Unauthorized model/tool calls rejected `403 CAPABILITY_DENIED`; mid-run revocation takes effect immediately (`gateway_e2e.rs`, `tool_gateway_e2e.rs`) |
| MCP Rug-Pull Cryptographic Pinning & Quarantine | **PASS** | 1-char MCP tool description drift triggers `TOOL_DEFINITION_DRIFT`, quarantines tool (`TOOL_QUARANTINED`), resumes only after `approve-pin` (`tool_gateway_e2e.rs`) |
| Persisted Dynamic Taint Blocking (IFC) | **PASS** | `UntrustedExternal` read taints task across DB close/reopen; subsequent `Mutating` egress blocked with `TAINT_POLICY_BLOCKED` (`tool_gateway_e2e.rs`) |
| Confined Filesystem Traversal Defense | **PASS** | `../../etc/passwd` rejected out-of-band before touching disk (`tool_gateway_e2e.rs`, `budget_capability_props.rs`) |
| Progress-Aware Velocity Watchdog | **PASS** | Oscillating rephrased loops trip `VELOCITY_WATCHDOG_TRIPPED` and pause task; `Step` checkpoint resets stall counter (`observability_metrics_watchdog.rs`) |
| OTel GenAI Span Privacy (`capture_content = false`) | **PASS** | `orbit.llm.chat` & `orbit.tool.execute` share W3C `trace_id` with `gen_ai.*` attrs; raw prompt/response omitted (`observability_e2e.rs`) |

---

## 5. Dual-Seed Chaos, Recovery & Replay Matrix

### Dual-Seed Chaos Verification (**240 / 240** scenarios passed across 2 independent seeds)

| Category | Seed `194072916309180417` | Seed `98765432101234567` |
| --- | --- | --- |
| `worker_process_crashes` | 20 / 20 | 20 / 20 |
| `zombie_epoch_fencing` | 20 / 20 | 20 / 20 |
| `mid_effect_outcome_unknown` | 20 / 20 | 20 / 20 |
| `ipc_disconnect_and_heartbeat_timeout` | 20 / 20 | 20 / 20 |
| `daemon_restart_mid_flight` | 20 / 20 | 20 / 20 |
| `corrupt_or_incompatible_checkpoints` | 20 / 20 | 20 / 20 |
| **Total** | **120 / 120** (`15.52s`) | **120 / 120** (`14.24s`) |

- **Zero-Network `recorded_replay` & `hybrid_fork`:** Verified in `replay_e2e.rs`, `tool_gateway_e2e.rs`, `test_replay_e2e.py`, and `test_tool_gateway_e2e.py` (0 outbound calls on replay; `REPLAY_RECORDING_MISSING` and `REPLAY_DIVERGENCE` fail closed; `hybrid_fork` replays prefix and runs downstream steps live).

---

## 6. Live CLI Smoke Test Summary (`target/release/orbitd` + `orbit`)

All live CLI commands executed cleanly (`exit 0`) against a fresh `orbitd` instance + temp SQLite WAL directory:
- `orbit status` / `orbit status --json`: `status="ok"`, `sqlite_version="3.54.1"`, `wal_enabled=true`, `storage.status="healthy"`.
- `orbit agents list`, `orbit tasks list`, `orbit workers list`, `orbit tools list`: all returned `exit 0`.
- Real Python 2-step crash-recovery task (`epoch=1` crash -> `epoch=2` completion):
  - `orbit trace`: showed 9 causal events (`seq #2..#10`), `fetch_data` (`epoch=1`) + `summarize` (`epoch=2`) checkpoints, `state=COMPLETED`.
  - `orbit replay <task_id> --mode recorded --wait --json`: returned `state="completed"`, `executed_steps_this_attempt=[]`, identical `data` and `summary`.
  - `orbit metrics` / `orbit metrics --json`: `tasks_total=2`, `tasks_completed=2`, `task_success_rate=1.0`, `mean_queue_wait_ms=23.5`.
  - `orbit top --once` / `orbit top --once --json`: rendered single-shot snapshot (`Workers: 4 | Recent tasks: 2`).
- **Daemon Restart Durability:** Stopped `orbitd`, restarted against the same temp data directory on a new port, and verified `orbit --json status` returned `status="ok"`, `storage.integrity_ok=true`, and preserved registered agent state.

---

## 7. Fresh Release Benchmarks (`target/benchmark_report.json`)

| Metric | Fresh Measured Value | `docs/BENCHMARK_REPORT.md` Baseline | Notes |
| --- | --- | --- | --- |
| Direct Mock LLM (Rust, 200 calls) | `p50 = 0.344 ms`, `p95 = 0.607 ms` | `p50 = 0.354 ms`, `p95 = 1.469 ms` | Consistent |
| Gateway-Mediated LLM (Rust, 200 calls) | `p50 = 9.007 ms`, `p95 = 14.803 ms` | `p50 = 6.780 ms`, `p95 = 10.579 ms` | NTFS `synchronous = FULL` variance |
| **Gateway Overhead Delta** | **`p50 = +8.663 ms`**, `p95 = +14.196 ms` | `p50 = +6.426 ms`, `p95 = +9.110 ms` | Exceeds `< 5 ms` target due to synchronous WAL fsyncs |
| SQLite Write Throughput (`writer_pool`) | **361.5 ops/sec** | 600.6 ops/sec | NTFS `synchronous = FULL` fsync bound |
| SQLite Read Throughput (4 readers) | **6,367.2 ops/sec** | 12,999.1 ops/sec | Loopback/OS scheduling variance |
| Inline Checkpoint Commit (100 samples) | `p50 = 2.175 ms`, `p95 = 3.655 ms` | `p50 = 1.323 ms`, `p95 = 2.048 ms` | Consistent within ~1–2 ms |
| 32 KiB Artifact Checkpoint (50 samples) | `p50 = 4.775 ms`, `p95 = 7.546 ms` | `p50 = 1.959 ms`, `p95 = 2.838 ms` | `sync_all` + SHA-256 + DB commit |
| OS Worker Crash Recovery (`epoch=1->2`, 5 samples) | `p50 = 186.371 ms`, `p95 = 448.976 ms` | `p50 = 105.493 ms`, `p95 = 231.357 ms` | Sub-second recovery |
| Direct Python (`httpx`, 10 samples) | `p50 = 5.482 ms`, `p95 = 6.558 ms` | `p50 = 4.403 ms`, `p95 = 6.792 ms` | Consistent |
| Python through ORBIT (`live`, 10 samples) | `p50 = 2,413.619 ms`, `p95 = 2,640.013 ms` | `p50 = 1,679.978 ms`, `p95 = 1,746.694 ms` | Dominated by cold Python process spawn (`orbitd` RSS `0.7 MB`) |
| Python through ORBIT (`recorded_replay`, 5 samples) | `p50 = 2,429.433 ms`, `p95 = 2,429.632 ms` | `p50 = 1,521.285 ms`, `p95 = 1,671.051 ms` | Cold Python process spawn per replay task |

*Note on Report Consistency:* `docs/BENCHMARK_REPORT.md` reflects the initial Step 2.6 run, while `target/benchmark_report.json` now holds this fresh run's numbers (showing higher NTFS `sync_all` / Python cold-spawn latency). All methodology and caveats remain accurate.

---

## 8. Honest Gaps & Phase 3 Readiness Checklist

1. **Cold Per-Task Python Process Spawn (`~2.41 s`):** Spawning a fresh Python interpreter + importing Pydantic/httpx per task dominates Python E2E latency. **Phase 3.1 Action:** Introduce warm, pre-imported worker pools with clean task-context reset and epoch fencing.
2. **Gateway Overhead Under `PRAGMA synchronous = FULL` (`8.66 ms` p50 vs. `< 5 ms` target):** Synchronous WAL fsyncs per audit event/usage row on Windows NTFS add ~6–9 ms. **Phase 3 Action:** Evaluate configurable `synchronous = NORMAL` or batched/pipelined audit event commits while keeping `FULL` for state/effect transitions.
3. **Docker Packaging Unvalidated Locally:** `docker` is not installed on this Windows host, so `deploy/Dockerfile` and `deploy/docker-compose.yml` were not validated with `docker compose config` or `docker build`. **Action:** Validate in Linux CI or a Docker-enabled host.
4. **Live OTLP Collector & External Provider Smoke:** OTel export is proven via `InMemorySpanExporter` (`observability_e2e.rs`); live Jaeger/OTLP collector + real provider API smoke remains an environment-gated manual check.
5. **Interactive `orbit top` TTY Loop:** `orbit top --once` and `--once --json` are CI-tested; interactive raw-mode TTY key handling (`q` / `Ctrl+C`) requires an interactive terminal.
