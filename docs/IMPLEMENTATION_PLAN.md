# ORBIT — Implementation Plan & Acceptance Criteria (`IMPLEMENTATION_PLAN.md`)

**Rule:** Never mark a milestone complete on manual demos alone. Every requirement (`REQ-*`, `NFR-*`) must map to automated unit, integration, property, or chaos tests.

---

## Phase 1 — Core Kernel, State, Gateway & Thin Python SDK

| Step | Scope | Status | Verification / Acceptance Criteria |
| :--- | :--- | :--- | :--- |
| **1.1** | `orbit-core`: Task FSM, `AttemptEpoch` fencing, `CoreError` | **Implemented** | `cargo test -p orbit-core` (6/6 tests passing: exhaustive 81-pair matrix + `proptest`) |
| **1.2** | `orbit-core`: `NanoUsd` hierarchical budgets & capability attenuation | **Implemented** | `cargo test -p orbit-core` (11/11 tests passing: atomic reserve, zero overshoot, traversal & escalation `proptest`) |
| **1.3** | `orbit-core`: Agent registry, checkpoints, effect ledger, event envelope | **Implemented** | `cargo test -p orbit-core` (7/7 tests passing: 5×5 effect matrix, `BlindRetryForbidden`, `snake_case` wire JSON) |
| **1.4** | `orbit-protocol` (HTTP/IPC DTOs) + `orbit-state` (SQLite WAL `>= 3.51.3`) | **Planned (Next)** | Migration tests, WAL + `PRAGMA foreign_keys = ON`, SQLite version assertion, idempotent submission tests |
| **1.5** | `orbit-gateway` (LLM/Tool proxy, Vault, TPM/RPM) + `orbitd` Axum API | **Planned** | 100-agent budget race (`0.00` overshoot), `429` shaping test, zero raw secrets in worker env |
| **1.6** | Worker Supervisor (UDS/Named Pipes) + thin `sdk/python` + `orbit trace` CLI | **Planned** | End-to-end Python agent execution, `ruff` + `pytest` + `pyright` |

---

## Phase 2 — Durable Crash Recovery (`ORBIT Local` Alpha)

* **Scope:** Step checkpoints, `$0` recorded-LLM replay, `OUTCOME_UNKNOWN` reconciler + `orbit approve`, worker heartbeats, and `SIGKILL` chaos suite.
* **Acceptance Criteria:** `BENCH-02` 100+ randomized `SIGKILL` runs with `0` duplicate external effects, `$0` re-spent tokens on completed steps, and `STALE_EPOCH` rejection of frozen zombie workers.

---

## Phase 3 — 100-Agent Swarm & Intelligent Multi-Model Orchestration (`CAP-012`)

* **Scope:**
  1. Fair-share DRR scheduler, DAGs, quorum barriers, TTL leases, CAS shared state, typed mailboxes/DLQ.
  2. `orbit-planner` (`PlanningEngine` with `automatic`/`fixed`/`fallback` + `PlanValidator` + approval gate).
  3. `orbit-router` (`ModelRouter` + `ContextBuilder` + `ArtifactStore` integration).
  4. `orbit-orchestrator` (bounded replanning) + `orbit-verifier` (`VerificationEngine`).
* **Acceptance Criteria:**
  * Untrusted/cyclic/escalating `PlanProposal`s are 100% rejected before task admission.
  * Fallback planner & model routing switch deterministically on simulated provider outage.
  * Cross-model tasks share `ContextPack` artifact references with measurable token savings vs. raw transcript forwarding.
  * `VerificationEngine` catches schema/rubric failures and triggers bounded replanning without exceeding `Workflow` budget.

---

## Phase 4 — Hardening & Ecosystem (`ORBIT v1.0`)

* **Scope:** Tier-2 container isolation, TypeScript client portability proof, framework adapters (LangGraph/CrewAI), OpenTelemetry GenAI export, and published `BENCH-01`–`BENCH-05` results.
