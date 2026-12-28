# ORBIT — Product Requirements Document (`PRD.md`)

**Document Version:** 1.0 (LLM & Engineering Context Baseline)  
**Date:** December 17, 2026  
**Project Category:** Autonomous Agent Execution Infrastructure  
**Product Identity:** Open-Source Core + Commercial Ecosystem  
**Initial Product Target:** Single-Machine Userspace Agent Execution Runtime (`ORBIT Local`) capable of running 100+ balanced, synchronized concurrent agents  
**Long-Term Vision:** Language-Independent Operating Infrastructure for Autonomous AI Agents  

---

> **CRITICAL INSTRUCTIONS FOR AI CODING AGENTS READING THIS FILE**
> 1. **What vs. How:** This document defines **observable product behavior, invariants, and testable acceptance criteria** only. Do **NOT** invent database schemas, crate layouts, or internal algorithms from this file—consult `TECHNICAL.md` and `DECISIONS/` for implementation choices, and `AGENTS.md` for repository rules.
> 2. **Strict Honesty:** Never implement or document features claiming universal exactly-once external side effects or bit-identical fresh LLM inference. Determinism in ORBIT strictly means **deterministic runtime control and recorded-input replay**.
> 3. **Priority Discipline:** Implement `P0` requirements first, followed by `P1`. Do not introduce `P2`/`P3` complexity into `P0` modules unless explicitly requested.
> 4. **Testability:** Every requirement ID (`REQ-*`, `NFR-*`) must map to automated unit, integration, property, or chaos tests.

---

# Part 1 — Product Foundation

## 01. Executive Summary

ORBIT is an open-source-first, language-neutral **userspace execution kernel** for autonomous AI agents. Rather than competing with agent frameworks that define how an agent reasons or prompts a model, ORBIT governs **how autonomous agents execute**—treating them as managed, untrusted, fallible computational processes with strict lifecycle rules, hierarchical resource budgets, capability-based permissions, versioned shared state, multi-agent synchronization primitives, crash recovery, and auditable execution history.

The initial release (`ORBIT Local`) targets single-machine execution capable of managing 10 to 100+ concurrent agents reliably on standard developer hardware (16 GB RAM, 4–8 core CPU, SSD, no GPU), providing a clean path to multi-node distributed fleets without altering the core execution contract.

## 02. Product Vision & Mission

**Vision:** Establish a common, portable execution foundation for autonomous computational systems so developers can build agents in any language, model family, or framework while relying on a single infrastructure layer for execution control, safety, synchronization, and recovery.

**Mission:** Manage autonomous AI agents as governed computational processes through standardized, testable runtime guarantees rather than fragile application-level glue code.

**Guiding Product Principles:**
1. **Execution First:** Prove reliable lifecycle management, safety boundaries, and crash recovery before expanding ecosystem breadth.
2. **Runtime & Language Independence:** Core contracts must never depend on a specific LLM provider, orchestration framework, or programming language.
3. **Durable Source of Truth:** All authoritative execution state must live in durable storage, never exclusively inside volatile worker memory.
4. **Out-of-Band Security:** Permissions, secret isolation, and spend ceilings must be enforced strictly outside the agent's reasoning loop.
5. **Honest Guarantees:** Explicitly distinguish kernel-guaranteed properties, conditionally guaranteed properties, and impossible promises.
6. **Measurable Correctness:** Every reliability, concurrency, and overhead claim must be backed by repeatable benchmarks.

## 03. Problem Definition (Research-Backed)

Moving from a single prototype agent to 10–100+ concurrent autonomous agents shifts failure modes from prompt quality to systems failures. Existing systems solve important slices of this problem without providing a unified, portable agent execution kernel:

* **Durable workflow engines (Temporal, DBOS):** Solve deterministic event-history replay and worker failover, but are agent-blind—they lack native LLM token/USD/TPM rate-limit shaping, prompt-injection capability attenuation, and multi-agent shared-state conflict policies.
* **Distributed compute frameworks (Ray):** Solve cluster scheduling and stateful actors, but do not govern out-of-band tool permissions, external side-effect reconciliation, or recorded-input replay.
* **Framework-coupled runtimes (LangGraph, CrewAI AMP):** Provide convenient graph-level checkpointing and human-in-the-loop pauses, but lock teams into a single orchestration DSL and lack cross-language fleet rate-limit governance.
* **Cloud managed runtimes (AWS Bedrock AgentCore, Cloudflare Agents, Microsoft Foundry):** Validate the runtime category with microVMs, identity, and policy checks, but enforce hard cloud vendor lock-in and focus primarily on isolated single-agent sessions.
* **Academic agent OS prototypes (AIOS, Agent libOS, AgentKernel, AgentsOS):** Advance LLM-core GPU throughput, single-agent capability/effect discipline, or bare-metal OS density, but either omit durable multi-agent recovery/fleet balancing or impose prohibitive bare-metal OS adoption barriers.

Teams refusing cloud lock-in are forced to assemble brittle glue across 4–6 tools, resulting in eight recurring production failures:
1. **Rate-Limit Storms & Scheduling Starvation:** Parallel agents trigger cascading provider `429` errors and let slow background agents starve urgent tasks.
2. **Runaway Spend:** Looping or misbehaving agents exhaust API credits without atomic pre-execution cutoffs.
3. **Lost Progress on Crash:** Worker crashes discard completed multi-step work and force expensive re-execution of already-completed LLM calls.
4. **Silent Duplicate External Actions:** Naive retries after mid-call crashes duplicate irreversible writes (emails, payments, tickets, DB mutations).
5. **Silent State Clobbering:** Concurrent agents overwrite shared data based on stale reads without conflict detection.
6. **Prompt-Level Security Theater:** Relying on prompts to restrict tool usage fails under prompt injection; raw API keys inside agent processes create exfiltration risk.
7. **Coordination Fragility:** Ad-hoc polling loops and stalled sub-agents freeze downstream workflows.
8. **Execution Opacity:** Engineers lack a causal, inspectable timeline to explain or reproduce why a multi-agent workflow failed.

## 04. Proposed Solution

ORBIT introduces a userspace execution runtime interposed between agent code and all external compute, model, tool, and state resources. Developers adopt ORBIT progressively:
1. **5-Minute Gateway Wedge:** Route existing agents' LLM base URL and MCP tool endpoints through ORBIT to immediately gain hard spend ceilings, global TPM/RPM rate-limit shaping, secret isolation, and CLI flight-recorder traces.
2. **Durable Primitives:** Wrap key stages in explicit SDK primitives (`step`, `llm`, `effect` with optional `reconcile`) to gain `$0` crash replay and `OUTCOME_UNKNOWN` protection.
3. **Multi-Agent Fleet Sync:** Use native DAGs, quorum barriers, TTL leases, versioned shared state, and typed mailboxes to coordinate 100+ agents reliably.

## 05. Product Goals & Non-Goals

### Primary Goals (v1.0)
* Run 10 to 100+ concurrent agents reliably on a single machine with fair-share scheduling and zero `429` burst storms.
* Enforce nested **Fleet → Workflow → Agent** resource budgets with `0.00` overshoot.
* Recover crashed tasks cleanly on replacement workers with `0` silent duplicate external side effects and `$0` re-spent on already-recorded LLM steps.
* Enforce out-of-band least-privilege capabilities, secret isolation, and attenuated child delegation.
* Provide explicit versioned shared state, conflict policies, DAGs, quorum barriers, and TTL resource leases.
* Expose a language-neutral execution contract validated with Python first and a second-language client (TypeScript) in later milestones.

### Explicit Non-Goals
ORBIT **will NOT**:
* Build, train, or host a foundation LLM.
* Replace agent reasoning/orchestration frameworks (LangGraph, PydanticAI, CrewAI, custom loops).
* Replace host operating systems (Linux, macOS, Windows).
* Embed a general-purpose vector database, RAG engine, or semantic knowledge graph inside the kernel.
* Build a consumer chatbot, no-code workflow builder, or agent marketplace.
* Guarantee identical LLM inference outputs on fresh model re-runs.
* Promise universal exactly-once execution for arbitrary third-party APIs lacking idempotency or status queries.
* Ship a complex web dashboard before the core runtime, SDK, and CLI are rock-solid.

## 06. Target Users & Personas

| Tier | Persona | Primary Workloads | Core Pain & Requirements |
| :--- | :--- | :--- | :--- |
| **Tier 1 (Beachhead)** | **AI Infrastructure / Platform Engineer (Series A–B Startup)** | 10–100+ background coding, research, QA, or data-pipeline agents | Needs a 5-minute drop-in runtime to stop overnight runaway bills, eliminate `429` cascades, recover crashes cheaply, and debug failures via CLI without cloud lock-in. |
| **Tier 2 (Enterprise)** | **Enterprise Platform & Security Engineer (FinTech / HealthTech / Ops)** | Agents touching internal databases, ERPs, ticketing, and financial APIs | Needs self-hosted/VPC deployment, zero raw credentials in worker processes, least-privilege MCP/tool policies, `OUTCOME_UNKNOWN` human approval, and immutable audit trails. |
| **Tier 3 (Research)** | **Multi-Agent Systems Researcher** | Controlled 100+ agent trials and architecture benchmarks | Needs deterministic recorded-input replay, strict resource accounting, reproducible execution logs, and transparent overhead metrics. |
| **Non-Targets** | Hobbyist prompt builders, no-code Zapier/n8n users, single-turn chatbots | Simple one-off scripts | Explicitly out of scope; do not distort kernel ergonomics for single-turn use cases. |

---

# Part 2 — Functional Requirements

**Priority Scale:**
* **`P0` (Critical):** Mandatory for initial working runtime; core system cannot function safely without it.
* **`P1` (High):** Essential for reliable multi-agent production readiness and 100-agent balancing/syncing.
* **`P2` (Medium):** High-value ecosystem and operational maturity features delivered post-core.
* **`P3` (Future):** Distributed multi-node and enterprise governance expansion.

## 07. Core Product Capabilities Inventory

