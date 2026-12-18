# ORBIT Phase 4 Multi-Model Efficiency & Quality Parity Report

> **Generated:** `2026-12-18 08:57:21 UTC`  
> **Source Artifact:** `target/phase4_efficiency_benchmark.json`  
> **Command:** `cargo run --release -p orbit-api --example orbit_phase4_bench`  
> **Test Environment:** Windows 11, release binaries (`orbitd`, `orbit_mock_worker`), `$0` local Mock Multi-Model Server (3 pricing/latency tiers + controlled `503` fault injection).

---

## 1. Executive Before-vs-After Comparison (10 Workflows per Mode)

| Metric | Baseline (Single Premium Model) | ORBIT Phase 4 Optimized | Delta / Outcome |
|---|---:|---:|---:|
| **Workflows Completed** | 10 / 10 (`100.0%`) | 10 / 10 (`100.0%`) | **100% parity** |
| **Verification Pass Rate** | 10 / 10 (`100.0%`) | 10 / 10 (`100.0%`) | **100% parity** |
| **Measured Input Tokens** | 48,610 | 4,510 | **-90.7%** |
| **Measured Output Tokens** | 1,320 | 1,536 | +216 (plan + judge overhead) |
| **Measured Total Tokens** | 49,930 | 6,046 | **-87.9%** (`87.89%` reduction) |
| **Measured Cost (nano-USD)** | 55,130,000 (`$0.055130`) | 21,421,200 (`$0.021421`) | **-61.1%** (`61.14%` reduction) |
| **Cache-Avoided Cost (nano-USD)** | 0 | 100,800 | 9 exact-key cache hits |
| **Context Omitted (Raw History)** | 0 B (18 KiB sent inline/call) | 185,110 B offloaded | `0 B` inline bloat |
| **Workflow Latency `p50` / `p95`** | `709.60 ms` / `736.05 ms` | `823.83 ms` / `841.90 ms` | `+114.24 ms` (includes 3-node DAG + planning + context build) |
| **Model Fallbacks (`503` -> Backup)** | 0 | 3 / 3 injected `503`s | **100% failover**, `0` silent downgrades |
| **Budget Overshoot / Upstream `429`s** | `0` / `0` | `0` / `0` | **Zero overshoot** |

> **Honest Latency Note:** Mode B's `p50` (`823.83 ms`) is `114.24 ms` higher than Mode A (`709.60 ms`) because Mode B executes an extra `PlanningEngine` LLM call, schedules and runs a 3-node DAG (`research -> implement -> review`), builds and persists a SHA-256 `ContextBundle` on SQLite, and executes a `VerificationEngine` run. In real external-API workloads with multi-second LLM latencies, routing cheap steps to `economy-fast` and stripping 18+ KiB transcripts dominates wall-clock latency as well as cost.

---

## 2. Simulated 4-Model Pricing & Latency Catalog

| Model ID | Tier | Input (nUSD/tok) | Output (nUSD/tok) | Simulated Delay | Capabilities |
|---|---|---:|---:|---:|---|
| `economy-fast` | `Economy` | 100 | 200 | 4 ms | `FastCheap`, `StructuredOutput` |
| `standard-coder` | `Standard` | 500 | 1,500 | 10 ms | `Coding`, `ToolCalling`, `StructuredOutput` |
| `standard-backup` | `Standard` | 500 | 1,500 | 10 ms | `Coding`, `ToolCalling`, `StructuredOutput` |
| `premium-reasoner` | `Premium` | 3,000 | 9,000 | 25 ms | `Reasoning`, `Coding`, `ToolCalling`, `StructuredOutput`, `LongContext` |

---

## 3. All 7 Phase 4 Subsystems Verified

1. **Model Registry & Policy Router (`orbit-core::routing`, `orbit-gateway`):**
   - `Automatic` (`LowestCost` -> `economy-fast`), `Fixed` (`premium-reasoner` for planning & judging), and `Fallback` (`standard-coder` -> `standard-backup` on `503` with `allow_tier_downgrade = false`).
   - `3 / 3` injected `503`s failed over cleanly with `0` silent quality downgrades.
2. **Safe Exact-Key Response Cache (`0009_phase4_models_cache.sql`):**
   - `9 / 10` deterministic `temperature = 0.0` classification calls served from SQLite cache (`$0` upstream cost, `100,800` nano-USD avoided).
3. **Tiered Budget Pressure Controls (`70%` / `85%` / `100%`):**
   - Verified `budget_pressure_restrict_premium = true` restricts `Premium` models while preserving required capabilities (`budget_tier_restrictions_total = 1`).
4. **Planning Engine & Untrusted Plan Validator (`orbit-core::planning`, `PlanningEngine`):**
   - `10 / 10` multi-node DAG plans validated and executed cleanly; `2` adversarial/policy-violating requests rejected before task admission (`0` tasks leaked).
5. **Bounded Replanning (`validate_replan_eligibility`):**
   - Covered in `planning_props`, `planning_engine_e2e`, and `context_and_verification_e2e` (respecting `max_replans` and `INV-05` `BLIND_RETRY_FORBIDDEN` on `OUTCOME_UNKNOWN`).
6. **Cross-Model Context Builder (`orbit-core::context_builder`, `ContextBuilderService`):**
   - Stripped raw conversation transcripts and offloaded `185,110` bytes across 10 workflows into `orbit://artifact/<sha256>` handles, while monotonically propagating `TaintState`.
7. **Verification Engine (`orbit-core::verification`, `VerificationEngine`):**
   - Executed `JsonSchema` + `RequiredKeywords` + gateway-mediated `LlmJudge` checks on all 20 workflows (`10/10` Baseline, `10/10` Optimized).

---

## 4. Methodology & Honest Caveats
- **Mock Server Determinism:** The local Mock Multi-Model Server uses deterministic synthetic responses and fixed simulated delays (`4 ms` / `10 ms` / `25 ms`) so results are 100% repeatable at `$0` API cost. Real external LLM providers exhibit variable latency, non-deterministic output quality across tiers, and differing prompt-caching discounts.
- **Quality Parity:** Both modes achieved `100.0%` task completion and `100.0%` `VerificationEngine` pass rate under the configured deterministic + `LlmJudge` rubric; real-world model tier routing should always be validated against task-specific evals.
