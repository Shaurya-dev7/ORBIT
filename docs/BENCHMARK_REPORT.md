# ORBIT Phase 2.7 Benchmark Report

> **Status:** Freshly measured against `target/release` binaries on local Windows host (`$0` local Mock LLM HTTP server; no external network RTT).  
> **Machine-readable outputs:** `target/benchmark_report.json` (`synchronous = full` + Python warm pool), `target/rust_benchmark_report_normal.json` (`ORBIT_SQLITE_SYNC=normal`).

---

## 1. Test Environment & Conditions

- **OS:** Windows (NTFS local filesystem, loopback `127.0.0.1`)
- **Rust Toolchain:** `rustc 1.100.1` (`--release` profile)
- **Python Runtime:** Python `3.14.5` (`uv`, `httpx`, `pydantic`)
- **Storage Engine:** SQLite `3.54.1` (`WAL` journal mode, `foreign_keys = ON`, `cache_size = -16000` (16 MiB), `temp_store = MEMORY`, 1 writer connection with `BEGIN IMMEDIATE`, 4 `query_only` reader connections)
- **Mock LLM:** Local HTTP server returning deterministic OpenAI-compatible JSON (`$0` API cost)

---

## 2. Before vs. After (Phase 2.6 Baseline -> Phase 2.7 Optimization Pass)

> Baseline numbers come from the fresh pre-optimization run recorded in `docs/PHASE1_PHASE2_VERIFICATION_REPORT.md`.

| Metric | Before (Phase 2 Baseline) | After (`synchronous = full` default) | After (`ORBIT_SQLITE_SYNC=normal`) | Improvement |
| --- | --- | --- | --- | --- |
| Gateway Overhead Delta (`p50`) | **+8.663 ms** | **+4.775 ms** | **+2.263 ms** | **-44.9%** (`full`) / **-73.9%** (`normal`) |
| Gateway Overhead Delta (`p95`) | **+14.196 ms** | **+9.077 ms** | **+6.294 ms** | **-36.1%** (`full`) / **-55.7%** (`normal`) |
| Python through `orbitd` (`live` E2E, `p50`) | **2,413.619 ms** | **57.837 ms** | — | **~41.7x faster** (warm pool) |
| Python through `orbitd` (`live` E2E, `p95`) | **2,640.013 ms** | **76.636 ms** | — | **~34.4x faster** (warm pool) |
| Python through `orbitd` (`recorded_replay`, `p50`) | **2,429.433 ms** | **36.616 ms** | — | **~66.3x faster** (warm pool) |
| Python through `orbitd` (`recorded_replay`, `p95`) | **2,429.632 ms** | **38.161 ms** | — | **~63.7x faster** (warm pool) |

**What changed:**
1. **Warm Multiplexed Worker Pools:** Persistent OS worker processes per runtime (`"python"`, `"mock"`) over full-duplex length-prefixed `ipc_v1` (overlapped Win32 named pipes / `AF_UNIX`), pre-importing `orbit_sdk`/`pydantic`/`httpx`, caching entrypoints, and reusing a pooled `httpx.Client`. Sample 0 pays the one-time cold worker spawn (`mean = 266.283 ms` across 10 samples); steady-state samples reuse warm workers with strict per-task `TaskContext` isolation and OS process blast-radius containment on crashes.
2. **Single-Transaction Gateway Settlement:** `LlmGateway::chat_completions` now batches pre-call audit events (`record_events_batch`) and settles budget usage, `usage_records`, optional `LlmResponse` checkpoint, threshold events, and `BudgetSettled` in one atomic `settle_llm_call_atomic` `BEGIN IMMEDIATE` transaction.
3. **Configurable SQLite Durability & Cache Pragmas:** 16 MiB page cache + in-memory temp store under `FULL` (zero power-loss data loss) brought `p50` gateway overhead under the `< 5 ms` target (`4.775 ms`), while opt-in `ORBIT_SQLITE_SYNC=normal` reduces `p50` gateway overhead further to `2.263 ms`.

---

## 3. Detailed Rust Kernel & Storage Benchmarks (`crates/orbit-api/examples/orbit_bench.rs`)

### A. Default Durability (`PRAGMA synchronous = FULL`)