| ID | Capability Name | Priority | Problem Solved | Expected Observable Behavior | Primary Inputs / Outputs | Dependencies |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **CAP-001** | **Agent Lifecycle Management** | `P0` | Ad-hoc scripts with inconsistent start/stop/versioning | Standard interface to register, version, inspect, pause, resume, terminate, and deregister agents | **In:** Agent spec, capabilities, default budgets · **Out:** Immutable `(agent_id, version)` record & status | Persistent Store |
| **CAP-002** | **Durable Task Execution & Lifecycle** | `P0` | Lost progress and illegal state mutations | Tracks tasks through a formal FSM with fencing epochs, idempotent submission, cancellation, and result capture | **In:** Task payload, idempotency key, overrides · **Out:** `task_id`, lifecycle state, final output/error | CAP-001, CAP-010 |
| **CAP-003** | **Mandatory Model & Tool Syscall Gateway** | `P0` | Agents bypassing limits, holding raw keys, or hammering APIs | Routes all LLM and external tool/MCP calls through one governed proxy with vault secret injection and schema checks | **In:** Task token + LLM/tool call · **Out:** Validated response or policy/budget denial | CAP-004, CAP-006 |
| **CAP-004** | **Resource, Budget & Rate-Limit Governance** | `P0` | Runaway API bills and `429` burst cascades | Enforces nested Fleet/Workflow/Agent USD, token, call, and time limits via atomic pre-reservation + global TPM/RPM shaping | **In:** Budget ceilings, provider rate caps · **Out:** Usage ledger, warnings, hard cutoffs | CAP-003, CAP-005 |
| **CAP-005** | **Agent & Task Scheduling** | `P0` / `P1` | Concurrency overload and priority starvation | Schedules tasks across capacity pools respecting concurrency caps (`P0`), priorities, fair share, deadlines, and backpressure (`P1`) | **In:** Eligible tasks, worker capacity · **Out:** Worker dispatch assignments & queue metrics | CAP-002, CAP-004 |
| **CAP-006** | **Permissions, Capabilities & Isolation** | `P0` | Prompt injection and over-privileged tools | Enforces default-deny scoped capabilities, attenuated child delegation, live revocation, secret isolation, and tiered sandboxing | **In:** Capability grants, policy rules · **Out:** Allow/deny verdicts + immutable audit events | CAP-003 |
| **CAP-007** | **Crash Recovery & Side-Effect Safety** | `P0` | Lost work and duplicate external writes on crash | Detects worker loss via heartbeats, fences stale workers, replays checkpoints at `$0` LLM cost, and isolates `OUTCOME_UNKNOWN` effects | **In:** Heartbeats, checkpoints, effect IDs · **Out:** Safe resumption, reconciliation call, or human pause | CAP-002, CAP-003, CAP-010 |
| **CAP-008** | **Multi-Agent Synchronization & Messaging** | `P1` | Brittle polling loops and stuck fan-outs | Provides native task DAGs, fan-out/quorum barriers, TTL resource leases, and typed mailboxes/pub-sub with DLQs | **In:** Dependency edges, barrier quorum, messages · **Out:** Wake triggers, lease tokens, durable deliveries | CAP-002, CAP-005 |
| **CAP-009** | **Versioned Shared State & Conflict Control** | `P1` | Silent last-write-wins corruption across agents | Manages scoped, ACL-protected versioned state + immutable artifacts with explicit CAS conflict policies and conflict logs | **In:** Scoped key, expected version, payload · **Out:** New version or deterministic conflict resolution | CAP-006, CAP-010 |
| **CAP-010** | **Execution History & Recorded-Input Replay** | `P0` / `P1` | Black-box failures and non-reproducible runs | Captures an append-only causal event journal (`P0`) and replays recorded inputs/model/tool responses without live API calls (`P1`) | **In:** Runtime events, I/O captures · **Out:** Causal trace timeline, replay diff/audit | CAP-002, CAP-003 |
| **CAP-011** | **Developer Interface & Observability** | `P0` / `P1` | High onboarding friction and blind ops | Exposes Python SDK, language-neutral API, CLI (`orbit trace`, `orbit approve`, `orbit top`), and OpenTelemetry GenAI export | **In:** CLI/SDK commands · **Out:** Traces, live metrics, approval actions | All Core CAPs |
| **CAP-012** | **Intelligent Multi-Model Orchestration & Planning Engine** | `P1` / `P2` | Manual multi-model wiring, brittle static prompts, and full-history context bloat | Configurable Planning LLM (`auto`/`fixed`/`fallback`) decomposes a single user prompt into a validated task DAG, selects registered models per task, builds artifact-backed shared context, coordinates execution/replanning, and verifies final results | **In:** User prompt, planner policy, registered models · **Out:** Kernel-validated DAG, routed model executions, verified final output | CAP-002, CAP-003, CAP-004, CAP-006, CAP-008, CAP-009 |

---

## 08. Agent Lifecycle Management (`REQ-LFC`)

* **`REQ-LFC-001` — Immutable Versioned Registration (`P0`)**
  * **Requirement:** ORBIT MUST allow developers to register an agent definition with a unique `(agent_id, version)`, runtime type, entrypoint, declared capability ceiling, default resource budget, and checkpoint schema version. Updating an agent MUST create a new version rather than mutating an active version in place.
  * **Acceptance Criteria:** (1) Registering a valid agent returns an immutable identifier and version. (2) Re-registering an identical `(agent_id, version)` with different configuration is rejected. (3) Running tasks continue referencing their originally pinned version.
  * **Dependencies:** Persistent Store.

* **`REQ-LFC-002` — Explicit Agent Operational States (`P0`)**
  * **Requirement:** ORBIT MUST maintain explicit operational status for registered agents (`ACTIVE`, `PAUSED`, `DEPRECATED`, `DEREGISTERED`) independent of individual task states.
  * **Acceptance Criteria:** (1) Pausing an agent prevents new task dispatches for that agent while honoring configured policy for in-flight tasks. (2) Resuming restores dispatch eligibility. (3) Deregistering fails or drains cleanly if active tasks exist unless forced.
  * **Dependencies:** `REQ-LFC-001`, `REQ-SCH-001`.

* **`REQ-LFC-003` — Agent Instance / Process Control (`P0`)**
  * **Requirement:** ORBIT MUST provide standardized lifecycle operations (`initialize`, `start`, `pause`, `resume`, `terminate`, `inspect`) for active agent execution instances.
  * **Acceptance Criteria:** (1) Every operation transitions state atomically and emits a lifecycle audit event. (2) Illegal transitions (e.g., resuming a terminated instance) return a deterministic error code.
  * **Dependencies:** Section 27 (Execution State Machine).

* **`REQ-LFC-004` — Graceful Termination With Hard Escalation (`P0`)**
  * **Requirement:** When termination is requested for a running agent instance, ORBIT MUST send a cooperative cancellation signal first and escalate to forced process termination if the instance does not exit within its configured grace period.
  * **Acceptance Criteria:** (1) Cooperative agents clean up and exit within grace timeout. (2) Unresponsive/infinite-loop agents are forcibly killed after grace expiry and marked `CANCELLED`. (3) Associated locks/leases are released.
  * **Dependencies:** `REQ-TSK-007`, `REQ-SEC-007`.

* **`REQ-LFC-005` — Declared Capability Ceiling Validation (`P0`)**
  * **Requirement:** A task spawned from a registered agent MUST NOT request capabilities exceeding the agent definition's declared capability ceiling.
  * **Acceptance Criteria:** (1) Submitting a task requesting an undeclared capability is rejected at admission time before scheduling.
  * **Dependencies:** `REQ-LFC-001`, `REQ-SEC-002`.

---

## 09. Task Execution, Dependencies & Multi-Agent Synchronization (`REQ-TSK`)

* **`REQ-TSK-001` — Idempotent Task Submission (`P0`)**
  * **Requirement:** ORBIT MUST support caller-provided idempotency keys on task submission so duplicate submission requests within the deduplication window return the existing `task_id` without spawning duplicate executions.
  * **Acceptance Criteria:** (1) Submitting the same `(workflow_id, idempotency_key)` twice returns the identical `task_id`. (2) Only one task enters `QUEUED`. (3) Reusing a key with conflicting payload parameters returns a conflict error.
  * **Dependencies:** Persistent Store.

* **`REQ-TSK-002` — Strict Lifecycle Transition Enforcement (`P0`)**
  * **Requirement:** ORBIT MUST enforce the canonical Task State Machine (Section 27) and reject any state transition not defined in the legal transition table.
  * **Acceptance Criteria:** (1) Terminal states (`COMPLETED`, `FAILED`, `CANCELLED`) never transition to non-terminal states. (2) Every valid transition is durably persisted before acknowledgment and emits an event.
  * **Dependencies:** Section 27.

* **`REQ-TSK-003` — Mandatory Model & Tool Syscall Interception (`P0`)**
  * **Requirement:** All LLM inference requests and managed external tool/MCP invocations executed on behalf of a task MUST pass through ORBIT's gateway boundary, carrying task identity and execution attempt credentials.
  * **Acceptance Criteria:** (1) Gateway validates task status (`RUNNING`), fencing epoch, capabilities, and budgets before forwarding. (2) Calls from non-running or revoked tasks are rejected immediately.
  * **Dependencies:** `REQ-RES-001`, `REQ-SEC-003`.

* **`REQ-TSK-004` — Task Dependency Graph (DAG) (`P1`)**
  * **Requirement:** ORBIT MUST allow tasks to declare upstream task dependencies so downstream tasks remain blocked (`WAITING_SYNC`) until dependency completion criteria are satisfied.
  * **Acceptance Criteria:** (1) Cyclic dependency graphs are detected and rejected at submission time. (2) Downstream tasks automatically transition to `QUEUED` upon upstream completion. (3) Upstream failure triggers the configured downstream policy (`FAIL_FAST`, `CANCEL_DOWNSTREAM`, or `CONTINUE_WITH_ERROR`).
  * **Dependencies:** `REQ-TSK-002`, `REQ-SCH-003`.

* **`REQ-TSK-005` — Fan-Out / Quorum & Epoch Barriers (`P1`)**
  * **Requirement:** ORBIT MUST provide first-class synchronization barriers allowing a workflow to fan out $N$ parallel tasks and release a waiting downstream task when either (a) all $N$ complete, (b) a configurable quorum threshold $K \le N$ succeeds, or (c) a barrier timeout expires.
  * **Acceptance Criteria:** (1) Waiting parent tasks consume zero active worker execution slots while in `WAITING_SYNC`. (2) Reaching quorum $K$ releases the downstream task even if remaining tasks are still running or failed. (3) Timeout expiration releases or fails the barrier deterministically per policy.
  * **Dependencies:** `REQ-TSK-004`, `REQ-SCH-001`.

