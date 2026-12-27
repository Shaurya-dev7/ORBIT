# AGENTS.md — ORBIT Engineering Rules & Kernel Invariants

> **Source of Truth:** Distilled from `PRD.md`, `TECHSTACK.md`, and the shipped ORBIT v1.0/v1.1 codebase.

---

## 1. Authority Boundary (Non-Negotiable)

- **Rust owns all authoritative state:** `orbitd` (Rust kernel) is the sole authority for agent registration, task lifecycle FSM, fencing epochs, DRR fair-share scheduling, multi-node placement, budgets, capabilities, secret vault injection, checkpoints, effect ledger, plan validation, coordination (blackboard/leases/mailboxes), and the append-only event journal.
- **Planning LLM is an untrusted proposer:** The Planning Engine's LLM proposes task DAGs, model selections, and context bindings, but MUST NEVER bypass kernel validation (`validate_untrusted_plan`), capability ceilings, budget pre-reservation, or human approval gates.
- **SDKs stay thin:** `sdk/python/` and `sdk/typescript/` MUST remain thin clients over the language-neutral HTTP/JSON protocol (`/v1/...`, `protocol/openapi/v1/openapi.json`) and local IPC protocol. They MUST NOT implement their own scheduler, state manager, budget tracker, planner, or recovery engine.
- **Process & sandbox isolation:** Never execute user agent business logic (Python/JS/etc.) inside the Rust kernel process (`orbitd`). Tier 1 uses separate OS worker processes (`orbit-worker`); Tier 2 adds Wasmtime/WASI and hardened OCI container execution (`orbit-sandbox`).

---

## 2. `orbit-core` & `orbit-protocol` Purity Rules

- `crates/orbit-core` MUST have **zero I/O dependencies** and **zero system-clock calls** (`now: time::OffsetDateTime` is always passed explicitly).
  - **Allowed:** Pure domain types, Task FSM, atomic budget math (`NanoUsd`), capability attenuation, DAG/barrier rules, DRR scheduler, blackboard/mailbox rules, routing/planning/compaction/watchdog/provider-health/auth logic, `thiserror`, `serde`, `uuid`, `time`, `sha2`/`hex`.
  - **Forbidden in `orbit-core`:** `tokio`, `sqlx`, `axum`, `tower`, `reqwest`, `std::fs`, `std::net`, or any async runtime / database / HTTP / filesystem crate.
- `crates/orbit-protocol` MUST have **zero network I/O dependencies** (`snake_case` + tagged JSON DTOs, backwards-compatible with `protocol/schemas/v1/*.json` and `protocol/openapi/v1/openapi.json`).

---

## 3. The 6 Kernel Invariants (`INV-01`–`INV-06`)

1. **Durable-First (`INV-01`):** Every legal task state transition, external effect `IN_FLIGHT` record, and checkpoint MUST be durably persisted before acknowledgment and emit an append-only causal event.
2. **Fencing (`INV-02`, `attempt_epoch`):** Every task dispatch increments a monotonic `attempt_epoch`. Every state write, checkpoint commit, gateway call, or completion MUST carry `(task_id, attempt_epoch)`; any request with `epoch < current_epoch` MUST be rejected with `STALE_EPOCH` (`409 Conflict`) and audited.
3. **Mandatory Syscall Boundary (`INV-03`):** All LLM inference and external tool/MCP calls MUST pass through ORBIT's gateway boundary, carrying task identity, `attempt_epoch`, and valid worker/caller credentials (`worker_secret` / `ORBIT_TASK_TOKEN` or tenant API key/JWT), with out-of-band capability, budget, taint, and secret-vault enforcement. Raw API keys MUST NEVER enter worker env vars, files, or prompts.
4. **Atomic Zero-Overshoot Budgets (`INV-04`):** Nested **Fleet → Workflow → Agent/Task** budgets (`NanoUsd`) MUST use atomic pre-reservation before dispatch and settle/refund actual cost upon completion (`0.00` overshoot under concurrent races).
5. **No Blind Retry on `OUTCOME_UNKNOWN` (`INV-05`):** If a worker crashes or times out while an external side effect is `IN_FLIGHT`, its ledger state becomes `OUTCOME_UNKNOWN`. ORBIT MUST NOT automatically re-execute or auto-replan around it—it MUST reconcile safely or transition to `PAUSED` for explicit human resolution (`orbit approve` / `POST /v1/effects/{id}/resolve`).
6. **Capability Attenuation (`INV-06`):** Agents start default-deny with zero implicit permissions. Task capabilities MUST NOT exceed the agent blueprint's declared capability ceiling, and child tasks MUST satisfy `child_caps ⊆ parent_caps`.

