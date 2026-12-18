# ORBIT — Technology Stack & LLM Engineering Rules (`TECHSTACK.md`)

**Document Version:** 1.0 (Baseline Stack Lock)  
**Date:** December 17, 2026  
**Architecture Style:** Modular Monolith (`orbitd`) → Distributed-Ready  
**Target Hardware (Local Dev):** Standard Developer Machine (16 GB RAM, 4–8 Core CPU, SSD, No GPU)

> **MANDATORY RULES FOR AI CODING AGENTS**
>
> 1. **Do NOT introduce unapproved dependencies.** Only use the libraries, databases, and protocols listed in this document unless an Architecture Decision Record (`ADR`) explicitly approves a change.
> 2. **Do NOT build postponed infrastructure.** Never add Redis, Kafka, Kubernetes manifests, gRPC servers, vector databases, or microservices in initial milestones.
> 3. **Respect the Authority Boundary:** The **Rust kernel** is the sole authority for lifecycle state, scheduling, budgets, capabilities, checkpoints, and event logs. The **Python SDK** MUST remain thin and MUST NOT implement its own scheduler, state manager, or recovery engine.
> 4. **Separate Efficiency from Correctness:** Keep the **ORBIT Efficiency Engine** (routing, caching, optimization policies) decoupled from the core lifecycle and recovery engine so optimizations never compromise execution correctness.
> 5. **No False Security or Performance Claims:** Separate OS processes provide *fault isolation*, NOT a *security sandbox*. Never treat estimated energy or cost savings as measured physical values without baseline benchmarks.

---

## 1. Master Technology Baseline

| Layer | Locked Technology | Stage / Deployment Profile |
| :--- | :--- | :--- |
| **Core Kernel Language** | **Rust** (Cargo Workspace) | All stages |
| **Async Runtime** | **Tokio** + `tokio-util` | All stages |
| **HTTP API & Middleware** | **Axum** + **Tower** | Stage 1 (`v0.1`+) |
| **Serialization** | **Serde** (`serde_json`) | All stages |
| **Database Client** | **SQLx** (async, migrations) | All stages |
| **Local Persistence** | **SQLite** (WAL mode, pinned `>= 3.51.3`) | `ORBIT Local` (Single-Node) |
| **Production Persistence** | **PostgreSQL** (with Row-Level Security) | `ORBIT Cloud` / Enterprise |
| **Large Artifacts & Blobs** | Local Content-Addressed FS → **S3-Compatible Object Storage** | Local → Production |
| **Agent Execution Model** | **Separate OS Processes** (supervised by Rust kernel) | Stage 1 (`v0.1`+) |
| **Local Worker IPC** | **Unix Domain Sockets** (Linux/macOS) / **Named Pipes** (Windows) | Stage 1 (`v0.1`+) |
| **External Developer API** | **Versioned HTTP + JSON** (`/v1/...`) | Stage 1 (`v0.1`+) |
| **Future Internal RPC** | **gRPC + Protocol Buffers** | Stage 2 (Post-stabilization) |
| **First Developer SDK** | **Python 3.11+** (`uv`, `pyproject.toml`, `pydantic`, `httpx`) | Stage 1 (`v0.1`+) |
| **Future SDKs** | TypeScript, Rust, Java, Go | Stage 2+ |
| **Observability** | Rust `tracing` + **OpenTelemetry** (Prometheus, Grafana, Jaeger/Tempo, Loki) | Instrumented from `v0.1` |
| **Dashboard Frontend** | **React + TypeScript** (Vite, Tailwind CSS, Radix UI, Apache ECharts, TanStack Query, React Router, React Hook Form + Zod) | Separate app (Post-kernel) |
| **Packaging & Local Ops** | **Cargo** + **Docker** + **Docker Compose** | Local / Single-Server |
| **CI / CD** | **GitHub Actions** | All stages |
| **Future Portable Sandbox** | **Wasmtime / WASI** (evaluated for compatible workloads) | Future |

---

## 2. Core Kernel Stack (Rust + Tokio)

The Rust kernel (`orbitd`) is a long-running infrastructure daemon responsible for correctness-critical control. **Rule:** Never run user agent business logic (Python/JS/Java) inside the Rust kernel process.