* **`REQ-TSK-006` — Dynamic Child Task Spawning (`P1`)**
  * **Requirement:** Authorized running tasks MUST be able to spawn child tasks within the same workflow, subject to workflow budget caps and capability attenuation.
  * **Acceptance Criteria:** (1) Spawned child tasks record `parent_task_id` for causal tracing. (2) Child capabilities are strictly constrained to a subset of parent capabilities. (3) Spawning beyond configured max depth or concurrency limits is rejected.
  * **Dependencies:** `REQ-RES-001`, `REQ-SEC-004`.

* **`REQ-TSK-007` — Distributed Resource Leases (TTL Locks) (`P1`)**
  * **Requirement:** ORBIT MUST provide exclusive, time-bounded leases on named logical resources (e.g., a repository branch, document ID, or external record) with automatic expiration if the holding task crashes or fails to renew.
  * **Acceptance Criteria:** (1) At most one active `(task_id, attempt_epoch)` holds a given resource lease at any instant. (2) Contending tasks receive deterministic busy/wait responses. (3) Expired leases are automatically reclaimed so dead workers cannot deadlock the fleet.
  * **Dependencies:** `REQ-REC-001`, `REQ-REC-002`.

* **`REQ-TSK-008` — Structured Inter-Agent Messaging & DLQ (`P1`)**
  * **Requirement:** ORBIT MUST provide typed, schema-validated point-to-point mailboxes and topic pub/sub channels between agents with durable delivery acknowledgments, per-mailbox rate limits, message TTL, and Dead-Letter Queues (DLQ).
  * **Acceptance Criteria:** (1) Unacknowledged messages survive worker crashes and are redelivered. (2) Schema-invalid messages are rejected at send time. (3) Messages exceeding max delivery attempts or TTL move to an inspectable DLQ without blocking active channels. (4) Excessive messaging triggers backpressure rather than memory exhaustion.
  * **Dependencies:** `REQ-SEC-005`, `REQ-REP-001`.

---

## 10. Agent & Task Scheduling (`REQ-SCH`)

ORBIT explicitly distinguishes between **Agent Instance Scheduling** (allocating worker runtime slots and capacity quotas to an agent identity/workflow) and **Task Scheduling** (ordering and dispatching individual queued tasks eligible for execution).

* **`REQ-SCH-001` — Concurrent Execution Limits (`P0`)**
  * **Requirement:** ORBIT MUST enforce configurable maximum simultaneous executing task limits across three scopes: global runtime, per-workflow, and per-agent.
  * **Acceptance Criteria:** (1) Configured limits are never exceeded under 100+ concurrent submissions. (2) Excess tasks remain in `QUEUED`. (3) Queued tasks dispatch promptly as running tasks finish or enter `WAITING_SYNC`. (4) Current concurrency counts are queryable via API/CLI.
  * **Dependencies:** `REQ-TSK-002`.

* **`REQ-SCH-002` — Priority Tiers & Queues (`P0`)**
  * **Requirement:** ORBIT MUST support configurable numeric/named priority levels (e.g., `CRITICAL`, `HIGH`, `NORMAL`, `LOW`) so higher-priority eligible tasks are dispatched ahead of lower-priority tasks when capacity is constrained.
  * **Acceptance Criteria:** (1) Under saturated capacity, a newly submitted `HIGH` task dispatches before waiting `LOW` tasks. (2) Tasks of equal priority follow deterministic tie-breaking rules (FIFO or fair-share weight).
  * **Dependencies:** `REQ-SCH-001`.

* **`REQ-SCH-003` — Fair-Share Scheduling & Starvation Prevention (`P1`)**
  * **Requirement:** ORBIT MUST implement weighted fair-share scheduling and aging/deadline priority boosting so (a) one noisy workflow or long-running agent cannot monopolize all slots, and (b) low-priority tasks cannot starve indefinitely.
  * **Acceptance Criteria:** (1) Under mixed load (heavy slow agents + fast triage agents), fast agents maintain bounded wait latency. (2) Low-priority tasks approaching deadlines or aging thresholds receive deterministic dispatch guarantees.
  * **Dependencies:** `REQ-SCH-002`.

* **`REQ-SCH-004` — Placement Constraints & Worker Matching (`P1`)**
  * **Requirement:** ORBIT MUST match tasks only to healthy workers satisfying required capability/hardware tags (e.g., `sandbox:container`, `cpu`, `gpu`, `high-mem`).
  * **Acceptance Criteria:** (1) A task requiring an isolated container sandbox is never dispatched to an unisolated async pool. (2) Tasks with no currently matching healthy worker remain `QUEUED` (or fail after configured scheduling timeout) with an explicit reason code.
  * **Dependencies:** `REQ-REC-001`.

* **`REQ-SCH-005` — Backpressure & Admission Control (`P1`)**
  * **Requirement:** When queue depth, active memory, or downstream saturation crosses configured watermarks, ORBIT MUST apply explicit admission control/backpressure (returning retryable overload errors or throttling producer agents) rather than accepting unbounded work.
  * **Acceptance Criteria:** (1) Submitting tasks above max queue depth returns a structured backpressure status without crashing or degrading active tasks.
  * **Dependencies:** `REQ-SCH-001`, `REQ-RES-007`.

* **`REQ-SCH-006` — Cooperative Preemption & Cancellation (`P1`)**
  * **Requirement:** ORBIT MUST support canceling queued or running tasks immediately and optionally preempting lower-priority running tasks at safe step/checkpoint boundaries when `CRITICAL` tasks require capacity.
  * **Acceptance Criteria:** (1) Canceling a `QUEUED` task transitions it straight to `CANCELLED` without dispatch. (2) Preempted tasks save state, transition cleanly to `PAUSED` or `QUEUED`, and resume without losing completed steps.
  * **Dependencies:** `REQ-LFC-004`, `REQ-REC-003`.

* **`REQ-SCH-007` — Scheduling Telemetry & Metrics (`P0`)**
  * **Requirement:** ORBIT MUST expose real-time scheduling metrics: queue depth by priority, dispatch latency, active concurrency by scope, starvation/wait times, and rejection counts.
  * **Acceptance Criteria:** (1) All metrics are readable via CLI/API and exported to the observability layer.
  * **Dependencies:** `REQ-DX-008`.

---

## 11. Shared State, Memory & Artifacts (`REQ-STA`)

* **`REQ-STA-001` — Scoped State Namespaces (`P0` / `P1`)**
  * **Requirement:** ORBIT MUST partition managed execution state into four distinct scopes with explicit lifecycle ownership:
    1. **Private Agent State:** Accessible only by the owning agent identity.
    2. **Task State:** Bound to a single task's execution lifetime (`P0`).
    3. **Workflow / Swarm State:** Shared across tasks belonging to the same workflow (`P1`).
    4. **Shared Project State:** Persistent cross-workflow structured state governed by explicit ACLs (`P1`).
  * **Acceptance Criteria:** (1) Tasks cannot read or write outside their authorized scope. (2) Temporary task state is cleanly distinguishable from persistent shared state.
  * **Dependencies:** `REQ-SEC-002`.

* **`REQ-STA-002` — Explicit Ownership & Read/Write ACLs (`P1`)**
  * **Requirement:** Every shared state namespace or key MUST declare an owner and explicit reader/writer capability rules enforced by ORBIT on every access.
  * **Acceptance Criteria:** (1) Read-only grantees attempting a write are denied and audited. (2) Unlisted agents receive default-deny errors.
  * **Dependencies:** `REQ-SEC-002`, `REQ-SEC-008`.

* **`REQ-STA-003` — Monotonic Versioning & State History (`P1`)**
  * **Requirement:** Every managed shared-state object MUST carry a strictly increasing monotonic version integer incremented on every committed mutation, with version metadata returned on every read and write.
  * **Acceptance Criteria:** (1) Concurrent reads observe a consistent committed snapshot and exact version number. (2) Version numbers never decrease or repeat for a given key.
  * **Dependencies:** `REQ-TXN-002`.

* **`REQ-STA-004` — Immutable Content-Addressed Artifacts (`P1`)**
  * **Requirement:** ORBIT MUST provide an immutable, content-addressed artifact interface for large structured/binary payloads (documents, datasets, code diffs, reports) so agents exchange compact references rather than embedding large blobs in state records or prompt context.
  * **Acceptance Criteria:** (1) Writing an artifact returns a verifiable content digest reference. (2) Artifacts are immutable once committed and subject to scope ACLs.
  * **Dependencies:** `REQ-STA-001`, `REQ-SEC-002`.

* **`REQ-STA-005` — State Change Subscriptions (Watchers) (`P2`)**
  * **Requirement:** ORBIT SHOULD allow tasks or workflows to subscribe to state-key version changes so agents react to updates without busy-polling loops.
  * **Acceptance Criteria:** (1) Subscribed consumers receive ordered version-change notifications upon committed mutations.
  * **Dependencies:** `REQ-STA-003`, `REQ-TSK-008`.

* **`REQ-STA-006` — State Expiration & Cleanup (`P1`)**
  * **Requirement:** ORBIT MUST support configurable TTLs and retention policies for temporary execution state and expired artifacts, reclaiming storage safely without deleting active or audited records prematurely.
  * **Acceptance Criteria:** (1) Expired ephemeral state is no longer returned on reads and is cleaned up per retention policy. (2) Active workflow state is protected from premature garbage collection.
  * **Dependencies:** `REQ-STA-001`.

---

## 12. Transaction Management & External Side Effects (`REQ-TXN`)

ORBIT draws a strict semantic boundary between **internal managed state** (where ACID atomicity and rollback apply) and **external side effects** (where third-party systems cannot be universally rolled back).

* **`REQ-TXN-001` — Atomic Internal State Transactions (`P1`)**
  * **Requirement:** ORBIT MUST support atomic commit/rollback boundaries for multi-key mutations within ORBIT's managed internal state: either all writes in a transaction commit together or none become visible.
  * **Acceptance Criteria:** (1) If any condition or version check fails inside an internal transaction, zero partial writes are visible to other agents. (2) Crashes before commit leave internal state cleanly rolled back.
  * **Dependencies:** `REQ-STA-003`.

