# ORBIT — System Architecture (`ARCHITECTURE.md`)

**Status:** Living Architecture Specification (Core Domain Implemented; Kernel Daemon & Multi-Model Orchestration Planned/Proposed)  
**Architecture Style:** Modular Monolith (`orbitd` in Rust + Tokio + Axum) → Distributed-Ready

---

## 1. Core Architectural Principle

ORBIT strictly separates **Untrusted Reasoning / Planning** from **Authoritative Kernel Control**:

1. **Planning LLM (Untrusted Proposer):** Interprets a user prompt, proposes a structured `PlanProposal` (task DAG, capability hints, model-selection hints, context bindings). It has **zero** direct authority to mutate state, bypass budgets, or execute tools.
2. **Rust Kernel (`orbitd` — Sole Authority):** Validates every plan deterministically (DAG acyclicity, capability ceilings, budget pre-reservation, approval gates), routes tasks to registered models, assembles bounded `ContextPack` inputs from content-addressed artifacts, supervises isolated OS worker processes over local IPC, mediates all external syscalls, and persists an append-only causal event journal.

---

## 2. High-Level System Architecture

```mermaid
flowchart TD
    User["User / Thin SDK (Python, TS, Go, Java) / CLI"] -->|HTTP/JSON /v1| API["Axum HTTP API & Auth Middleware (orbitd)"]

    subgraph Kernel["ORBIT Rust Kernel (orbitd Modular Monolith)"]
        API --> Planner["Planning Engine (auto / fixed / fallback)"]
        Planner -->|PlanProposal| Validator["Kernel Plan Validator & Approval Gate"]
        Validator -->|Validated DAG| Orchestrator["Orchestrator & Fair-Share Scheduler"]
        Orchestrator --> Router["Model Router (Capabilities, Health, Context, Cost, Policy)"]
        Orchestrator --> Context["Context Builder (Bounded ContextPack)"]
        Orchestrator --> Verifier["Verification Engine (Schema, Invariants, Rubric)"]
        Verifier -->|REPLAN| Planner

        Router --> Gateway["Model & Tool Syscall Gateway (Vault, TPM/RPM, Budgets)"]
        Context --> Artifacts["Artifact Store (Content-Addressed FS / S3)"]
        Gateway --> Store["State & Event Store (SQLite WAL >= 3.51.3 / Postgres)"]
        Orchestrator --> Store
        Verifier --> Store
    end

    Gateway -->|Vault-Injected HTTPS| Providers["External LLM Providers & MCP Servers"]
    Orchestrator <-->|UDS / Named Pipes| Workers["Isolated OS Worker Processes (Python / Node / Go / Java)"]
    Workers -->|Syscalls w/ TaskId + AttemptEpoch| Gateway
```

---

## 3. Component Responsibilities

| Component | Status | Core Responsibility |
| :--- | :--- | :--- |
| **`orbit-core`** | **Implemented** | Zero-I/O domain invariants: Task FSM, `AttemptEpoch` fencing, `NanoUsd` hierarchical budgets, capability attenuation, agent registry rules, checkpoints, effect ledger, event envelope. |
| **Planning Engine** | **Proposed** | Invokes a configurable Planning LLM (`automatic`, `fixed`, `fallback`) through the Model Gateway to decompose a prompt into a structured `PlanProposal` or replan after failure. |
| **Orchestrator** | **Planned/Proposed** | Manages DAG dependencies, dispatches eligible tasks to workers, tracks bounded `replan_count`, and coordinates the Verification Engine. |
| **Model Router** | **Proposed** | Selects the best registered model per task using capability tags, live availability/circuit-breaker health, context window limits, `NanoUsd` pricing, and user policies. |
| **Context Builder** | **Proposed** | Builds compact, relevance-filtered `ContextPack` payloads referencing immutable `ArtifactStore` digests so models share research outputs without forwarding entire conversation transcripts. |
| **Model & Tool Gateway** | **Planned** | Mandatory syscall boundary enforcing capabilities, atomic budget pre-reservation, TPM/RPM shaping, secret-vault injection, and `OUTCOME_UNKNOWN` effect tracking. |
| **Artifact Store** | **Planned** | Content-addressed storage (local FS in `ORBIT Local`, S3-compatible in `ORBIT Cloud`) for large outputs, research artifacts, and checkpoint blobs (`PayloadRef::Blob`). |
| **Verification Engine** | **Proposed** | Evaluates outputs via JSON schema validation, deterministic assertions, and optional LLM-as-judge rubrics before allowing terminal `COMPLETED`. |

---

## 4. End-to-End Prompt Execution & Replan Flow

```mermaid
sequenceDiagram
    participant U as User / Python SDK
    participant K as orbitd Kernel & Validator
    participant P as Planning Engine
    participant R as Model Router & Context Builder
    participant G as Model/Tool Gateway
    participant W as Worker Process
    participant V as Verification Engine

    U->>K: POST /v1/plans (prompt, planner_config, budget)
    K->>G: Reserve planning budget & call Planning LLM
    G-->>P: Structured PlanProposal (DAG + model hints)
    P->>K: Submit PlanProposal
    K->>K: Validate DAG acyclicity, capability ceilings, budgets
    alt High-risk plan requires approval
        K-->>U: PAUSED (awaiting orbit approve)
        U->>K: POST /v1/plans/{id}/approve
    end
    loop For each ready DAG node
        K->>R: Select model & build bounded ContextPack from ArtifactStore
        K->>W: Dispatch (task_id, attempt_epoch += 1, ContextPack)
        W->>G: LLM / MCP syscalls (task_id, attempt_epoch)
        G-->>W: Vault-injected response + usage metered
        W-->>K: Commit output artifact & checkpoint
    end
    K->>V: Verify final workflow output
    alt Verification passes
        V-->>K: PASS
        K-->>U: COMPLETED + Artifact refs + Trace
    else Semantic failure & replans remaining
        V-->>K: REPLAN (diagnostic)
        K->>P: Bounded replan with failure context
    end
```