### What Rust Owns
* Agent registration metadata and version immutability.
* Formal task lifecycle and state transitions (with fencing epochs).
* Worker process supervision and heartbeat monitoring.
* Scheduling, concurrency limits, and admission control.
* Resource and budget accounting.
* Out-of-band capability enforcement.
* Checkpoint metadata validation and recovery decisions.
* Durable append-only execution event recording.
* Local IPC and API/protocol validation.

### Approved Core Rust Crates

| Crate | Approved Responsibility |
| :--- | :--- |
| `tokio` | Async runtime, task coordination, timers |
| `tokio-util` | Cancellation tokens and async utilities |
| `axum` | Versioned HTTP/JSON API server |
| `tower` | Middleware (tracing, timeouts, auth, rate-limiting) |
| `serde` / `serde_json` | Structured serialization and deserialization |
| `sqlx` | Async SQLite & PostgreSQL access and migrations |
| `tracing` | Structured application logs and spans |
| `thiserror` | Typed library/domain errors (in `orbit-core` & crates) |
| `anyhow` | Application-level error propagation (in `orbit-cli` / binary entrypoints) |
| `uuid` | Unique identifiers |
| `time` | UTC timestamps and durations |
| `bytes` | Zero-copy / efficient byte buffers |

---

## 3. Agent Execution & Local IPC

### Separate OS Processes (Locked)
Each independently managed agent execution runs in a separate OS process supervised by ORBIT:

```text
ORBIT Supervisor (Rust)
├── Worker Process 001 -> Python Agent A
├── Worker Process 002 -> Python Agent B
├── Worker Process 003 -> Node.js Agent C
└── Worker Process 004 -> Java Agent D
```

**LLM Rules for Worker Execution:**
* Workers MUST be replaceable; a worker crash MUST NEVER crash the Rust kernel.
* Communicate over a **local, versioned IPC protocol** (Unix domain sockets on Linux/macOS; named pipes on Windows) with explicit message size limits, request/execution/correlation IDs, timeouts, and cancellation.
* **Do NOT** use arbitrary shared-memory structures for initial worker IPC.
* **Security Boundary Rule:** Separate OS processes provide fault isolation, NOT a security sandbox. For untrusted or customer-supplied code, design around dedicated OS identities, restricted filesystem/network access, Linux namespaces/seccomp/cgroups, and container isolation.

---

## 4. API & Communication Protocol

### Stage 1: Versioned HTTP + JSON (Build First)
Expose a clean, debuggable REST API via Axum:
* `POST /v1/agents` · `GET /v1/agents/{agent_id}`
* `POST /v1/tasks` · `GET /v1/tasks/{task_id}` · `POST /v1/tasks/{task_id}/cancel`
* `GET /v1/executions/{execution_id}` · `GET /v1/executions/{execution_id}/events`
* `GET /v1/workers` · `GET /v1/health`

### Stage 2: gRPC + Protocol Buffers (Postponed)
Introduce gRPC **only** when high-volume streaming worker communication or remote multi-node workers justify it.

**LLM Rule:** Do NOT build both HTTP/JSON and gRPC on day one. Design internal domain structs and protocol schemas independently of HTTP so gRPC can be added later without changing ORBIT's core semantics.

---

## 5. Database & Storage Architecture

### One Storage Abstraction, Two Deployment Profiles
* **`ORBIT Local` (Initial):** SQLite + local content-addressed artifact directory.
* **`ORBIT Cloud / Enterprise` (Production):** PostgreSQL + S3-compatible object storage.

### Storage Responsibility Split

| Data Type | Storage Target |
| :--- | :--- |
| Agent & task metadata, lifecycle state, worker metadata | SQLite (Local) / PostgreSQL (Prod) |
| Event records, small checkpoint metadata, usage/budget records | SQLite (Local) / PostgreSQL (Prod) |
| Large checkpoint blobs & agent output files | Local filesystem / S3-compatible object storage |
| Logs and distributed traces | Observability backend (OTel) |