* **`REQ-TXN-002` — Optimistic Concurrency Control & Conflict Detection (`P1`)**
  * **Requirement:** Writes to shared state MUST supply an `expected_version` (unless the key's explicit policy allows lock-based or append-only writes). When two agents concurrently modify the same shared object, ORBIT MUST detect the version mismatch (`expected_version != current_version`) rather than silently performing last-write-wins.
  * **Acceptance Criteria:** (1) When 50 concurrent agents read version $V$ and attempt writes expecting $V$, exactly one succeeds (advancing to $V+1$) and 49 trigger deterministic conflict handling. (2) Zero lost updates occur.
  * **Dependencies:** `REQ-STA-003`.

* **`REQ-TXN-003` — Configurable Conflict-Resolution Policies & Conflict Ledger (`P1`)**
  * **Requirement:** Every shared state key MUST specify a deterministic conflict-resolution policy executed upon collision:
    * `REJECT_STALE`: Reject write with current version so the agent re-reads and decides.
    * `SERIALIZE_QUEUE`: Queue compatible operations sequentially.
    * `EXCLUSIVE_LOCK`: Require an active TTL lease (`REQ-TSK-007`) before permitting writes.
    * `STRUCTURED_MERGE`: Apply deterministic, commutative merge rules (e.g., append-only lists/sets).
    * `ESCALATE`: Pause the conflicting write and route both versions to a supervisor agent or human reviewer.
    Every detected conflict MUST be recorded in an auditable conflict event log.
  * **Acceptance Criteria:** (1) Each configured policy behaves deterministically under automated race tests. (2) Every conflict emits an audit event containing conflicting task IDs, base version, and resolution outcome.
  * **Dependencies:** `REQ-TXN-002`, `REQ-TSK-007`, `REQ-REP-001`.

* **`REQ-TXN-004` — Explicit External Side-Effect Ledger (`P0`)**
  * **Requirement:** Every mutating external tool/API call registered through ORBIT MUST be tracked in a durable side-effect ledger with a unique `effect_id`, caller/generated `idempotency_key`, capability tag, and explicit status lifecycle:
    * `PENDING` / `IN_FLIGHT`: Dispatched or about to dispatch to external system.
    * `SUCCEEDED`: Confirmed completed with recorded receipt/output.
    * `FAILED_SAFE`: Confirmed failed prior to external mutation; safe to retry.
    * `OUTCOME_UNKNOWN`: Worker crashed, timed out, or lost connectivity while `IN_FLIGHT`; external state is uncertain.
  * **Acceptance Criteria:** (1) `IN_FLIGHT` is durably persisted *before* the external call leaves the gateway. (2) Duplicate calls with an already-`SUCCEEDED` `idempotency_key` return the cached receipt without re-invoking the external API. (3) No external effect is ever falsely promised as rollbackable.
  * **Dependencies:** `REQ-TSK-003`, `REQ-REC-005`.

* **`REQ-TXN-005` — Partial Failure Semantics (`P1`)**
  * **Requirement:** When a task combines committed external side effects with a later failure, ORBIT MUST preserve the exact record of which external effects succeeded, which failed safely, and which remain unknown, surfacing compensating-action hooks if registered rather than masking partial completion.
  * **Acceptance Criteria:** (1) Post-failure inspection reports exact per-effect statuses. (2) Already-succeeded effects are never blindly re-executed on task retry.
  * **Dependencies:** `REQ-TXN-004`, `REQ-REC-005`.

---

## 13. Resource, Budget & Rate-Limit Governance (`REQ-RES`)

* **`REQ-RES-001` — Hierarchical Budget Ceilings (`P0`)**
  * **Requirement:** ORBIT MUST enforce nested resource budgets across three scopes—**Global Fleet → Workflow → Task/Agent**—covering `max_usd`, `max_input_tokens`, `max_output_tokens`, `max_model_calls`, `max_tool_calls`, and `max_runtime_seconds`.
  * **Acceptance Criteria:** (1) Exhausting *any* parent or local tier halts further guarded operations for affected tasks. (2) Exact consumed and remaining budgets are attributable per task, agent, and workflow.
  * **Dependencies:** `REQ-TSK-003`.

* **`REQ-RES-002` — Atomic Pre-Reservation (Zero Overshoot) (`P0`)**
  * **Requirement:** Before dispatching a billable LLM or metered tool call, ORBIT MUST atomically reserve the maximum estimated cost across Agent, Workflow, and Fleet budgets, settling actual cost and refunding unused reservation upon completion.
  * **Acceptance Criteria:** (1) Under 100 concurrent agents racing against a shared `$1.00` workflow cap, total committed spend MUST NEVER exceed `$1.00` (`0.00` budget overshoot). (2) Denied calls receive a structured `BUDGET_EXCEEDED` error and transition the task per policy.
  * **Dependencies:** `REQ-RES-001`.

* **`REQ-RES-003` — Centralized Provider Rate-Limit Shaping (TPM/RPM) (`P0` / `P1`)**
  * **Requirement:** ORBIT MUST maintain centralized rate-limit shapers (Requests Per Minute and Tokens Per Minute) per model provider/endpoint across all concurrent agents, pacing outbound requests in priority/fair-share order to prevent `429` burst cascades.
  * **Acceptance Criteria:** (1) 100 concurrent agents sharing a capped provider limit complete with near-zero `429` rejections and without retry storms. (2) Higher-priority tasks acquire rate-limit tokens ahead of lower-priority tasks.
  * **Dependencies:** `REQ-TSK-003`, `REQ-SCH-002`.

* **`REQ-RES-004` — Multi-Key & Fallback Provider Routing (`P2`)**
  * **Requirement:** ORBIT SHOULD support spreading outbound inference traffic across multiple configured provider credentials or approved fallback models when primary endpoints throttle or degrade.
  * **Acceptance Criteria:** (1) Fallback occurs only to models explicitly authorized in the task's capabilities. (2) Actual model used is recorded in the event journal and budget ledger.
  * **Dependencies:** `REQ-RES-003`, `REQ-SEC-002`.

* **`REQ-RES-005` — Soft Budget Warnings & Dynamic Reallocation (`P1` / `P2`)**
  * **Requirement:** ORBIT MUST emit configurable soft warning events (e.g., at 80% utilization) prior to hard termination (`P1`) and SHOULD allow authorized supervisors to reallocate unused budget within the same workflow cap without exceeding the parent ceiling (`P2`).
  * **Acceptance Criteria:** (1) Warning events fire once per configured threshold crossing. (2) Reallocation never increases the enclosing workflow or fleet cap.
  * **Dependencies:** `REQ-RES-001`, `REQ-REP-001`.

* **`REQ-RES-006` — Loop & Spiral Circuit Breakers (`P0`)**
  * **Requirement:** ORBIT MUST detect degenerate execution loops (e.g., $N$ consecutive identical model/tool calls, excessive error velocity, or abnormal spend rate) and trip an out-of-band circuit breaker to pause or fail the task.
  * **Acceptance Criteria:** (1) A deliberately looping test agent is halted automatically before exhausting its full budget and logs a `CIRCUIT_BREAKER_TRIPPED` event.
  * **Dependencies:** `REQ-TSK-003`, `REQ-RES-001`.

* **`REQ-RES-007` — OS & Sandbox Compute Quotas (`P1`)**
  * **Requirement:** Where supported by the configured worker environment, ORBIT MUST enforce CPU, memory, and ephemeral disk limits per isolated worker/sandbox, explicitly distinguishing runtime-enforced limits from OS/container-enforced limits.
  * **Acceptance Criteria:** (1) An agent exceeding its memory cap in an isolated sandbox is terminated without crashing the ORBIT kernel or sibling tasks.
  * **Dependencies:** `REQ-SEC-007`.

---

## 14. Permissions, Capabilities & Security (`REQ-SEC`)

* **`REQ-SEC-001` — Verifiable Agent & Task Identity (`P0`)**
  * **Requirement:** Every running execution attempt MUST authenticate to ORBIT using a short-lived, cryptographically verifiable, task-and-epoch-scoped token issued by the runtime.
  * **Acceptance Criteria:** (1) Unauthenticated or forged requests to the gateway or control API are rejected. (2) Expired or revoked task tokens fail immediately.
  * **Dependencies:** `REQ-TSK-002`.

* **`REQ-SEC-002` — Default-Deny Capability-Based Permissions (`P0`)**
  * **Requirement:** Agents MUST start with zero implicit permissions. Every model call, tool/MCP invocation, state scope access, filesystem path, network destination, and IPC channel MUST require an explicit, least-privilege capability grant (e.g., `llm:model-x`, `mcp:server.tool`, `fs.read:/dir/*`, `net.egress:api.example.com`, `state.write:wf.results`).
  * **Acceptance Criteria:** (1) Any operation lacking a matching active capability is denied out-of-band before execution. (2) Wildcard grants are disallowed unless explicitly enabled by policy.
  * **Dependencies:** `REQ-SEC-001`, `REQ-TSK-003`.

* **`REQ-SEC-003` — Secret Vault & Credential Isolation (`P0`)**
  * **Requirement:** Raw provider API keys, database credentials, and external OAuth tokens MUST be held exclusively inside ORBIT's gateway/vault boundary and injected at request time; agent worker processes MUST NEVER receive raw external secrets in environment variables, files, or prompts.
  * **Acceptance Criteria:** (1) Inspecting a worker's environment variables and filesystem yields zero raw LLM or external service API keys. (2) Gateway responses redact leaked secret patterns before returning to workers.
  * **Dependencies:** `REQ-TSK-003`, `REQ-SEC-001`.

* **`REQ-SEC-004` — Attenuated Capability Delegation (`P1`)**
  * **Requirement:** When a parent task spawns child tasks, every capability granted to a child MUST be a strict subset of the parent's active capabilities (`child_caps ⊆ parent_caps`).
  * **Acceptance Criteria:** (1) Any attempt by a prompt-injected or buggy parent agent to spawn a child with escalated permissions is rejected and logged as a security violation.
  * **Dependencies:** `REQ-TSK-006`, `REQ-SEC-002`.

* **`REQ-SEC-005` — Capability Expiry & Live Revocation (`P1`)**
  * **Requirement:** Capability grants MUST automatically expire upon task completion/cancellation and support immediate live revocation mid-run by an administrator or policy engine.
  * **Acceptance Criteria:** (1) Revoking `email.send` on a running task causes the very next `email.send` attempt to fail immediately without restarting the kernel.
  * **Dependencies:** `REQ-SEC-002`.

* **`REQ-SEC-006` — Input/Output Schema & MCP Scope Mediation (`P0` / `P1`)**
  * **Requirement:** ORBIT's gateway MUST validate tool and MCP arguments against declared schemas before external dispatch (`P0`) and enforce per-task tool/scope filtering across connected MCP servers (`P1`).
  * **Acceptance Criteria:** (1) Malformed or path-traversal arguments (e.g., `../../etc/passwd` outside `fs.read:/workspace/*`) are blocked before reaching tools. (2) An agent querying an MCP server only sees and invokes tools authorized by its task grants.
  * **Dependencies:** `REQ-TSK-003`, `REQ-SEC-002`.

* **`REQ-SEC-007` — Tiered Worker & Tool Isolation Boundaries (`P0` / `P1`)**
  * **Requirement:** ORBIT MUST isolate agent execution from the kernel process (`P0`) and support configurable isolation tiers so lightweight I/O agents can execute densely in multiplexed worker processes while untrusted code execution or high-risk tools run inside OS/container sandboxes with direct outbound internet egress blocked (`P1`).
  * **Acceptance Criteria:** (1) A crashing or panicking agent process cannot crash the ORBIT kernel. (2) Inside a network-restricted sandbox tier, direct outbound connections bypassing the ORBIT gateway fail.
  * **Dependencies:** `REQ-RES-007`.

* **`REQ-SEC-008` — Immutable Security Audit Log (`P0`)**
  * **Requirement:** Every capability grant, allow/deny decision, revocation, secret-access event, and blocked egress attempt MUST be recorded in the append-only audit log with timestamp, `task_id`, `attempt_epoch`, actor, and decision reason.
  * **Acceptance Criteria:** (1) Adversarial security tests produce 100% corresponding denial entries in the audit log. (2) Agents possess no capability to modify or delete audit records.
  * **Dependencies:** `REQ-REP-001`.

---

## 15. Failure Recovery & Resilience (`REQ-REC`)

### Canonical Failure-Response Matrix

| Failure Scenario | Recoverable Automatically? | Required Observable Runtime Behavior |
| :--- | :--- | :--- |
| **Agent process crashes (`SIGKILL`/OOM/panic)** | Yes (if within retry & checkpoint rules) | Detect via worker exit/heartbeat timeout, record failure event, bump `attempt_epoch`, restore from last valid checkpoint on healthy worker. |
| **ORBIT runtime crashes/restarts** | Yes | Reload all non-terminal tasks from durable store, reconcile active worker leases, transition interrupted running tasks to `RECOVERING`. |
| **Task wall-clock timeout** | Policy-dependent | Send cancel signal → escalate to hard kill → mark `FAILED` (timeout) or retry if policy permits. |
| **Worker network interruption / freeze** | Yes (with fencing) | Lease expires → reassign to fresh worker with `epoch + 1` → reject all late writes from frozen zombie worker (`StaleEpoch`). |
| **Upstream dependency failure** | Policy-dependent | Execute configured downstream policy (`FAIL_FAST`, `CANCEL_DOWNSTREAM`, or `CONTINUE_WITH_ERROR`) and notify barriers. |
| **Duplicate task submission** | N/A (Prevented) | Apply idempotency key rules (`REQ-TSK-001`) and return original `task_id`. |
| **External API / provider failure** | Conditional | If `FAILED_SAFE`, apply bounded backoff retry; if connectivity dropped mid-call, mark `OUTCOME_UNKNOWN` and prohibit blind retry. |
| **Corrupted or version-incompatible checkpoint** | No (Fail safely) | Reject unsafe resume, preserve corrupted artifact for inspection, transition task to `FAILED` with explicit diagnostic code. |

### Recovery Functional Requirements

* **`REQ-REC-001` — Worker Heartbeats & Failure Detection (`P0`)**
  * **Requirement:** Workers MUST renew active execution leases via periodic heartbeats; if a lease expires without renewal, ORBIT MUST mark the worker unhealthy, release its held resource leases, and transition its active tasks to `RECOVERING`.
  * **Acceptance Criteria:** (1) Killing a worker with `SIGKILL` is detected within the configured lease timeout window. (2) No task remains stuck in `RUNNING` indefinitely after worker loss.
  * **Dependencies:** `REQ-TSK-002`, `REQ-TSK-007`.

* **`REQ-REC-002` — Fencing Epochs (Zombie Worker Prevention) (`P0`)**
  * **Requirement:** Every task dispatch or recovery attempt MUST increment a monotonic `attempt_epoch`. Every state write, checkpoint commit, gateway call, or task completion MUST carry `(task_id, attempt_epoch)`; ORBIT MUST reject any request where `epoch < current_epoch`.
  * **Acceptance Criteria:** (1) A paused/frozen worker resuming after failover cannot overwrite checkpoints, shared state, or final task status (`StaleEpoch` error returned and audited).
  * **Dependencies:** `REQ-TSK-002`, `REQ-REC-001`.

* **`REQ-REC-003` — Durable Step Checkpointing & Zero-Cost LLM Replay (`P0`)**
  * **Requirement:** ORBIT MUST persist completed pure step outputs and recorded LLM gateway responses as durable checkpoints. Upon crash recovery, a replacement worker MUST replay already-committed steps and LLM responses from durable storage without re-invoking live LLM providers.
  * **Acceptance Criteria:** (1) Killing a worker after step 2 of a 4-step pipeline and recovering on a new worker incurs **$0.00 additional LLM token cost** for steps 1–2 and produces the identical final output as an uninterrupted run.
  * **Dependencies:** `REQ-TSK-003`, `REQ-REP-002`.

* **`REQ-REC-004` — Checkpoint Integrity & Schema Version Validation (`P0`)**
  * **Requirement:** Every checkpoint MUST carry an integrity checksum and `schema_version` / agent compatibility metadata. Before resuming a task, ORBIT MUST verify integrity and compatibility, failing safely if data is corrupted or incompatible with the current code version.
  * **Acceptance Criteria:** (1) Injecting corrupted checkpoint bytes or bumping an incompatible schema version causes deterministic recovery rejection (`CHECKPOINT_INCOMPATIBLE` / `CHECKPOINT_CORRUPT`) rather than silent deserialization failure.
  * **Dependencies:** `REQ-REC-003`, `REQ-LFC-001`.

* **`REQ-REC-005` — Safe `OUTCOME_UNKNOWN` Reconciliation & Human Escalation (`P0`)**
  * **Requirement:** When a task recovers with an external side effect marked `OUTCOME_UNKNOWN`, ORBIT MUST NOT automatically re-execute the effect. Instead, ORBIT MUST (a) invoke a developer-registered read-only provider `reconcile` hook if available to resolve status to `SUCCEEDED` or `FAILED_SAFE`, or (b) transition the task to `PAUSED` awaiting explicit human operator resolution (`approve_succeeded`, `approve_retry`, or `cancel`).
  * **Acceptance Criteria:** (1) Killing a worker mid-external-call results in **0 silent duplicate calls** to the mock external API. (2) Providing a reconciler resolves state automatically; omitting a reconciler pauses the task cleanly until operator decision via CLI/API.
  * **Dependencies:** `REQ-TXN-004`, `REQ-DX-006`.

* **`REQ-REC-006` — Bounded Retry Policies & Backoff (`P0`)**
  * **Requirement:** ORBIT MUST enforce configurable retry policies (max attempts, exponential backoff with jitter, retryable vs. non-retryable error classes) on tasks and safe external calls, preventing infinite crash-restart loops.
  * **Acceptance Criteria:** (1) Non-retryable errors (`BUDGET_EXCEEDED`, `CAPABILITY_DENIED`, `CHECKPOINT_INCOMPATIBLE`) fail immediately without retries. (2) Exhausting max retries transitions the task to terminal `FAILED`.
  * **Dependencies:** `REQ-TSK-002`.

* **`REQ-REC-007` — Runtime Crash Recovery (`P0`)**
  * **Requirement:** If the ORBIT runtime process itself terminates unexpectedly and restarts, it MUST recover all persisted agent registrations, workflows, non-terminal tasks, budgets, checkpoints, and effect ledgers from durable storage without data loss.
  * **Acceptance Criteria:** (1) Killing and restarting the runtime mid-workflow preserves all previously committed state and resumes eligible tasks cleanly.
  * **Dependencies:** Durable-First Invariant.

* **`REQ-REC-008` — Workflow Supervision Policies (`P1`)**
  * **Requirement:** Workflows MUST support configurable failure-containment policies (e.g., `ISOLATE_FAILED_BRANCH`, `FAIL_WORKFLOW`, `RESTART_SUBTREE`) inspired by process supervision trees so one crashing agent does not unpredictably corrupt sibling agents.
  * **Acceptance Criteria:** (1) Under `ISOLATE_FAILED_BRANCH`, a failing worker branch terminates cleanly while unrelated branches finish and quorum barriers evaluate accurately.
  * **Dependencies:** `REQ-TSK-004`, `REQ-TSK-005`.

---

## 16. Reproducibility & Execution History (`REQ-REP`)

* **`REQ-REP-001` — Append-Only Causal Event Journal (`P0`)**
  * **Requirement:** ORBIT MUST record an immutable, monotonically sequenced event journal capturing every lifecycle transition, scheduling dispatch, budget check/warning, capability decision, state mutation/conflict, barrier wait/release, external effect state change, crash, and recovery.
  * **Acceptance Criteria:** (1) Every completed or failed task has a gapless, causally linked event sequence (`workflow_id`, `task_id`, `parent_task_id`, `attempt_epoch`). (2) Events cannot be overwritten or deleted by agents.
  * **Dependencies:** Persistent Store.

* **`REQ-REP-002` — External Input, Model & Tool Response Recording (`P0`)**
  * **Requirement:** ORBIT MUST capture task inputs, recorded LLM request/response envelopes (including model ID, parameters, token counts, and outputs), and recorded tool inputs/outputs with configurable redaction and opt-in prompt-body controls for PII compliance.
  * **Acceptance Criteria:** (1) Recorded envelopes contain sufficient metadata to reconstruct runtime decisions and resource bills. (2) Enabling PII-redaction mode strips configured sensitive fields before persistence while preserving hashes and structural traces.
  * **Dependencies:** `REQ-TSK-003`, `REQ-REP-001`.

* **`REQ-REP-003` — Deterministic Recorded-Input Replay (`P1`)**
  * **Requirement:** ORBIT MUST provide a replay mode that re-executes a recorded workflow/task using captured external inputs, recorded LLM responses, and recorded tool responses—making **zero live external LLM or tool calls**—to reproduce runtime state transitions and debug logic bugs.
  * **Acceptance Criteria:** (1) Replaying a completed 50-step multi-agent workflow executes with `0` outbound external network calls. (2) Replaying unchanged agent code reproduces identical internal state transitions; code divergence is flagged explicitly as a replay mismatch.
  * **Dependencies:** `REQ-REP-002`, `REQ-REC-003`.

* **`REQ-REP-004` — State Snapshots & Fork Debugging (`P2`)**
  * **Requirement:** ORBIT SHOULD allow developers to inspect durable state snapshots at any past checkpoint boundary and fork a new sandboxed test execution from that exact checkpoint without re-running prior steps or mutating the original run.
  * **Acceptance Criteria:** (1) Forking from checkpoint $N$ creates a new `task_id` linked to the parent checkpoint while leaving the original run immutable.
  * **Dependencies:** `REQ-REC-003`, `REQ-REP-001`.

* **`REQ-REP-005` — Explicit Replay Limitation Transparency (`P0`)**
  * **Requirement:** All replay outputs and tooling MUST explicitly report whether an execution ran in `LIVE`, `RECORDED_REPLAY`, or `HYBRID_FORK` mode, and MUST document that fresh live LLM calls are non-deterministic and external third-party state is not rolled back by replay.
  * **Acceptance Criteria:** (1) Event journals and CLI trace headers unambiguously tag execution mode.
  * **Dependencies:** `REQ-REP-003`.

---

# Part 3 — Developer Experience

## 17. Developer Experience Philosophy

ORBIT MUST support **progressive adoption** so teams never face an all-or-nothing rewrite:
1. **Level 1 — 5-Minute Gateway Wedge (`P0`):** Developers start the local runtime and point their existing agent's LLM base URL and MCP endpoints at ORBIT to immediately gain hard spend ceilings, global TPM/RPM shaping, secret isolation, and CLI flight-recorder traces.
2. **Level 2 — Durable Primitives (`P0`):** Developers wrap key stages in explicit SDK primitives (`step`, `llm`, `effect` with optional `reconcile`) to gain `$0` crash replay and `OUTCOME_UNKNOWN` protection.
3. **Level 3 — Multi-Agent Fleet Coordination (`P1`):** Developers adopt DAGs, quorum barriers, TTL leases, versioned shared state, and typed mailboxes to scale reliably to 100+ synchronized agents.

## 18. SDK & API Requirements (`REQ-DX-001` – `REQ-DX-004`)

* **`REQ-DX-001` — Language-Neutral Core Contract (`P0`):** All runtime operations (registration, submission, checkpoints, effects, state, barriers, leases, events, approvals) MUST be defined through a versioned, language-neutral API contract with zero Python-specific serialization assumptions.
* **`REQ-DX-002` — First-Class Python SDK (`P0`):** ORBIT MUST provide an ergonomic Python SDK supporting agent registration, task submission, context primitives (`step`, `llm`, `effect`, `state`, `lease`, `barrier`, `send`), structured error types, and both sync/async patterns.
* **`REQ-DX-003` — Drop-In Standards & Framework Interop (`P0` / `P1`):** The gateway MUST expose drop-in HTTP compatibility for major LLM client SDKs (`P0`), proxy standard MCP tool servers (`P1`), and offer thin adapter wrappers for existing frameworks (e.g., LangGraph, raw LLM loops, A2A handoffs) (`P2`).
* **`REQ-DX-004` — Second-Language Portability Validation (`P2`):** A minimal TypeScript client MUST execute the full core lifecycle (register, submit, checkpoint, recover, inspect) against the unmodified ORBIT runtime to prove language independence.

## 19. CLI Requirements (`REQ-DX-005` – `REQ-DX-007`)

* **`REQ-DX-005` — Runtime & Configuration Management (`P0`):** CLI MUST provide single-command local startup, status check, shutdown, agent listing, and declarative configuration loading (e.g., `orbit up`, `orbit status`, `orbit agents list`, `orbit kill <task_id>`).
* **`REQ-DX-006` — Execution Inspection & Human Approval (`P0`):** CLI MUST provide `orbit trace <task_id>` (showing chronological steps, token/USD spend, rate-limit waits, blocked permissions, conflicts, and recovery events) and `orbit approve <effect_id|conflict_id>` to resolve paused `OUTCOME_UNKNOWN` or escalated conflicts.
* **`REQ-DX-007` — Live Fleet Monitor & Replay Commands (`P1`):** CLI MUST provide a live terminal fleet view (`orbit top` showing active/queued tasks, provider TPM/RPM utilization, burn rate, and blocked barriers) and `orbit replay <task_id>` for recorded-input debugging.

## 20. Observability & Monitoring (`REQ-DX-008` – `REQ-DX-009`)

* **`REQ-DX-008` — Structured Logs & Runtime Metrics (`P0`):** ORBIT MUST emit structured machine-readable logs and core runtime metrics (scheduling latency, active concurrency, token/USD burn rate, provider wait time, recovery counts, conflict counts, capability denials).
* **`REQ-DX-009` — OpenTelemetry GenAI Trace Export (`P1`):** ORBIT MUST export distributed traces adhering to OpenTelemetry GenAI semantic conventions linking workflows, parent/child agent invocations, model calls, tool executions, and recovery attempts to external observability backends.

---

## 20A. Intelligent Multi-Model Orchestration & Planning Engine (`REQ-PLN`)

ORBIT treats the **Planning LLM as an untrusted proposer** and the **Rust kernel (`orbitd`) as the sole execution authority**. The Planning Engine proposes structured plans; the kernel validates, budgets, authorizes, schedules, executes, recovers, and audits them.

* **`REQ-PLN-001` — Configurable Planner Modes (`P1`)**
  * **Requirement:** ORBIT MUST support three planner configurations: `automatic` (router selects the best available planning model), `fixed` (user pins a specific registered model), and `fallback` (ordered list of planning models tried on unavailability or schema failure).
  * **Acceptance Criteria:** (1) Switching planner mode requires configuration only and zero agent code changes. (2) Fallback mode transitions deterministically to the next configured planner on timeout/outage and logs the fallback event.
  * **Dependencies:** `REQ-PLN-003`, `REQ-RES-001`.

* **`REQ-PLN-002` — Prompt Decomposition & Kernel-Validated DAGs (`P1`)**
  * **Requirement:** Given a single user prompt and policy constraints, the Planning Engine MUST output a schema-validated `PlanProposal` containing structured tasks, explicit DAG dependency edges, required capabilities, and model-selection hints. The Rust kernel MUST validate DAG acyclicity, capability ceilings, and budget bounds before admitting any task to `QUEUED`.
  * **Acceptance Criteria:** (1) Malformed, cyclic, or capability-escalating plans are rejected before any worker executes. (2) High-risk plans can be gated behind `PAUSED` human approval (`orbit approve`) per policy.
  * **Dependencies:** `REQ-TSK-004`, `REQ-SEC-002`, `REQ-RES-001`.

* **`REQ-PLN-003` — Policy-Driven Model Router (`P1`)**
  * **Requirement:** ORBIT's Model Router MUST select registered models per task based on required capabilities (reasoning, coding, vision, tool calling), live provider availability/circuit-breaker health, context window limits, fixed-point cost (`NanoUsd`), latency tier, and user routing policies—never silently downgrading below a task's minimum quality tier.
  * **Acceptance Criteria:** (1) Tasks exceeding a model's context window or lacking required tool-calling support are never routed to that model. (2) Every routing decision and fallback is recorded in the causal event journal.
  * **Dependencies:** `REQ-RES-003`, `REQ-SEC-002`.

* **`REQ-PLN-004` — Artifact-Backed Shared Context Builder (`P1`)**
  * **Requirement:** To share research outputs and project context across heterogeneous models without forwarding entire conversation histories, the Context Builder MUST assemble bounded, relevance-filtered `ContextPack` payloads referencing immutable content-addressed `Artifact` digests from the Artifact Store.
  * **Acceptance Criteria:** (1) Downstream tasks on Model B receive only declared upstream artifact summaries/digests within Model B's context budget, not Model A's raw chat transcript. (2) Token reduction vs. naive full-transcript forwarding is measurable via usage telemetry.
  * **Dependencies:** `REQ-STA-004`, `REQ-REP-002`.

* **`REQ-PLN-005` — Bounded Replanning & Failure Coordination (`P1` / `P2`)**
  * **Requirement:** When a task fails terminally or fails verification, the Orchestrator MUST distinguish worker crashes (handled by `attempt_epoch` recovery without replanning) from semantic/task failures, invoking the Planning Engine for bounded replanning up to configured `max_replans` and `Workflow` budget ceilings.
  * **Acceptance Criteria:** (1) Planning and replanning LLM calls are metered and pre-reserved against the Workflow budget (`0.00` overshoot). (2) Exceeding `max_replans` terminates the workflow deterministically with `FAILED` or escalates to `PAUSED`.
  * **Dependencies:** `REQ-REC-002`, `REQ-RES-002`.

* **`REQ-PLN-006` — Verification Engine (`P1` / `P2`)**
  * **Requirement:** Before marking a planned workflow `COMPLETED`, the Verification Engine MUST evaluate final and intermediate outputs against declared acceptance checks (JSON schema validation, invariant assertions, and optional LLM-as-judge rubric verification), emitting a structured `VerificationVerdict` (`PASS`, `RETRY_TASK`, `REPLAN`, or `ESCALATE`).
  * **Acceptance Criteria:** (1) Verification checks are metered, audited, and persisted as causal events. (2) Failed verification never silently marks a workflow `COMPLETED`.
  * **Dependencies:** `REQ-PLN-002`, `REQ-REP-001`.

---

# Part 4 — Quality and Delivery Expectations

## 21. Non-Functional Requirements (`NFR`)

Numeric latency and throughput ceilings that depend on empirical measurement are explicitly marked `TARGET_TBD_POST_BASELINE` until the local benchmark harness establishes reproducible baselines on the reference hardware (16 GB RAM, 4–8 core CPU, SSD, no GPU).

| ID | Category | Requirement | Target / Invariant |
| :--- | :--- | :--- | :--- |
| **NFR-001** | **Performance** | Local gateway syscall and scheduling dispatch overhead must remain low enough not to bottleneck LLM/tool I/O. | Median local gateway overhead `< 5 ms` (initial hypothesis; finalize post-baseline). Scheduling latency: `TARGET_TBD_POST_BASELINE`. |
| **NFR-002** | **Scalability** | Single-machine runtime must reliably execute 10 concurrent agents in MVP and 100+ lightweight I/O-bound concurrent agents in v1.0. | 100+ concurrent async agents locally within `<= 1.5 GB` total runtime+worker RAM; 500–1,000+ agents in server/cluster benchmarks. |
| **NFR-003** | **Reliability** | Crash recovery must never silently duplicate tracked external side effects or lose committed transitions. | `0` silent duplicate external side effects under chaos `SIGKILL` tests; `0.00` budget overshoot; `100%` committed state survival across runtime restarts. |
| **NFR-004** | **Security** | Capability enforcement and secret isolation must hold under adversarial prompt/tool inputs. | `100%` out-of-band denial of unauthorized capabilities, attenuated escalation attempts, and zero raw API keys exposed to workers. |
| **NFR-005** | **Consistency** | Concurrent shared-state mutations must never silently drop updates. | `100%` stale-write detection under 50-agent concurrent race tests; `0` zombie worker writes accepted after epoch increment. |
| **NFR-006** | **Resource Efficiency** | Waiting/blocked agents (`WAITING_SYNC`, `PAUSED`, or waiting on network I/O) must decouple durable identity from heavy OS process memory. | Zero active execution slots held by `WAITING_SYNC` tasks; idle overhead `TARGET_TBD_POST_BASELINE`. |
| **NFR-007** | **Observability** | Every state transition, policy decision, budget event, and recovery decision must be captured durably. | `100%` event completeness on audited execution paths; zero silent drops. |
| **NFR-008** | **Portability** | Core runtime must run locally without mandatory cloud services or GPUs. | Supported on Linux and macOS (Windows/WSL2 supported for local dev); zero cloud lock-in. |
| **NFR-009** | **Maintainability** | Core domain invariants (FSM, budgets, capabilities, conflicts) must be cleanly isolated from transport and storage layers for fast deterministic testing. | Pure core unit + property-based test coverage for all legal/illegal FSM transitions and budget math. |

## 22. Testing & Acceptance Criteria

No milestone is complete based on manual demos alone. Automated CI and chaos suites MUST verify:

1. **Lifecycle & Registration:** Valid/invalid agent registrations, version immutability, and exhaustive legal/illegal Task FSM transitions (property-tested).
2. **Idempotent Submission:** Concurrent duplicate task submissions collapse to a single task.
3. **Runtime Restart Durability:** Killing and restarting the ORBIT runtime preserves all committed state and resumes eligible tasks.
4. **Worker Crash Recovery (`SIGKILL` Chaos):** Random worker kills mid-step, mid-LLM call, and mid-effect pass with `0` duplicate external effects and `$0` re-spent tokens on completed steps.
5. **Zombie Worker Fencing:** Simulated frozen worker resuming after failover receives `StaleEpoch` on every write attempt.
6. **Checkpoint Validation:** Corrupted bytes and incompatible `schema_version` checkpoints are deterministically rejected.
7. **Atomic Budget Enforcement:** 100 concurrent agents racing against a small workflow USD cap produce `0.00` overshoot.
8. **Rate-Limit Shaping:** 100 concurrent agents hitting a capped local mock LLM endpoint complete without `429` retry storms.
9. **Adversarial Capability Containment:** Unauthorized tools, path traversal, live revocation, and child privilege-escalation attempts are 100% blocked and audited.
10. **Concurrent Shared-State Races:** 50 agents racing on shared keys trigger deterministic conflict policies with `0` silent overwrites.
11. **Barrier & Lease Resilience:** Quorum barriers release cleanly with 1 stalled agent; TTL leases auto-expire after holder `SIGKILL`.
12. **Zero-Network Replay:** Recorded 50-step multi-agent trace replays identically with outbound network disabled.

## 23. Deployment & Compatibility

* **Local Development Mode (`ORBIT Local`):** Single binary + embedded local durable store + local artifact directory; zero external servers required; boots in seconds on a 16 GB RAM laptop.
* **High-Concurrency Server Mode (`ORBIT Server`):** Single node paired with a multi-writer relational store and optional container sandboxing for 100–500 agents.
* **Future Distributed Mode (`ORBIT Cluster`):** Multiple stateless runtime replicas sharing durable state and object storage across remote tagged worker pools.
* **Ecosystem Standards:** OpenAI/Anthropic/Gemini HTTP LLM wire formats, Model Context Protocol (MCP), Agent-to-Agent (A2A) envelopes, and OpenTelemetry GenAI semantic conventions.

## 24. Risks, Constraints & High-Level Phasing

| Risk | Impact | Product-Level Mitigation |
| :--- | :--- | :--- |
| **Scope explosion delays usable release** | High | Sequence delivery around the 5-minute Gateway Wedge + Crash Recovery first before multi-agent shared state and distributed nodes. |
| **Indistinguishable from Temporal + Gateway glue** | High | Focus on unified agent-native primitives (atomic nested budgets + TPM shaping + attenuated capabilities + versioned multi-agent sync) and publish direct comparative benchmarks. |
| **LLM nondeterminism undermines trust in replay** | Medium | Enforce strict terminology separating `LIVE` runs from `RECORDED_REPLAY` and never claim identical fresh inference. |
| **External side-effect duplication** | High | Mandatory `OUTCOME_UNKNOWN` ledger state prohibiting blind retries without reconciliation or human sign-off. |
| **Protocol churn before semantics stabilize** | Medium | Keep core domain contracts minimal and versioned; validate with Python first, then TypeScript. |

**High-Level Delivery Sequence (Aligned with Adoption Wedge):**
* **Milestone 1 — Core FSM & Syscall Gateway:** Agent Registry, Task FSM, LLM/Tool Gateway, atomic nested budgets, global TPM/RPM shaper, capabilities/vault, event journal, CLI `trace`, thin Python SDK.
* **Milestone 2 — Durable Recovery (`ORBIT Local` Alpha):** Step checkpoints, `$0` recorded-LLM replay, `OUTCOME_UNKNOWN` effect ledger + reconciler + `orbit approve`, worker heartbeats, fencing epochs, `SIGKILL` chaos suite.
* **Milestone 3 — 100-Agent Swarm & Multi-Model Orchestration Engine (`ORBIT Swarm` Beta):** Fair-share DRR scheduler, DAGs, quorum barriers, TTL leases, versioned CAS blackboard + conflict policies, typed mailboxes/DLQ, MCP scope mediation, OTel export, `orbit top`, plus **CAP-012** (Planning Engine with `auto`/`fixed`/`fallback`, Model Router, Context Builder + Artifact Store, Orchestrator replanning, and Verification Engine).
* **Milestone 4 — Hardening & Ecosystem (`ORBIT v1.0`):** Tier-2 container isolation, TypeScript portability proof, framework adapters, comparative benchmark publication, visual identity & documentation site.

---

# Part 5 — Supporting Specifications

## 25. Terminology & Glossary

| Term | Canonical ORBIT Definition |
| :--- | :--- |
| **Agent** | An immutable, versioned blueprint (`agent_id`, `version`) declaring entrypoint, capability ceiling, default budgets, and schema compatibility—not a single execution run. |
| **Agent Instance / Process** | A runtime-managed execution identity instantiated from an Agent blueprint to perform work within configured isolation and quota boundaries. |
| **Workflow** | A top-level coordinated objective grouping one or more tasks (potentially across multiple agents) under a shared workflow budget, trace tree, and synchronization scope. |
| **Task** | A discrete, durable unit of work assigned to a registered Agent with specific inputs, overrides, dependencies, and lifecycle state. |
| **Execution Attempt** | A single run of a Task on a Worker; a Task may span multiple attempts across crashes or retries. |
| **Fencing Epoch (`attempt_epoch`)** | A monotonically increasing integer assigned to each Execution Attempt to reject stale mutations from frozen or partitioned workers. |
| **Worker** | A replaceable execution environment (async pool, subprocess, or container) that leases and runs Execution Attempts and reports heartbeats. |
| **Syscall Gateway** | The mandatory kernel boundary intercepting all external LLM inference and tool/MCP invocations for policy, secret injection, rate-shaping, and recording. |
| **Capability** | An explicit, scoped, revocable, expiring permission grant required to perform a governed action. |
| **Budget** | Enforceable quantitative limits (USD, tokens, calls, runtime, compute) applied hierarchically across Fleet, Workflow, and Task scopes. |
| **Checkpoint** | A durably persisted, checksummed, schema-versioned record of a completed pure step or recorded LLM response used to skip redundant work on recovery. |
| **External Effect** | A mutating interaction with a system outside ORBIT's transactional boundary, tracked via an `effect_id`, `idempotency_key`, and explicit uncertainty state (`OUTCOME_UNKNOWN`). |
| **Artifact** | An immutable, content-addressed binary or structured payload referenced by cryptographic digest across tasks and state scopes. |
| **Barrier** | A synchronization gate blocking a downstream task until a configured count/quorum of upstream tasks complete or a timeout elapses. |
| **Lease** | A time-bounded exclusive lock on a named logical resource that automatically expires if the holding Execution Attempt fails to renew it. |
| **Planning Engine** | Configurable subsystem (`automatic`, `fixed`, `fallback`) that invokes a Planning LLM through the Model Gateway to decompose a user prompt into a structured `PlanProposal` (task DAG, model hints, context bindings). |
| **Orchestrator** | Kernel component coordinating DAG execution, dispatching planned tasks, handling semantic failures via bounded replanning, and invoking the Verification Engine. |
| **Model Router** | Policy engine selecting registered models for tasks based on capabilities, availability, context limits, cost (`NanoUsd`), and user policies. |
| **Context Builder** | Component assembling bounded, task-specific `ContextPack` inputs from content-addressed Artifact Store references without forwarding full raw conversations. |
| **Verification Engine** | Subsystem validating task/workflow outputs via schema checks, deterministic assertions, or rubric evaluation before final completion. |

## 26. System Actors

* **Developer:** Registers agents, writes agent logic via SDK/adapters, submits workflows/tasks/prompts, defines reconcilers and budgets, inspects traces, and runs replays.
* **Planning LLM (Untrusted Proposer):** Proposes task DAGs, model selections, and context bindings for a user prompt; possesses zero direct execution, scheduling, or state-mutation authority.
* **Agent Process (Untrusted Workload):** Executes reasoning and tool calls inside a Worker; treated as fallible and potentially prompt-injected; possesses zero raw external credentials.
* **Runtime Operator / Administrator:** Configures fleet-wide budgets, provider keys in the secret vault, provider TPM/RPM limits, global security policies, and isolation tiers.
* **Human Reviewer:** Resolves `PAUSED` tasks requiring manual judgment (`OUTCOME_UNKNOWN` side effects without reconcilers, escalated state conflicts, or gated high-risk capabilities).
* **Worker Environment:** Replaceable compute host executing agent attempts under lease heartbeats.
* **External Provider / MCP Server:** Third-party LLM endpoint, tool server, database, or API accessed strictly via the Syscall Gateway.

## 27. Execution State Machine

### Canonical Task States
`CREATED`, `QUEUED`, `RUNNING`, `WAITING_SYNC`, `PAUSED`, `RECOVERING`, `COMPLETED` *(terminal)*, `FAILED` *(terminal)*, `CANCELLED` *(terminal)*.

### Legal State Transition Table

| From State | To State | Trigger / Condition | Epoch Behavior |
| :--- | :--- | :--- | :--- |
| `CREATED` | `QUEUED` | Admission, capability ceiling, DAG acyclicity, and initial budget checks pass | `epoch = 0` |
| `CREATED` | `FAILED` | Validation, policy, or schema check rejected | Terminal |
| `QUEUED` | `RUNNING` | Scheduler dispatches task to healthy matching worker | **`epoch += 1`** |
| `QUEUED` | `CANCELLED` | Cancellation requested prior to dispatch | Terminal |
| `RUNNING` | `WAITING_SYNC` | Task blocks on DAG dependency, barrier, lease, or mailbox wait | Worker slot released |
| `RUNNING` | `PAUSED` | `OUTCOME_UNKNOWN` escalation, conflict escalation, human gate, or cooperative preemption | Worker slot released |
| `RUNNING` | `RECOVERING` | Worker heartbeat lease expires, worker exits unexpectedly, or runtime restarts | Lease revoked |
| `RUNNING` | `COMPLETED` | Final output durably committed and reserved budgets settled | Terminal |
| `RUNNING` | `FAILED` | Budget exhausted, circuit breaker tripped, fatal non-retryable error, or retry limit hit | Terminal |
| `RUNNING` | `CANCELLED` | Cooperative cancel completed or forced kill after grace timeout | Terminal |
| `WAITING_SYNC` | `QUEUED` | Upstream dependency met, barrier quorum/timeout triggered, or awaited event arrived | Unchanged |
| `WAITING_SYNC` | `FAILED` / `CANCELLED` | Upstream failure policy triggers failure, wait timeout expires, or cancel requested | Terminal |
| `PAUSED` | `QUEUED` | Human approval received, conflict resolved, or preemption lifted | Unchanged |
| `PAUSED` | `CANCELLED` | Human operator rejects/cancels task | Terminal |
| `RECOVERING` | `QUEUED` | Checkpoint integrity & schema compatibility validated; retry budget remaining | Next dispatch increments `epoch` |
| `RECOVERING` | `PAUSED` | Unreconciled `OUTCOME_UNKNOWN` external effect requires human intervention | Awaits operator |
| `RECOVERING` | `FAILED` | Checkpoint corrupt/incompatible, or retry limit exhausted | Terminal |

## 28. Data Ownership & API Contract Expectations

* **Ownership Boundaries:** ORBIT exclusively owns task metadata, fencing epochs, budget ledgers, capability grants, effect ledgers, leases, barriers, and the append-only event journal. Developers own agent business logic, step/effect definitions, checkpoint schemas, and reconciliation hooks. External providers own external state outside ORBIT's gateway.
* **API Contract Guarantees:**
  * All mutating control operations MUST accept an idempotency key or fencing token.
  * All errors MUST return structured, machine-readable error codes distinguishing **Retryable** (`RATE_LIMITED`, `BACKPRESSURE`, `TRANSIENT_STORE`) from **Terminal / Client** (`STALE_EPOCH`, `CAPABILITY_DENIED`, `BUDGET_EXCEEDED`, `CONFLICT_STALE_VERSION`, `CHECKPOINT_INCOMPATIBLE`, `INVALID_TRANSITION`).
  * All timestamps MUST use UTC ISO-8601 / monotonic event sequence IDs so cross-process causal order never relies solely on wall-clock skew.

## 29. Benchmark Requirements

Every public release MUST publish reproducible results (including hardware spec, configuration, and limitations) across five standardized benchmarks comparing (a) raw Python `asyncio`, (b) ORBIT, and (c) an established durable workflow baseline (e.g., Temporal):
1. **`BENCH-01` — 100-Agent Rate-Limit & Budget Fairness:** 100 mixed-priority agents sharing a capped TPM/RPM mock LLM endpoint; measure `429` error rate, high-priority $p99$ latency, and budget overshoot (`0.00` required).
2. **`BENCH-02` — Chaos Crash Recovery (`SIGKILL`):** Automated worker kills mid-step, mid-LLM, and mid-effect; measure recovery success rate, recovery latency, duplicate external side effects (`0` required), and wasted re-execution tokens (`0` required).
3. **`BENCH-03` — Concurrent State Integrity:** 50 racing agents performing read-modify-write loops on shared keys; measure stale-write detection rate (`100%` required) and throughput.
4. **`BENCH-04` — Adversarial Capability Containment:** Automated prompt-injection and tool-abuse harness attempting unauthorized tools, path escapes, secret reads, and privilege escalation; measure block rate (`100%` required).
5. **`BENCH-05` — Gateway Overhead & Deterministic Replay:** Measure added latency/memory overhead across 1, 10, 50, and 100 concurrent agents, plus zero-network replay verification of a 50-step multi-agent trace.

## 30. Requirement Traceability Matrix

| Capability | Governing Functional Requirements | Governing NFRs | Primary Automated Verification |
| :--- | :--- | :--- | :--- |
| `CAP-001` Lifecycle | `REQ-LFC-001` – `005` | `NFR-008`, `NFR-009` | Lifecycle & version immutability suite |
| `CAP-002` Task Kernel | `REQ-TSK-001` – `003` | `NFR-003`, `NFR-009` | FSM property tests, idempotency tests |
| `CAP-003` Syscall Gateway | `REQ-TSK-003`, `REQ-SEC-003`, `006` | `NFR-001`, `NFR-004` | `BENCH-04`, `BENCH-05`, MCP schema tests |
| `CAP-004` Resource & Budgets | `REQ-RES-001` – `007` | `NFR-002`, `NFR-003` | `BENCH-01`, budget race & loop breaker tests |
| `CAP-005` Scheduling | `REQ-SCH-001` – `007` | `NFR-001`, `NFR-002`, `NFR-006` | `BENCH-01`, concurrency & starvation tests |
| `CAP-006` Security & Isolation | `REQ-SEC-001` – `008` | `NFR-004`, `NFR-007` | `BENCH-04`, sandbox egress & revocation tests |
| `CAP-007` Crash Recovery | `REQ-REC-001` – `008`, `REQ-TXN-004` | `NFR-003`, `NFR-005` | `BENCH-02`, `SIGKILL` chaos & fencing tests |
| `CAP-008` Multi-Agent Sync | `REQ-TSK-004` – `008` | `NFR-002`, `NFR-006` | Quorum barrier, DAG cycle, lease expiry, DLQ tests |
| `CAP-009` Shared State & Txns | `REQ-STA-001` – `006`, `REQ-TXN-001` – `005` | `NFR-005` | `BENCH-03`, atomic rollback & conflict policy tests |
| `CAP-010` History & Replay | `REQ-REP-001` – `005` | `NFR-007` | `BENCH-05`, zero-network replay & PII redaction tests |
| `CAP-011` DX & Observability | `REQ-DX-001` – `009` | `NFR-007`, `NFR-008` | SDK end-to-end tests, CLI integration, TS client proof |
| `CAP-012` Multi-Model Orchestration | `REQ-PLN-001` – `006` | `NFR-001`, `NFR-003`, `NFR-004`, `NFR-007` | Plan validation, untrusted-plan security, router policy, replan & verification tests |

---

# Part 6 — Governance

## 31. Assumptions & Constraints

* **Hardware Baseline:** Core development, 100-agent local benchmarks, and chaos tests must run comfortably on a single developer machine (16 GB RAM, 4–8 core CPU, SSD, no GPU) using a local mock LLM chaos server for zero-cost testing.
* **Workload Profile:** Target agents are predominantly I/O-bound (waiting on LLM inference and API calls), allowing high concurrency density when idle execution state is decoupled from OS processes.
* **Solo-to-Community Evolution:** Architecture and requirement boundaries must remain modular enough for a solo developer assisted by AI coding agents to build Milestone 1–2 cleanly while welcoming external contributors later.

## 32. Open Questions & Pending Decisions

| ID | Open Question | Target Resolution Gate |
| :--- | :--- | :--- |
| **OQ-001** | Final open-source license selection (**Apache-2.0** vs. **MIT**) and exact open-core vs. commercial feature boundary. | Prior to Milestone 2 (Public Alpha) |
| **OQ-002** | Exact default checkpoint payload retention window and automatic PII redaction rule format. | Milestone 2 (`TECHNICAL.md`) |
| **OQ-003** | Default conflict policy for shared workflow keys when not explicitly declared (`REJECT_STALE` vs. `EXCLUSIVE_LOCK`). | Milestone 3 (`TECHNICAL.md`) |
| **OQ-004** | Exact threshold where local embedded storage hits write-lock contention under 100+ concurrent checkpoint writes (empirical benchmark needed). | Milestone 1 Empirical Probe |
| **OQ-005** | Scope of native A2A protocol support in v1.0 (outbound adapter only vs. bidirectional task ingress). | Milestone 3 Design Review |

## 33. References & Research Sources

* **AIOS:** Mei et al., *AIOS: LLM Agent Operating System* (COLM 2025, `arXiv:2403.16971`) — agent-oriented OS scheduling and LLM-core throughput.
* **Agent libOS:** Zhang, *Agent libOS* (2026, `arXiv:2606.03895`) — conjunctive capability admission, attenuated delegation, and crash-aware protected effects with reconciliation hooks.
* **AgentKernel:** *AgentKernel* (2026, `arXiv:2609.29647`) — cryptographic agent identity, provenance tracking, and security mediation.
* **AgentsOS:** Qu et al., *AgentsOS* (2026, `arXiv:2612.15688`) — decoupling long-lived agent identity from resident execution stacks for high-density concurrency.
* **Production & Foundational Systems:** Temporal (durable event-history replay), Ray (distributed actors/tasks), LangGraph (graph-level checkpointing), AWS Bedrock AgentCore & Cloudflare Agents (managed agent runtimes), Kubernetes (declarative scheduling & admission control), Erlang/OTP (supervision trees & fault containment), Linux & Wasmtime/WASI (process isolation & capability interfaces).
* **Interop Standards:** Model Context Protocol (MCP), Agent-to-Agent Protocol (A2A), and OpenTelemetry GenAI Semantic Conventions.