| Benchmark | Samples | p50 | p95 | Mean | Notes |
| --- | --- | --- | --- | --- | --- |
| Direct Mock LLM HTTP baseline | 200 | **0.451 ms** | **0.935 ms** | 0.509 ms | Loopback `reqwest` -> Mock LLM |
| `orbit-gateway` mediated LLM | 200 | **5.226 ms** | **10.012 ms** | 5.936 ms | Batched pre-call + single-tx `settle_llm_call_atomic` |
| **Gateway Overhead Delta** | 200 | **+4.775 ms** | **+9.077 ms** | — | Meets `< 5 ms` median target under `FULL` |
| Inline Checkpoint Commit | 100 | **1.732 ms** | **8.716 ms** | 2.685 ms | SQLite `BEGIN IMMEDIATE` + event append |
| 32 KiB Artifact Checkpoint Commit | 50 | **3.432 ms** | **13.153 ms** | 5.461 ms | Atomic temp+`sync_all`+rename + SHA-256 + DB commit |
| OS Worker Crash Recovery (`epoch=1 -> 2`) | 5 | **90.423 ms** | **171.954 ms** | 99.552 ms | Warm crash detection -> replacement worker completion |
| Sequential Write Throughput (`writer_pool`) | 200 | — | — | **509.7 ops/sec** | Task submit + capability grants + initial events |
| Concurrent Read Throughput (`reader_pool`, 4 readers) | 1,000 | — | — | **14,351.2 ops/sec** | Concurrent `get_task` reads |

### B. Opt-In Crash-Consistent WAL Profile (`ORBIT_SQLITE_SYNC=normal`)

| Benchmark | Samples | p50 | p95 | Mean | Notes |
| --- | --- | --- | --- | --- | --- |
| Direct Mock LLM HTTP baseline | 200 | **0.334 ms** | **2.684 ms** | 0.800 ms | Loopback `reqwest` -> Mock LLM |
| `orbit-gateway` mediated LLM | 200 | **2.597 ms** | **8.978 ms** | 3.604 ms | Single-tx settlement + `synchronous = NORMAL` |
| **Gateway Overhead Delta** | 200 | **+2.263 ms** | **+6.294 ms** | — | `~3.8x` faster than Phase 2 baseline |
| Inline Checkpoint Commit | 100 | **0.689 ms** | **1.110 ms** | 0.735 ms | Fewer NTFS fsyncs per commit |
| 32 KiB Artifact Checkpoint Commit | 50 | **1.260 ms** | **7.557 ms** | 2.292 ms | Atomic artifact file + WAL commit |
| Sequential Write Throughput (`writer_pool`) | 200 | — | — | **784.5 ops/sec** | **+53.9%** write throughput vs. `FULL` |
| Concurrent Read Throughput (`reader_pool`, 4 readers) | 1,000 | — | — | **10,110.2 ops/sec** | 4 `query_only` readers |

---

## 4. Python Direct vs. ORBIT Warm-Pool End-to-End (`benchmarks/bench_python_overhead.py`)

| Workload | Samples | p50 | p95 | Mean | Notes |
| --- | --- | --- | --- | --- | --- |
| Direct Python (`httpx` -> Mock LLM) | 10 | **13.459 ms** | **23.395 ms** | 15.023 ms | Single unpooled in-process `httpx` call |
| Python through `orbitd` (`live`) | 10 | **57.837 ms** | **76.636 ms** | 266.283 ms | Sample 0 warms Python worker; 1..9 reuse warm PID + 25 ms supervisor tick |
| Python through `orbitd` (`recorded_replay`) | 5 | **36.616 ms** | **38.161 ms** | 39.008 ms | Warm worker + zero-network checkpointed LLM replay |

---

## 5. Honest Caveats & Observations

1. **Sequential Dispatch Tick Floor:** Sequential E2E tasks still include half of `SupervisorConfig.tick_interval` (`25 ms` -> ~`12.5 ms` average wait) plus HTTP polling interval in the client (`10 ms`), which explains most of the remaining `~36-57 ms` floor in `bench_python_overhead.py`.
2. **Durability Tradeoff:** `ORBIT_SQLITE_SYNC=full` remains the default to guard against power-loss WAL truncation; `ORBIT_SQLITE_SYNC=normal` is opt-in and crash-consistent across OS process crashes in WAL mode.
3. **Mock LLM Only:** Loopback mock responses remove external WAN/provider latency (typically `200-2,000 ms` in production).