### Mandatory SQLite Rules (`ORBIT Local`)
* Enable **WAL journal mode**, **foreign key enforcement**, and **busy timeout**.
* Keep write transactions **short** and explicit; remember SQLite WAL permits only **one writer at a time** and requires same-host access.
* **Security/Bug Pin:** Pin SQLite to **3.51.3 or later** (or patched backport) to avoid the documented WAL-reset bug.
* Do NOT pretend SQLite and PostgreSQL have identical locking/concurrency behavior—test both explicitly behind the storage trait.

### PostgreSQL Rules (`ORBIT Cloud`)
* Use for multi-tenant metadata, concurrent API requests, transactions, quotas, and policies.
* Use **Row-Level Security (RLS)** to complement (not replace) application-level tenant authorization.

---

## 6. SDK, Provider & Framework Integrations

### Thin SDK Rule
* **Python** is the first SDK (`uv`, `pyproject.toml`, strict type hints, `ruff`, `pyright`/`mypy`, `pytest`).
* Future SDKs: TypeScript, Rust, Java, Go.
* **Rule:** All SDKs talk to the exact same language-neutral protocol. Never duplicate scheduling, state management, or recovery logic inside an SDK.

### Model Provider & Framework Adapters
* **Model Providers:** OpenAI, Anthropic, Google Gemini, Mistral, Llama-compatible endpoints, Ollama.
  * **Rule:** Never hard-code provider assumptions into the kernel. Use provider adapters that return **normalized usage records** while preserving raw provider usage payloads where needed.
* **Agent Frameworks:** LangGraph, CrewAI, AutoGen, LlamaIndex workflows, custom Python/TS agents.
  * **Rule:** Integrations MUST be non-invasive—manage existing agents without forcing developers to rewrite them in an ORBIT-specific framework.

---

## 7. ORBIT Efficiency Engine (Commercial Optimization Layer)

The Efficiency Engine sits **above** the execution kernel. Build **reliable metering first**, then optimization policies.

* **Token & Usage Accounting:** Record `execution_id`, `provider`, `model`, `input_tokens`, `output_tokens`, `cached_input_tokens`, `latency_ms`, `estimated_cost`, `retry_count`, and `status` on every model call.
* **Policy-Based Model Routing (`ModelRouter`):** Route tasks by required capabilities, live provider availability/health, context window limits, cost (`NanoUsd`), latency, and user policies. Support `automatic`, `fixed`, and `fallback` planner configurations. **Rule:** Never silently downgrade a model when a task requires a higher quality tier.
* **Planning Engine & Context Builder:** The Planning LLM runs strictly through the **Model Gateway** as an **untrusted proposer**. Proposed DAGs MUST pass Rust kernel schema, acyclicity, capability, and budget validation before admission. Cross-model context sharing MUST use bounded `ContextPack` references to content-addressed **Artifact Store** digests rather than forwarding entire conversation transcripts.
* **Verification Engine:** Validate workflow outputs via deterministic schema/invariant checks and optional rubric checks before terminal completion; meter all verification calls against the Workflow budget.
* **Caching & Deduplication:** Exact cache keys MUST include system prompt, inputs, history, tool definitions, model version, and generation settings. Semantic caching MUST be strictly opt-in.
* **Configurable Budget Thresholds:** Support configurable actions (e.g., warn at 70%, restrict expensive models at 85%, hard stop at 100%, allow human extension).
* **Compute & Energy Reporting:** Measure CPU time, peak/avg RAM, duration, call counts, and retries. Always distinguish **direct measurements** from **estimates**.
* **Savings Reports:** Always report task-success / quality metrics alongside cost/token savings.

---

## 8. Security & Observability Rules

### Four-Layer Security Model
1. **Authentication:** Local-only / local API key by default (explicit opt-in for remote); Org accounts, API keys, OAuth/OIDC, and worker service identities in hosted mode.
2. **Authorization:** Org → Project → Agent → Task capability hierarchy with explicit delegation.
3. **Runtime Isolation:** OS processes first → Containers + namespaces/seccomp/cgroups/read-only FS/restricted networking for untrusted code → Wasmtime evaluated later.
4. **Secrets Management:** Never log plaintext API keys in events or logs. Encrypt at rest, redact outputs, use Docker Compose mounted secrets locally, and integrate a managed secrets manager in production.

