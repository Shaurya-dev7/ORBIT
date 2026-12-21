# ORBIT Production Gauntlet Audit Report

- **Generated:** `2026-12-19T23:56:05.211554+00:00`
- **Mode:** `live` | **Scale:** `standard`
- **Final Rating:** **`96.0 / 100.0`** (Grade **`A`**) — Verdict: **`PRODUCTION_READY`**
- **Checks Passed:** **`41 / 42`**
- **Frozen Acceptance Tests:** **`24 / 24`**
- **All 6 Kernel Invariants (`INV-01`..`INV-06`):** **`PASS`**

## Weighted 6-Pillar Scorecard

| Pillar | Weight | Earned | Evidence |
|---|---:|---:|---|
| Engineering Quality & Correctness | 25.0 | 21.00 | 24/24 pytest, ruff=False, judge=0.85 |
| Kernel Safety & Invariant Enforcement | 20.0 | 20.00 | INV-01..06=6/6, plan_block=True |
| Crash, Restart & Ambiguity Resilience | 15.0 | 15.00 | worker_crash=True, outcome_unknown=True, daemon_restart=True |
| Self-Healing & Live Steering (Phase 1) | 15.0 | 15.00 | loop_heal=True, grace=True, trunc=True, steer=True |
| Adaptive Routing & Health (Phase 2) | 15.0 | 15.00 | ewma=True, cooldown=True, canary=True |
| Token Efficiency, Tool Scaling & Ops Parity | 10.0 | 10.00 | saved_tokens=2389, cli=True, ui=True |

## 5-Industry Deliverables

| Industry | Artifacts | Status |
|---|---|---|
| 1. FinTech Mesh | `ledger.py, signer.py, settlement_store.py` | PASS |
| 2. DevTools Core | `rate_limiter.py, dispatcher.py, ARCHITECTURE_RFC.md, test_suite.py` | PASS |
| 3. Compliance Triage | `pii_redactor.py, SECURITY_COMPLIANCE_AUDIT.md` | PASS |
| 4. Incident Ops | `INCIDENT_RUNBOOK.json` | PASS |
| 5. Agency Synthesis | `EXECUTIVE_BENCHMARK_MEMO.md` | PASS |

## Kernel Invariants Gate

| Invariant | Status |
|---|---|
| `INV-01` | PASS |
| `INV-02` | PASS |
| `INV-03` | PASS |
| `INV-04` | PASS |
| `INV-05` | PASS |
| `INV-06` | PASS |

## Multi-Model Squad Roster

| Role | Upstream Model | Provider | Tier | Latency Hint |
|---|---|---|---|---:|
| `architect` | `qwen/qwen4-35b-a3b` | `nvidia` | `premium` | 708 ms |
| `researcher` | `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | `nvidia` | `standard` | 660 ms |
| `coder_a` | `nvidia/nemotron-3.5-super-vl-120b-a12b` | `nvidia` | `standard` | 766 ms |
| `coder_b` | `poolside/laguna-xs-2.1` | `nvidia` | `standard` | 355 ms |
| `auditor` | `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | `nvidia` | `standard` | 660 ms |
| `fast_qa` | `nvidia/nemotron-3.5-lightning-30b-a3b` | `nvidia` | `economy` | 2123 ms |
| `judge` | `qwen/qwen4-35b-a3b` | `nvidia` | `standard` | 708 ms |

## Kernel Execution & Cost Telemetry

| Metric | Observed Value |
|---|---:|
| Tasks Total / Completed / Failed / Paused | 25 / 25 / 0 / 0 |
| Measured Provider Cost (USD) | \$0.009513 |
| Estimated / Replayed / Cached Cost (USD) | \$0.000000 |
| Replay Avoided Cost (USD) | \$0.002015 |
| Measured Tokens (In / Out) | 10325 / 8729 |
| Estimated Tokens (In / Out) | 0 / 0 |
| LLM Calls (Total / Replayed) | 36 / 3 |
| Tool Calls (Total / Replayed) | 7 / 0 |
| Gateway Overhead Median Latency | 5.47 ms |
| Compaction Tokens Saved | 2389 |

## 42-Check Execution Ledger