---

## 4. Current Repository Architecture

| Component | Path | Responsibility |
| :--- | :--- | :--- |
| **Pure Kernel Domain** | `crates/orbit-core/` | Zero-I/O FSM, budgets, capabilities, DAGs, DRR scheduler, coordination, routing, planning, compaction, watchdog, provider health, RBAC |
| **Wire Contracts** | `crates/orbit-protocol/` | Zero-network HTTP v1 & IPC v1 DTOs, OpenAPI 3.1 (`protocol/openapi/v1/openapi.json`) |
| **Durable State & Artifacts** | `crates/orbit-state/` | `SqliteStore` (WAL, SQLite >= 3.54.0), `PostgresStore` (RLS + `LISTEN/NOTIFY`), `LocalArtifactStore` & S3 `ObjectArtifactStore` |
| **Syscall & Intelligence Gateway** | `crates/orbit-gateway/` | 24-provider LLM gateway, `SecretVault`, Peak-EWMA provider health, self-healing & steering, BM25 tool search, read-only tool batch, context compaction/builder, planner & verifier |
| **Worker Supervisor** | `crates/orbit-worker/` | OS child-process supervisor, warm multiplexed worker pools, local IPC, DRR fair-share dispatch & preemption |
| **Remote Worker Transport** | `crates/orbit-grpc/` | Stage 2 gRPC/Protobuf bidirectional streaming with TLS/mTLS |
| **Tier 2 Sandboxes** | `crates/orbit-sandbox/` | Wasmtime/WASI fuel & memory sandbox + hardened OCI container runner |
| **HTTP Control Plane** | `crates/orbit-api/` | Axum `/v1/...` router, auth/RBAC/tenant middleware, SSE stream, `--ui-dir` static SPA hosting |
| **Daemon & CLI** | `crates/orbitd/`, `crates/orbit-cli/` | `orbitd` runtime binary & thin `orbit` operator CLI (incl. `orbit top`) |
| **Observability** | `crates/orbit-observability/` | OpenTelemetry GenAI spans, traceparent propagation, secret redaction |
| **SDKs & Web UI** | `sdk/python/`, `sdk/typescript/`, `web/` | Thin Python & TypeScript SDKs + 8-page React/Vite Web Ops Console |
| **Deployment** | `deploy/` | Docker Compose, Dockerfile, Helm chart (`deploy/helm/orbit/`) |

---

## 5. Testing & Honesty Discipline

- Never claim universal exactly-once external side effects or bit-identical fresh LLM inference. Determinism in ORBIT strictly means **deterministic runtime control and recorded-input replay**.
- Every API route mounted in `crates/orbit-api/src/router.rs` MUST be listed in `api_route_manifest()` and `protocol/openapi/v1/openapi.json` (enforced by `openapi_parity`).
- All workspace tests (`cargo test --workspace`, `pytest`, `web/` Vitest, `sdk/typescript/` tests) MUST remain `$0` (no live external API keys required).

---

## 6. Before Saying Done — Verification & Critic Checklist

1. **Never trust mocked frontend `fetch` tests alone** for auth, routing, or key-creation flows.
2. **After modifying `crates/orbit-api`, `cloud/worker`, or `cloud/src`:**
   - Run `npm run check:guardrails` and `npm run smoke:e2e`.
   - If Playwright MCP is connected and local dev (`http://localhost:3000`) is running, open the actual changed page, execute the user flow end-to-end, assert `0` console errors, `0` unexpected `4xx/5xx` network requests, and `0` raw `orb_proj_`/`orb_ws_` secrets in rendered DOM text.
3. **Always search the repo for legacy/duplicate views** (e.g. older routes in `App.tsx`) whenever replacing a UI component so old screens never stay behind.
4. **Always test backend handlers under a non-`default` tenant** (`AuthMode::ApiKey`), never only `AuthMode::Local`.