### Observability Stack
* Instrument Rust core with `tracing` + **OpenTelemetry** (note: verify OTel Rust trace stability versions before production pinning).
* Compatible backends: **Prometheus** (metrics), **Grafana** (dashboards), **Jaeger / Tempo** (traces), **Loki** (logs).
* Every task MUST produce a complete chronological **execution timeline** (Created → Policy Validated → Assigned → Started → Model/Tool Calls → Checkpoint → Crash/Recovery → Completed).

---

## 9. Testing, Quality & Tooling Standards

| Area | Required Tooling |
| :--- | :--- |
| **Rust** | `cargo test`, `clippy`, `rustfmt`, `cargo-audit`, `cargo-fuzz`, Cargo workspaces |
| **Python SDK** | `pytest`, `uv`, `ruff`, `pyright` or `mypy` |
| **Frontend (Later)** | TypeScript strict mode, `ESLint`, `Prettier`, `Vitest`, `Playwright` |
| **API & Load** | OpenAPI contract tests, `k6` load tests |
| **CI / Security** | GitHub Actions, Dependabot, `cargo-audit` |

**Priority #1 Test:** A repeatable **crash-and-recovery chaos test** executed 100+ times (killing workers, killing the supervisor, corrupting checkpoints, dropping networks, duplicating/reordering messages) verifying the documented recovery contract every time.

---

## 10. Monorepo Structure (Target Layout)

Create directories **only** when their contracts and responsibilities are ready—do not scaffold empty folders prematurely.

```text
orbit/
├── README.md / LICENSE / CONTRIBUTING.md / SECURITY.md / AGENTS.md
├── Cargo.toml / pyproject.toml
├── docs/          # ARCHITECTURE.md, TECHNICAL.md, PROTOCOL.md, SECURITY.md, RECOVERY.md,
│                  # RESOURCE_MODEL.md, IMPLEMENTATION_PLAN.md, adr/
├── crates/        # orbit-core (implemented), orbitd (scaffolded);
│                  # planned: orbit-protocol, orbit-state, orbit-gateway, orbit-planner,
│                  # orbit-router, orbit-orchestrator, orbit-verifier, orbit-worker
├── sdk/           # python/ (first), typescript/, java/, go/
├── protocol/      # schemas/, versions/, compatibility/
├── dashboard/     # React + TypeScript (separate app, post-kernel)
├── integrations/  # langgraph/, crewai/, openai/, anthropic/, ollama/
├── tests/         # integration/, recovery/, security/, compatibility/, performance/
├── benchmarks/    # Baseline vs. ORBIT repeatable workloads
├── deploy/        # docker/, compose/, kubernetes/ (later)
└── examples/      # simple-python-agent/, multi-agent-workflow/, crash-recovery/
```

---

## 11. Deliberately Postponed Technologies (DO NOT ADD YET)

| Technology | Status | Rule for Coding Agents |
| :--- | :--- | :--- |
| **Redis** | Postponed | Do not add until measured workloads require caching or ephemeral coordination. |
| **Kafka** | Postponed | Do not introduce distributed event streaming before single-node durability is proven. |
| **Kubernetes** | Postponed | Single-node & Docker Compose first; keep worker interface deployment-agnostic. |
| **gRPC / Protobuf** | Stage 2 | Start with versioned HTTP/JSON + local IPC; add gRPC later. |
| **Wasmtime / WASI** | Future | Evaluate for portable sandboxes later; do not replace OS processes in v1. |
| **Vector / Graph DB** | Out of Core | Never embed into the kernel; let user applications bring their own memory store. |
| **Microservices** | Avoid Initially | Keep `orbitd` a modular monolith until scale metrics justify splitting. |

---

## 12. First Build Deliverables (Scope Lock)

1. **Deliverable 1 — ORBIT Kernel:** Rust + Tokio core, agent/task registry, OS process supervisor, local IPC, SQLite WAL persistence, basic scheduler, formal execution lifecycle.
2. **Deliverable 2 — ORBIT Python SDK:** Thin client to connect, register/run agents, submit/cancel tasks, declare capabilities & budgets, and report progress/checkpoints.
3. **Deliverable 3 — Reliability & Efficiency Core:** Worker crash detection, checkpoint/recovery, retry-safety rules, token/model/tool usage tracking, CPU/RAM accounting, and execution timeline.