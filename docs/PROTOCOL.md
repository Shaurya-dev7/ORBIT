# ORBIT — Wire Protocol Specification (`PROTOCOL.md`)

**Status:** Language-Neutral Contract (JSON wire conventions enforced in `orbit-core`; HTTP/IPC server planned in Step 1.4–1.5)  
**Transport:** Versioned HTTP + JSON (`/v1/...`) externally; Local IPC (Unix Domain Sockets / Windows Named Pipes) for worker processes. (gRPC postponed to Stage 2.)

---

## 1. Language-Neutral Serialization Rules

1. **Enum Representation:** All wire-facing enums in `orbit-core` use `#[serde(rename_all = "snake_case")]` and explicit tagged unions (`#[serde(tag = "...")]`) so Python, TypeScript, Go, and Java SDKs parse identical JSON.
   - `TaskState`: `"created"`, `"queued"`, `"running"`, `"waiting_sync"`, `"paused"`, `"recovering"`, `"completed"`, `"failed"`, `"cancelled"`
   - `EffectStatus`: `"pending"`, `"in_flight"`, `"succeeded"`, `"failed_safe"`, `"outcome_unknown"`
   - `PayloadRef`: `{"storage": "inline", "media_type": "...", "body": "..."}` or `{"storage": "blob", "digest": "<64-hex>", "media_type": "...", "byte_len": 123}`
2. **Timestamps & Money:** All timestamps are UTC ISO-8601 (`time::OffsetDateTime`); all monetary values use integer `NanoUsd` (`1 USD = 1_000_000_000`, `<= i64::MAX`)—never floats.
3. **Fencing & Idempotency:** Every worker state write, checkpoint commit, and gateway syscall MUST carry `(task_id, attempt_epoch)`. Mutating control requests MUST carry an `idempotency_key`.

---

## 2. Core Kernel Endpoints (`/v1/...`) — Planned (Phase 1)

| Endpoint | Method | Purpose |
| :--- | :--- | :--- |
| `/v1/health` | `GET` | Kernel readiness & SQLite/storage health |
| `/v1/agents` | `POST` | Register immutable `(agent_id, version)` blueprint |
| `/v1/agents/{agent_id}` | `GET` | Inspect agent versions & operational status |
| `/v1/tasks` | `POST` | Submit task with `idempotency_key`, capability requests, budget overrides |
| `/v1/tasks/{task_id}` | `GET` | Inspect task state, `attempt_epoch`, and budget usage |
| `/v1/tasks/{task_id}/cancel` | `POST` | Cooperative cancel with hard-kill escalation |
| `/v1/executions/{execution_id}` | `GET` | Inspect execution attempt metadata |
| `/v1/executions/{execution_id}/events` | `GET` | Stream/fetch append-only causal event journal |
| `/v1/effects/{effect_id}/approve` | `POST` | Human resolution (`approve_succeeded` / `approve_retry` / `cancel`) for `outcome_unknown` |
| `/v1/workers` | `GET` | List active worker processes and heartbeat health |

---

## 3. Multi-Model Orchestration Endpoints (`/v1/...`) — Proposed (Phase 3)

| Endpoint | Method | Purpose |
| :--- | :--- | :--- |
| `/v1/plans` | `POST` | Submit a user prompt with `PlannerConfig` (`automatic` / `fixed` / `fallback`), `RoutingPolicy`, and `Workflow` budget |
| `/v1/plans/{plan_id}` | `GET` | Inspect `PlanProposal`, DAG nodes, `replan_count`, and verification status |
| `/v1/plans/{plan_id}/approve` | `POST` | Approve or reject a `paused` high-risk plan |
| `/v1/models` | `GET` / `POST` | Register or inspect model descriptors (capabilities, context limits, `NanoUsd` rates, health) |
| `/v1/artifacts/{digest}` | `GET` | Fetch content-addressed artifact payload (ACL-checked) |
| `/v1/verifications/{plan_id}` | `GET` | Inspect `VerificationVerdict` and rubric/schema check results |
