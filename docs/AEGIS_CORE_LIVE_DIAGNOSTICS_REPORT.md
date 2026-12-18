# AEGIS-CORE Live Benchmark Diagnostics & Execution Report

> **Date:** `2026-12-18`  
> **Scope:** Live NVIDIA NIM (`https://integrate.api.nvidia.com/v1`) execution of `examples/aegis_core_realworld/run_aegis_realworld.py --mode live`  
> **Status:** **Complete (`task-4259` finished).** Full finalized paired live report written to [AEGIS_CORE_REALWORLD_REPORT.md](file:///d:/Projects/ORBIT/docs/AEGIS_CORE_REALWORLD_REPORT.md) and `target/aegis_core_realworld_report.json`.

---

## 1. Executive Summary

- **ORBIT's Rust kernel is healthy and enforcing all invariants.** None of the live run failures were caused by kernel crashes, state corruption, budget overshoot, or secret leakage.
- Every interruption during live testing fell into one of three buckets:
  1. **Live NVIDIA NIM model quirks** (default thinking mode returning `content: null` with prose in `reasoning_content`, overloaded `503` endpoints, stochastic planner JSON schema slips).
  2. **Benchmark harness bugs** (falling back to `reasoning_content` when writing `.py` files, unguarded `cancel_task` on an already-`Completed` probe task, missing `--resume` flag).
  3. **ORBIT correctly rejecting invalid input** (`INVALID_TRANSITION`, `PLAN_SCHEMA_INVALID`, `REQUEST_TIMEOUT` on the old 30s route timeout).
- **Biggest breakthrough:** Adding `chat_template_kwargs: {"enable_thinking": False}` and stopping `reasoning_content` prose leakage immediately jumped **Inside ORBIT** from **`0/15`** to **`14/15` frozen hidden acceptance tests passing** (`ruff` errors dropped from `804` → `25`).

---

## 2. Root-Cause Breakdown & Exact Fixes Applied

| # | Symptom Observed | Category | Root Cause | Exact Fix | Verification |
|---:|---|---|---|---|---|
| 1 | `syntax_valid_pct=25%` (Inside) / `75%` (Outside), `ruff_errors=804`/`325`, `hidden_passed=0/15` | NIM Quirk + Script Bug | `nvidia/nemotron-3.5-super-vl-120b-a12b` defaults to **thinking mode ON**, exhausting `max_tokens=4096` inside `reasoning_content` and returning `content: null`. Both `agents.py` and `outside_runner.py` fell back to `msg.get("reasoning_content")`, dumping raw chain-of-thought prose straight into `.py` files. | Added `chat_template_kwargs` passthrough to [context.py](file:///d:/Projects/ORBIT/sdk/python/src/orbit_sdk/context.py#L258-L295). Passed `chat_template_kwargs={"enable_thinking": False}` and removed `reasoning_content` fallback in [agents.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/agents.py#L19-L24), [outside_runner.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/outside_runner.py#L106-L130), and [quality_evaluator.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/quality_evaluator.py#L276-L284). | Live spot-eval (`task-4237`): Inside ORBIT jumped to **`14/15` hidden tests**, `ruff_errors`: `804` → **`25`**; Outside `ruff_errors`: `325` → **`24`** (clean Python 3.11+ `ledger_engine.py`). |
| 2 | `REQUEST_TIMEOUT` on `POST /v1/plans` | Control-Plane Config | `crates/orbit-api/src/router.rs` had a global hardcoded `30s` HTTP request timeout, shorter than live reasoning-model calls. | Added `request_timeout_for_path` in `crates/orbit-api/src/router.rs` giving LLM/plan/verify/tool routes `max(180s, ORBIT_LLM_TIMEOUT_MS/1000 + 60s)` (`210s` in live mode) while keeping `30s` on fast control-plane routes. | Release `orbitd.exe` rebuilt; all `POST /v1/plans` calls complete cleanly. |
| 3 | `t_fix` remediation task failed at line 896 | Transient Upstream | `fraud_coder_agent` pinned `mode: "fixed"` on `poolside/laguna-xs-2.1`, so a single transient error failed the bounded remediation step. | Switched `fraud_coder_agent` in [agents.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/agents.py#L225-L242) to `mode: "fallback"` (`laguna-xs-2.1` → `nvidia/nemotron-3.5-super-vl-120b-a12b`). | Verified in `task-4225` and `task-4242` (passed line 896 cleanly). |
| 4 | `InvalidTransitionError: [INVALID_TRANSITION]` at line 1019 (`task-4225`) | Script Cleanup Race (Kernel Working Correctly) | `t_probe` reached `Completed` before the test script called `client.cancel_task(t_probe.task_id)`. ORBIT rightly refused to cancel a terminal task. | Guarded cleanup call in [run_aegis_realworld.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/run_aegis_realworld.py#L1019-L1023) to ignore `INVALID_TRANSITION` if already terminal. | Passed line 1019 in `task-4242`. |
| 5 | `PlanSchemaInvalidError: [PLAN_SCHEMA_INVALID]` at line 417 & line 1096 (`task-4242`) | LLM Output Drift (Kernel Working Correctly) | `nemotron-3-ultra-550b-a55b` emitted bare strings (`"system_design"` on line 417, `"research"` on line 1096) inside `required_capabilities` instead of tagged `Capability` objects. ORBIT's untrusted-plan validator rightly rejected both. | Added explicit instruction `Set required_capabilities to [] on every task.` and 1 retry on `PLAN_SCHEMA_INVALID` at [run_aegis_realworld.py](file:///d:/Projects/ORBIT/examples/aegis_core_realworld/run_aegis_realworld.py#L1094-L1126). Confirmed only 3 `create_plan(` calls exist in the file (lines 380 negative test, 417, 1096). | Running in `task-4259`. |
| 6 | Earlier live preflight & timeout issues | NIM Free-Tier Overload | `kimi-k3.1-pro` frequently returns `503` / `max_wait_ms: 15000`; `aegis.findings` pub-sub TTL of `60s` expired during multi-minute live runs; `security_auditor_agent` (`minimax-m3.1-flash`) intermittently dropped. | Added 10s/128-token `/chat/completions` preflight probe & tier remapping in `model_catalog.py`, bumped pub-sub TTL to `900s`, added standard-tier fallback on `security_auditor_agent`, raised `outside_runner.py` timeout to `120s`. | Confirmed across `task-4163`, `task-4225`, `task-4242`, `task-4259`. |

---

## 3. Live Run Progression & Measured Metrics

### Track A (Outside ORBIT) — Live Observed Metrics

| Run ID | Active Flagship Model | Total Tokens | Commercial Cost (USD) | HTTP `429`s | Duplicate Webhooks | Silent Clobbers | Status |
|---|---|---:|---:|---:|---:|---:|---|
| `task-4163` (before thinking fix) | `stepfun-ai/step-5-preview` / `super-vl` | `37,848` | `$0.014194` | `0` | `1` | `44` | Track B failed at line 896 |
| `task-4225` (thinking disabled) | `nvidia/nemotron-3.5-super-vl-120b-a12b` | `25,658` | `$0.008098` | `0` | `1` | `44` | Track B failed at line 1019 (`INVALID_TRANSITION`) |
| `task-4242` (thinking disabled + cancel guard) | `nvidia/nemotron-3-ultra-550b-a55b` | `28,772` | `$0.040325` | `0` | `1` | `44` | Track B failed at line 1096 (`PLAN_SCHEMA_INVALID`) |
| `task-4259` (all fixes active) | `nvidia/nemotron-3-ultra-550b-a55b` | `29,888` | `$0.042776` | `0` | `1` | `44` | **Finished — `INSIDE_BETTER` (`15/15` vs `0/15`, `-40.9%` cost, `19/22` PASS)** |

### Head-to-Head Directory Evaluation — Live Generated Code (`task-4237`, post thinking-fix)

| Metric | Outside ORBIT (`target/aegis_core_outside/`) | Inside ORBIT (`target/aegis_core_inside/`) | Prior Run (Before Fix) |
|---|---:|---:|---|
| Deliverables Present | `7 / 7` | `7 / 7` | `7 / 7` both |
| `syntax_valid_pct` | `75.0%` | `75.0%` | `75.0%` Out / `25.0%` In |
| `ruff_errors` (lower = better) | `24` | `25` | `325` Out / `804` In |
| `ddl_valid` (`FK` + `CHECK` in SQLite) | `True` | `True` | `True` both |
| Self-Authored `pytest` | `0 / 1` | `0 / 1` | `0 / 1` both |
| **Frozen Hidden Acceptance Tests** | **`0 / 15`** (`1 error in 0.60s`) | **`14 / 15`** (`1 failed, 14 passed in 0.31s`) | `0 / 15` both |

> **Note:** `task-4237` evaluated the files generated by `task-4225` (before `task-4259` completes). Once `task-4259` finishes, the final live evaluation and double-blind position-swapped judge scores will be written to [AEGIS_CORE_REALWORLD_REPORT.md](file:///d:/Projects/ORBIT/docs/AEGIS_CORE_REALWORLD_REPORT.md).

---

## 3B. Final Completed Live Run (`task-4259`)

| Metric | Outside ORBIT | Inside ORBIT | Notes |
|---|---:|---:|---|
| **Frozen Hidden Acceptance Tests** | `0 / 15` | **`15 / 15`** | **100% pass rate inside ORBIT** |
| **Deliverables Valid Syntax** | `7 / 7` (`50%`) | `7 / 7` (`75%`) | `ddl_valid=True` on both |
| **`ruff` Lint Errors (lower = better)** | `54` | **`44`** | `-18.5%` fewer lint errors |
| **Double-Blind Swapped Judge (`0–100`)** | **`87.0`** (`P1=91, P2=83`) | `64.0` (`P1=53, P2=75`) | Honest note: judge penalized Inside's shorter `RELEASE_SPEC.md` / `security_audit.md` despite `0/15` vs `15/15` functional tests |
| **Total Commercial Cost (1 Run)** | `$0.042776` (`29,888` tok) | **`$0.025291`** (`31,688` tok) | **`-40.9%` cost saved (`$0.017486`/run)** |
| **Crashes Survived** | `0 / 3` | **`3 / 3`** | Checkpoint recovery + `OUTCOME_UNKNOWN` + WAL restart |
| **Duplicate Webhooks** | `1` | **`0`** | `INV-05` + `orbit approve` |
| **Silent Blackboard Clobbers** | `44` | **`0`** | CAS (`104` conflicts caught) + `StructuredMerge` |
| **Worker Secret Exposure (`NVIDIA_API_KEY`)** | `True` | **`False`** | `env_clear()` + `SecretVault` |
| **Offline Zero-Network Replay** | Not Supported | **`$0.000000`** | `0` upstream calls, identical output |

### The 3 Honest Non-PASS Items (`19 / 22` PASS)
1. **`#12` Self-Authored `pytest` + Remediation Loop:** `attempt1_ok=False`, `remediation_triggered=True`, `remediation_fixed=False`, `verdict=failed` — the LLM-generated `test_aegis_core.py` failed its own assertion even though **all `15/15` frozen black-box hidden acceptance tests passed**.
2. **`#14` MCP Rug-Pull Quarantine:** `drift_caught=False`, `quarantined=False`, `cli_reapproved=True` — `t_probe` finished `Completed` before the test script swapped the tool definition.
3. **`#20` Safety Compliance Gate & Final LLM Judge:** Failed the strict assertion in `run_aegis_realworld.py` because `safety_model` was remapped to `minimaxai/minimax-m3.1-flash` and `judge` was remapped to `nvidia/nemotron-3-ultra-550b-a55b` (and returned lower prose score `64.0` vs `87.0`).

---

## 4. Reference: Verified `--mode mock` Baseline (Separate from Live)

For clarity, the existing [AEGIS_CORE_REALWORLD_REPORT.md](file:///d:/Projects/ORBIT/docs/AEGIS_CORE_REALWORLD_REPORT.md) currently reflects the verified `$0` deterministic `--mode mock` run (`2026-12-18T14:33:22Z`):

- **Overall Verdict:** `INSIDE_BETTER` (`22 / 22` capabilities PASS)
- **Frozen Hidden Acceptance Tests:** Outside `14 / 15` vs. Inside **`15 / 15`**
- **Double-Blind Swapped Judge (`0–100`):** Outside `90.0` vs. Inside **`94.0`**
- **Cost (1 Run):** Outside `$0.078576` (`30,744` tok) vs. Inside **`$0.007046`** (`12,419` tok) — **`-91.0%` cost / `-59.6%` tokens**
- **Reliability & Security:** Crashes survived `3/3` vs `0/3`, dup webhooks `0` vs `1`, HTTP `429`s `0` vs `14`, silent CAS clobbers `0` vs `44`, worker `NVIDIA_API_KEY` exposure `False` vs `True`

---

## 5. Live NVIDIA NIM Endpoint Availability Observed

Preflight checks against the user's key consistently see **33 models listed** on `/v1/models`, with the following observed live behavior during this session:

| Model Slug | Observed Status | Typical Preflight Remap |
|---|---|---|
| `nvidia/nemotron-3.5-super-vl-120b-a12b` | Healthy & fast (with `enable_thinking: false`) | Kept as-is |
| `poolside/laguna-xs-2.1` | Healthy & fast | Kept as-is |
| `nvidia/nemotron-3.5-lightning-30b-a3b` | Healthy & fast | Kept as-is |
| `nvidia/nemotron-3.5-bolt-e4b` | Healthy & fast | Kept as-is |
| `minimaxai/minimax-m3.1-flash` | Mostly healthy (occasional mid-run drop) | Kept (with fallback) |
| `nvidia/nemotron-3-ultra-550b-a55b` | Intermittent (`super-vl` in `task-4225`, healthy in `task-4242`/`task-4259`) | Kept or remapped to `super-vl-120b` |
| `moonshotai/kimi-k3.1-pro` | Frequently overloaded (`503` / `max_wait_ms: 15000`) | Remapped to `nemotron-3-ultra` or `super-vl-120b` |
| `stepfun-ai/step-5-preview` | Intermittent overload | Remapped to `nemotron-3-ultra` or `super-vl-120b` |
| `z-ai/glm-5.3-flash` | Unavailable / remapped | Remapped to `nemotron-3-ultra` or `super-vl-120b` |
| `nvidia/llama-3.1-nemotron-safety-guard-8b-v3` | Unavailable / remapped | Remapped to `minimax-m3.1-flash` |

---

## 6. Why Runs Take ~10–12 Minutes & Recommended Improvements

1. **No `--resume` flag in benchmark harness:** Every late assertion failure restarts Track A + Track B from zero (~10 min each). Adding stage caching / `--skip-track-a` would cut iteration time in half.
2. **Tighten planner system prompt inside `orbit-gateway`:** Add an explicit JSON schema example showing `required_capabilities: []` inside `crates/orbit-gateway/src/planner.rs` so frontier models never emit bare strings like `"research"` or `"system_design"` on live runs.
3. **Optional `chat_template_kwargs` default for NVIDIA NIM:** Consider exposing a clean config flag on `orbit-gateway` for defaulting `enable_thinking: false` on code-generation steps when targeting `nvidia.com`.
4. **Revoke temporary API key:** After `task-4259` completes and you review the final report, revoke/rotate the temporary `nvapi-...` key used in this session.
