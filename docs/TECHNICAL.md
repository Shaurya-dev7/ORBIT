# ORBIT — Technical Specification (`TECHNICAL.md`)

**Scope:** Workspace layout, core domain contracts, and detailed specifications for the planned/proposed kernel and Multi-Model Orchestration subsystems.

---

## 1. Rust Workspace & Module Structure

Keep `orbitd` as a **modular monolith** (no microservices). Crates are added incrementally as phases land:

```text
crates/
├── orbit-core/            # [IMPLEMENTED] Zero-I/O pure domain invariants (24 tests passing)
│   └── src/
│       ├── lib.rs         # Public exports
│       ├── ids.rs         # AgentId, WorkflowId, TaskId, EffectId, ReservationId, GrantId,
│       │                  # AttemptEpoch, EventSeq, IdempotencyKey, StepKey, ContentDigest
│       ├── error.rs       # CoreError with .code() and .is_retryable()
│       ├── task_fsm.rs    # Section 27 9-state Task FSM + transition_fenced()
│       ├── budget.rs      # NanoUsd fixed-point hierarchical budgets & atomic reserve/settle/release
│       ├── capability.rs  # Default-deny capabilities, path normalization, attenuated delegate()
│       ├── agent.rs       # AgentSpec, AgentStatus, validate_registration(), validate_task_admission()
│       ├── checkpoint.rs  # ExecutionMode, CheckpointKind, PayloadRef, CheckpointRecord
│       ├── effect.rs      # 5-state EffectRecord FSM (OUTCOME_UNKNOWN, BlindRetryForbidden)
│       └── event.rs       # EventKind, EventRecord
├── orbit-protocol/        # [PLANNED - Step 1.4] Language-neutral HTTP/JSON & IPC DTOs
├── orbit-state/           # [PLANNED - Step 1.4] Storage trait, SQLite WAL (>= 3.51.3), Postgres
├── orbit-gateway/         # [PLANNED - Step 1.5] Model & Tool Syscall Gateway, Vault, TPM/RPM
├── orbit-planner/         # [PROPOSED - Phase 3] PlanningEngine (auto/fixed/fallback) + PlanValidator
├── orbit-router/          # [PROPOSED - Phase 3] ModelRouter + ContextBuilder
├── orbit-verifier/        # [PROPOSED - Phase 3] VerificationEngine
└── orbitd/                # [SCAFFOLDED] Binary daemon combining Axum API, Orchestrator, Supervisor
```

---

## 2. Multi-Model Orchestration Data Structures (Proposed)

### 2.1 Planning Engine (`orbit-planner`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PlannerConfig {
    /// ModelRouter selects the best available registered planning model.
    Automatic { policy_id: Option<String> },
    /// User pins a specific registered model ID.
    Fixed { model_id: String },
    /// Ordered list of model IDs; advances on outage, 429, or schema failure.
    Fallback { model_ids: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanProposal {
    pub plan_id: PlanId,
    pub planner_model_used: String,
    pub tasks: Vec<PlannedTaskNode>,
    pub edges: Vec<DagEdge>, // (upstream_node_id, downstream_node_id)
    pub verification_spec: VerificationSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedTaskNode {
    pub node_id: String,
    pub agent_id: AgentId,
    pub objective: String,
    pub required_capabilities: Vec<Capability>,
    pub model_requirements: ModelRequirements, // min_tier, tools_required, min_context_tokens
    pub context_bindings: Vec<ContextBinding>, // references upstream node outputs/artifacts
}
```

**Kernel Validation Rules (`PlanValidator`):**
1. **Schema Check:** Strict JSON schema deserialization; reject unknown/malformed fields.
2. **DAG Acyclicity:** Topological sort (`Kahn's algorithm`); reject cycles before admission.
3. **Capability Ceiling:** Every `required_capabilities` entry must be subsumed by the target `AgentSpec.capability_ceiling`.
4. **Budget Pre-Check:** Estimated plan cost must fit within `Workflow` and `Fleet` `BudgetHierarchy` limits.
5. **Approval Gate:** If any node requests gated capabilities or estimated cost exceeds `approval_threshold_nano_usd`, transition workflow/plan to `PAUSED` until `orbit approve`.

### 2.2 Model Router (`orbit-router`)

`ModelDescriptor` fields tracked by the registry:
- `model_id: String`, `provider: String`
- `capabilities: BTreeSet<ModelCapability>` (`Reasoning`, `Coding`, `Vision`, `ToolCalling`, `StructuredJson`)
- `context_window_tokens: u32`, `max_output_tokens: u32`
- `input_cost_per_1m_nano_usd: NanoUsd`, `output_cost_per_1m_nano_usd: NanoUsd`
- `quality_tier: QualityTier` (`Economy`, `Standard`, `Frontier`)
- `health: ProviderHealth` (`Healthy`, `Degraded`, `CircuitOpen`)

**Selection Algorithm:**
1. Filter out models with `CircuitOpen`, missing `ModelRequirements.required_capabilities`, `context_window_tokens < required_context`, or `quality_tier < min_tier` (**never silently downgrade quality**).
2. Score remaining candidates using user `RoutingPolicy` (`MinimizeCost`, `MinimizeLatency`, `MaximizeQuality`, `Balanced`).
3. Return ordered primary + fallback candidates; record selection in `EventRecord`.

### 2.3 Context Builder & Artifact Store (`ContextBuilder`)

Instead of passing full chat histories between models:
1. Each completed task writes its primary output to `ArtifactStore` (returning `ContentDigest` + `PayloadRef::Blob`) and a compact structured summary (`<= max_summary_tokens`).
2. Before dispatching a downstream task on a different model, `ContextBuilder` resolves its `context_bindings`, fetches only the referenced artifact summaries/excerpts, enforces the target model's `context_window_tokens` budget, and emits a deterministic `ContextPack` whose digest is recorded in the event journal.

### 2.4 Orchestrator & Verification Engine (`orbit-orchestrator`, `orbit-verifier`)

- **Orchestrator:** Drives ready DAG nodes (`WaitingSync -> Queued -> Running`). On worker crash (`SIGKILL`/heartbeat timeout), standard `attempt_epoch += 1` recovery runs without replanning. On terminal task failure or `VerificationVerdict::Replan`, increments `replan_count` (bounded by `max_replans`) and re-invokes `PlanningEngine`.
- **Verification Engine:** Evaluates outputs against `VerificationSpec` (JSON schema, deterministic assertions, optional LLM-as-judge rubric) and returns `VerificationVerdict`:
  - `Pass` -> Task/Workflow `Completed`
  - `RetryTask { reason }` -> Retry within bounded retry policy
  - `Replan { diagnostic }` -> Bounded replan via `PlanningEngine`
  - `Escalate { reason }` -> `Paused` for human review (`orbit approve`)
