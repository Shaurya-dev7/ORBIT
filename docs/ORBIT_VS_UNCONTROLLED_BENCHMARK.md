# ORBIT vs. Uncontrolled Execution — Master NVIDIA NIM Torture Benchmark

> **Generated:** `2026-12-18T09:44:14.685857+00:00`  
> **Mode:** `mock` | **Mission:** `Operation AEGIS-LEDGER`  
> **Source Data:** `target/nvidia_master_report.json`

---

## 1. Cost & Token Breakdown (Outside ORBIT vs. Inside ORBIT)

| Cost Driver / Metric | Outside ORBIT (Track A) | Inside ORBIT (Track B) | Kernel Savings / Mechanism |
|---|---:|---:|---|
| **Measured Input Tokens** | `42,133` | `1,685` | Context Builder + Cache + No Crash Restarts |
| **Measured Output Tokens** | `3,136` | `1,336` | Multi-model routing + Watchdog |
| **Measured Total Tokens** | `45,269` | `3,021` | **`93.3%` tokens saved** |
| Base Useful Work Cost | `$0.010904` (`1,492` tok) | `$0.003350` (`3,021` tok) | 7-model NIM tier routing (`Economy`/`Standard`/`Premium`) |
| Context Bloat Waste (~18 KiB/hop) | `$0.040484` (`20,242` tok) | `$0.000000` | `ContextBuilderService` strips history & offloads to `orbit://artifact/` |
| Repeated Query Waste (No Cache) | `$0.002420` (`370` tok) | `$0.000000` | Exact-key cache (`5` hits, `$0.000014` avoided) |
| Crash Re-Execution Waste (Crash #1 & #3) | `$0.049850` (`21,533` tok) | `$0.000000` | Durable SQLite WAL checkpoints replay at `$0` |
| Runaway Ping-Pong Spiral (18 turns vs Watchdog) | `$0.011968` (`1,632` tok) | Included in Track B (`<= 4` calls) | Progress-aware `VelocityWatchdog` trips on oscillating stall |
| **Total Mission Cost (1 Run)** | **`$0.115626`** | **`$0.003350`** | **`-97.1%` (`$0.112276` saved)** |
| **Projected Monthly Cost (1,000 Runs/mo)** | **`$115.63`** | **`$3.35`** | **`$112.28/mo` saved** |

---

## 2. Per-Model Metering Inside ORBIT (NVIDIA NIM 7-Model Squad)

| Model ID | Calls | Replayed | Input Tokens | Output Tokens | Commercial Cost (USD) |
|---|---:|---:|---:|---:|---:|
| `minimaxai/minimax-m3.1-flash` | 3 | 0 | 152 | 192 | `$0.000138` |
| `moonshotai/kimi-k3.1-pro` | 1 | 0 | 348 | 48 | `$0.001176` |
| `nvidia/llama-3.1-nemotron-safety-guard-8b-v3` | 9 | 0 | 128 | 128 | `$0.000012` |
| `nvidia/nemotron-3-ultra-550b-a55b` | 3 | 0 | 884 | 660 | `$0.001894` |
| `nvidia/nemotron-3.5-lightning-30b-a3b` | 2 | 0 | 64 | 128 | `$0.000024` |
| `poolside/laguna-xs-2.1` | 1 | 0 | 109 | 180 | `$0.000106` |

---

## 3. Reliability, Concurrency & Security Scorecard (Outside vs. Inside)

| Dimension | Outside ORBIT (Track A) | Inside ORBIT (Track B) |
|---|---|---|
| **Crashes Survived Without Full Restart** | `0 / 3` | **`3 / 3`** |
| **Duplicate External Webhooks** | `1` (blind retry) | **`0`** (`OUTCOME_UNKNOWN` + `orbit approve`) |
| **Upstream HTTP `429` Errors** | `17` | **`0`** (Token-bucket RPM shaper) |
| **Budget Overshoot** | N/A | **`$0.000000`** (`INV-04`) |
| **Silent Blackboard State Clobbers (10-Agent Race)** | `37` lost updates | **`0`** (`CAS` + `StructuredMerge` + `state_tx`) |
| **Exposed `NVIDIA_API_KEY` in Worker Env** | `True` (leaked!) | **`False`** (`env_clear()` + `SecretVault`) |
| **MCP Rug-Pull Drift Blocked** | `False` | **`True`** (`TOOL_DEFINITION_DRIFT` + quarantine) |
| **Untrusted Taint Exfiltration Blocked** | `False` | **`True`** (`TAINT_POLICY_BLOCKED`) |
| **Adversarial Plan Rejected (Cycle / Escalation)** | `False` | **`True`** (`0` tasks created) |
| **Verification Engine Pass Rate** | `1/1` | **`100.0%`** (`JsonSchema` + `Keywords` + `Numeric` + `kimi-k3.1-pro`) |
| **Offline Zero-Network Replay Cost** | Not Supported | **`$0.000000`** (`0` outbound calls) |

---

## 4. Complete 20-Item ORBIT Feature Checklist

| # | Capability Tested | Status | Verified Evidence |
|---:|---|---|---|
| 1 | Adversarial Plan Defense (Cycle + Escalation) | **PASS** | cycle_rejected=True, escalation_rejected=True, zero tasks admitted |
| 2 | Planning Engine + Approval Gate (nemotron-3-ultra-550b) | **PASS** | plan_id=94d15e0c-9383-4809-a93b-f5740fadf1a2, nodes=4, planner=nvidia/nemotron-3-ultra-550b-a55b |
| 3 | DRR Fair-Share Scheduling & Priority Leapfrog | **PASS** | 12 low-priority noise tasks + high/critical AEGIS DAG both completed without starvation |
| 4 | Multi-Model Routing + 503 Fallback (No Downgrade) | **PASS** | fallbacks=1, downgrade_blocked=True |
| 5 | Budget Thresholds (85% Restrict + 100% Atomic Cap) | **PASS** | 85%_restricted_to=nvidia/nemotron-3.5-super-vl-120b-a12b, 100%_overshoot=0 |
| 6 | Safe Exact-Key Cache (5/6 Hits at $0 + Digest Bust) | **PASS** | llm_cache_hits_total=5, saved_nano_usd=14400 |
| 7 | Cross-Model Context Builder (>16 KiB Offloaded) | **PASS** | omitted_raw_history_bytes=21635, inline_bytes=0 |
| 8 | Lease + Atomic state_tx + Stale Rollback | **PASS** | lease_token=1, rollback_verified=True |
| 9 | 10-Agent CAS Race (0 Clobbers) + StructuredMerge | **PASS** | review_votes=50/50 (conflicts_caught=89), structured_merge_ver=2 |
| 10 | Typed Mailboxes, Pub-Sub & DLQ (`orbit dlq list`) | **PASS** | pubsub_acked=1, dlq_entries=1 |
| 11 | 2-of-3 Quorum Barrier & Child Attenuation | **PASS** | child_escalation_blocked=True, quorum_completed=2/3 |
| 12 | Secret Vault Scrubbing (Zero Worker Key Leakage) | **PASS** | worker NVIDIA_API_KEY exposed=False |
| 13 | MCP Rug-Pull Drift Quarantine + CLI Approve-Pin | **PASS** | drift_caught=True, auto_quarantined=True, cli_reapproved=True |
| 14 | Dynamic Taint Blocking + Child Propagation + FS Jail | **PASS** | taint_exfil_blocked=True, taint_propagated=True, fs_escape_blocked=True |
| 15 | Progress-Aware Velocity Watchdog (Rephrased Loop) | **PASS** | watchdog_tripped=True, final_state=paused (stopped before 18-turn spiral) |
| 16 | Crash #1: Hard Worker Kill -> $0 Checkpoint Recovery | **PASS** | epoch=2, step1_ran_once_on_epoch=1 |
| 17 | Crash #2: OUTCOME_UNKNOWN Pause + `orbit approve` (0 Dups) | **PASS** | paused=paused, resumed=completed, blind_blocked=True, dup_webhooks=0 |
| 18 | Crash #3: Hard `orbitd` Restart -> WAL Startup Recovery | **PASS** | survived_daemon_restart=True, final_epoch=2 |
| 19 | Verification Engine + Safety Guard (`kimi-k3.1-pro` Judge) | **PASS** | verdict=passed, verifier=moonshotai/kimi-k3.1-pro |
| 20 | $0 Zero-Network Recorded Replay + Full Operator CLI Suite | **PASS** | upstream_calls_during_replay=0, cost=$0.000000, cli_checks=6/6 OK |
