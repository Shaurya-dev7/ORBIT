# AGENTS.md — ORBIT Engineering Rules & Kernel Invariants

> **Source of Truth:** Distilled from `orbit_product_requirements_document.md` (`PRD.md`) and `orbit_tech_stack_llm_rules.md` (`TECHSTACK.md`).  
> **Scope:** Phase 1 (`ORBIT Local` — Core FSM, Registry, SQLite Store, HTTP/JSON Gateway & Thin Python SDK).

---

## 1. Authority Boundary (Non-Negotiable)

- **Authority Boundary (Non-Negotiable)**
  - **Rust owns all authoritative state:** `orbitd` (Rust kernel) is the sole authority for agent registration, task lifecycle FSM, fencing epochs, scheduling, concurrency limits, budgets, capabilities, secret vault injection, checkpoints, effect ledger, plan validation, and the append-only event journal.
  - **Planning LLM is an untrusted proposer:** The Planning Engine's LLM may propose task DAGs, model selections, and context bindings, but MUST NEVER bypass kernel validation, capability ceilings, budget pre-reservation, or approval gates.
  - **Python SDK stays thin:** `sdk/python/` MUST remain a thin client over the language-neutral HTTP/JSON protocol (`/v1/...`). It MUST NOT implement its own scheduler, state manager, budget tracker, planner, or recovery engine.
- **Process isolation:** Never execute user agent business logic (Python/JS/Java) inside the Rust kernel process (`orbitd`). Separate OS processes provide fault isolation (not a security sandbox).

---

## 2. `orbit-core` Purity Rule (Zero I/O Dependencies)

- `crates/orbit-core` MUST have **zero I/O dependencies**.
  - **Allowed:** Pure domain types, Task FSM & transition table, atomic budget math, capability attenuation rules, error types (`thiserror`), serialization (`serde`), IDs/time (`uuid`, `time`).
  - **Forbidden in `orbit-core`:** `tokio`, `sqlx`, `axum`, `tower`, `reqwest`, `std::fs`, `std::net`, or any async runtime / database / HTTP / filesystem crate.
- All invariants in `orbit-core` must be deterministic and covered by unit and property-based tests.

---

## 3. The 6 Kernel Invariants

1. **Durable-First:** Every legal task state transition, external effect `IN_FLIGHT` record, and checkpoint MUST be durably persisted before acknowledgment and emit an append-only causal event.
2. **Fencing (`attempt_epoch`):** Every task dispatch increments a monotonic `attempt_epoch`. Every state write, checkpoint commit, gateway call, or completion MUST carry `(task_id, attempt_epoch)`; any request with `epoch < current_epoch` MUST be rejected with `STALE_EPOCH` and audited.
3. **Mandatory Syscall Boundary:** All LLM inference and external tool/MCP calls MUST pass through ORBIT's gateway boundary, carrying task identity and `attempt_epoch`, with out-of-band capability, budget, and secret-vault enforcement. Raw API keys MUST NEVER enter worker env vars, files, or prompts.
4. **Atomic Zero-Overshoot Budgets:** Nested **Fleet → Workflow → Agent/Task** budgets MUST use atomic pre-reservation before dispatch and settle/refund actual cost upon completion (`0.00` overshoot under concurrent races).
5. **No Blind Retry on `OUTCOME_UNKNOWN`:** If a worker crashes or times out while an external side effect is `IN_FLIGHT`, its ledger state becomes `OUTCOME_UNKNOWN`. ORBIT MUST NOT automatically re-execute it—it MUST either invoke a read-only `reconcile` hook or transition the task to `PAUSED` for explicit human resolution (`orbit approve`).
6. **Capability Attenuation:** Agents start default-deny with zero implicit permissions. Task capabilities MUST NOT exceed the agent blueprint's declared capability ceiling, and child tasks MUST satisfy `child_caps ⊆ parent_caps`.

---

## 4. Approved Phase 1 Stack & SQLite Rules

- **Rust (`orbitd`):** `tokio`, `tokio-util`, `axum`, `tower`, `serde` / `serde_json`, `sqlx`, `tracing`, `thiserror`, `anyhow`, `uuid`, `time`, `bytes`.
- **SQLite (`ORBIT Local`):**
  - Pin SQLite **>= 3.51.3** (to avoid the documented WAL-reset bug).
  - Enable **WAL journal mode**, **foreign key enforcement (`PRAGMA foreign_keys = ON`)**, and **busy timeout**.
  - Keep write transactions **short** and explicit (single writer at a time).
- **Python SDK (`sdk/python/`):** Python 3.11+, `uv`, `pyproject.toml`, strict type hints, `pydantic`, `httpx`, `ruff`, `pyright`/`mypy`, `pytest`.
- **API:** Versioned HTTP + JSON (`/v1/...`) designed cleanly around language-neutral domain structs.

---

## 5. Hard Ban List for Phase 1

Do **NOT** introduce any of the following in Phase 1:
- **gRPC / Protocol Buffers** (Stage 2)
- **Redis** (Postponed)
- **Kafka** (Postponed)
- **Kubernetes manifests** (Postponed)
- **Wasmtime / WASI** (Future)
- **Vector or Graph DBs** (Out of Core)
- **React Dashboard** (Separate app, post-kernel)
- **Microservices** (Keep `orbitd` a modular monolith)

---

## 6. Honesty & Testing Discipline

- Never claim universal exactly-once external side effects or bit-identical fresh LLM inference. Determinism in ORBIT strictly means **deterministic runtime control and recorded-input replay**.
- Distinguish `P0` (build first) from `P1`–`P3`. Do not add `P2`/`P3` complexity into `P0` modules.
- Every requirement (`REQ-*`, `NFR-*`) must map to automated unit, integration, property, or chaos tests.

---

## 7. Intelligent Multi-Model Orchestration Rules (`CAP-012`)

- **Untrusted Plan Principle:** Planning LLMs propose `PlanProposal` payloads through the Model Gateway; the Rust kernel validates DAG acyclicity, capability ceilings, budget bounds, and approval gates before any task enters `QUEUED`.
- **Artifact-Backed Context Sharing:** Cross-model context sharing MUST use bounded `ContextPack` inputs referencing content-addressed `Artifact` digests (`PayloadRef::Blob`), never naive full-conversation transcript forwarding.
- **Metered Planning & Verification:** Planning, replanning, and verification LLM calls MUST go through the Model Gateway and be pre-reserved/settled against the enclosing `Workflow` budget.