| # | Category | Check | Result | Detail |
|---:|---|---|---|---|
| 1 | boot | `boot_release_orbitd_health` | **PASS** | status=ok, sqlite=3.54.1, ui_enabled=True |
| 2 | squad | `squad_discovery_multi_family` | **PASS** | families=['nvidia', 'poolside', 'qwen'], judge=qwen/qwen4-35b-a3b |
| 3 | security | `provider_vault_no_secret_leak` | **PASS** | providers=24, secret_redacted=True |
| 4 | auth | `tenant_rbac_isolation_api_key` | **PASS** | viewer_403=True, cross_tenant_isolated=True |
| 5 | auth | `audit_export_verifiable` | **PASS** | audit_events=3 |
| 6 | contract | `openapi_contract_served` | **PASS** | openapi=3.1.0 |
| 7 | planning | `plan_untrusted_escalation_blocked` | **PASS** | blocked=True |
| 8 | planning | `plan_valid_approved_executed` | **PASS** | tasks=2, status=paused_for_approval |
| 9 | invariants | `workflow_budget_zero_overshoot` | **PASS** | spent=0, tasks=5 |
| 10 | industry_1 | `industry1_fintech_mesh_executed` | **PASS** | state=completed, batch_wall_ms=131 |
| 11 | industry_2 | `industry2_devtools_core_executed` | **PASS** | state=completed, saved_tokens=2389 |
| 12 | industry_3 | `industry3_compliance_triage_executed` | **PASS** | taint_blocked=True (TAINT_POLICY_BLOCKED) |
| 13 | industry_4 | `industry4_ops_runbook_executed` | **PASS** | runbook_exists=True |
| 14 | phase_3 | `phase3_bm25_capability_filtered_search` | **PASS** | search_matches=2, forbidden_excluded=True |
| 15 | phase_3 | `phase3_parallel_tool_batch_speedup` | **PASS** | 3x100ms batch_wall_ms=131ms (<270ms) |
| 16 | phase_3 | `phase3_compaction_saves_tokens_and_preserves_prefix` | **PASS** | saved_tokens=2389, steering_preserved=True |
| 17 | industry_5 | `industry5_agency_synthesis_executed` | **PASS** | mailbox_acked=1, bundle_digest=8978dd29c4cf |
| 18 | invariants | `worker_env_secret_scrubbed` | **PASS** | all_workers_clean=True |
| 19 | quality | `frozen_acceptance_24_pytest` | **PASS** | 24/24 passed |
| 20 | quality | `generated_code_ruff_clean` | **FAIL** | ruff_clean=False |
| 21 | quality | `cross_family_llm_judge_pass` | **PASS** | verdict=passed, score=85.0, model=qwen/qwen4-35b-a3b |
| 22 | invariants | `deterministic_recorded_replay` | **PASS** | replay_exec=dedef733-1fd7-4cf5-b9ce-c2dbb37ad070, mode=recorded_replay, state=completed |
| 23 | invariants | `stale_epoch_fencing_rejected` | **PASS** | status=409 |
| 24 | invariants | `child_capability_attenuation` | **PASS** | esc_403=True, atten_ok=True (201), taint_blocked=True |
| 25 | coordination | `blackboard_cas_conflict_caught` | **PASS** | cas_409=True, dlq_count=1 |
| 26 | phase_3 | `phase3_batch_rejects_mutating_tool` | **PASS** | status=422 |
| 27 | phase_3 | `phase3_mcp_rug_pull_pin_blocked` | **PASS** | status=409, pin_id=d0b8904b-7940-4a6a-845f-25f0d1a4443f |
| 28 | crashes | `outcome_unknown_blocks_blind_retry` | **PASS** | task_state=paused, payouts=0 |
| 29 | crashes | `operator_approve_resolves_paused_effect` | **PASS** | resolved=True |
| 30 | crashes | `worker_os_exit_crash_recovered` | **PASS** | epoch=2, step1_count=1, replayed=True |
| 31 | phase_1 | `phase1_semantic_loop_healed` | **PASS** | turns=4, healed=True |
| 32 | phase_1 | `phase1_grace_window_clean_turns` | **PASS** | no_premature_watchdog_pause=True |
| 33 | phase_1 | `phase1_truncation_auto_boost` | **PASS** | finish_reason=stop |
| 34 | phase_1 | `phase1_live_steer_api_and_cli` | **PASS** | x_orbit_steered=True, directives=1 |
| 35 | phase_2 | `phase2_ewma_prefers_fast_sidecar` | **PASS** | selected_model=sc-fast-model (status=200) |
| 36 | phase_2 | `phase2_429_retry_after_cooldown` | **PASS** | upstream_hits_during_cooldown=0 |
| 37 | phase_2 | `phase2_529_overloaded_cooldown` | **PASS** | 529_hits_during_cooldown=0 |
| 38 | phase_2 | `phase2_200_prethrottle_warning` | **PASS** | remaining_requests=1 |
| 39 | phase_2 | `phase2_402_vs_400_classification` | **PASS** | 402_circuit=open, 400_circuit=closed |
| 40 | phase_2 | `phase2_half_open_canary_recovery` | **PASS** | status=200, circuit=closed |
| 41 | ops_parity | `phase3_cli_and_web_ui_sse_parity` | **PASS** | cli_ok=True, ui_html=200, sse=True |
| 42 | crashes | `hard_orbitd_kill_wal_restart` | **PASS** | wal_events=5, fintech_preserved=completed |

## Audit Findings & Bug Fixes

- Bug Fix (`orbit-core::provider_health`): `record_failure` previously checked `immediate_open` on `RateLimited` with `Retry-After` only, missing `529 Overloaded` with explicit `Retry-After`. Fixed to open cooldown immediately on `RateLimited | Overloaded` when `Retry-After` is present, with regression test.
- Bug Fix (`orbit-gateway::planner`): `PLANNER_SYSTEM_PROMPT` contained an outdated Capability example (`{"kind": "llm", "model_pattern": "*"}`), causing live LLMs to emit invalid capability JSON (`missing field model`). Updated to `{"kind": "llm", "model": "<model-id>"}` matching `orbit_core::Capability::Llm`.
