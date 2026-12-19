//! ORBIT core domain crate (zero I/O).
//!
//! Owns pure domain types, Task FSM, atomic budget math, capability attenuation rules,
//! agent registry models, checkpoints, side-effect ledger, and event envelopes.

pub mod agent;
pub mod auth;
pub mod budget;
pub mod capability;
pub mod checkpoint;
pub mod comms;
pub mod context_builder;
pub mod dag;
pub mod effect;
pub mod error;
pub mod event;
pub mod ids;
pub mod planning;
pub mod provider;
pub mod routing;
pub mod sandbox;
pub mod scheduler;
pub mod state_coord;
pub mod task_fsm;
pub mod tool;
pub mod verification;
pub mod watchdog;

pub use agent::{validate_registration, validate_task_admission, AgentSpec, AgentStatus};
pub use auth::{
    authorize_action, compute_audit_bundle_digest, role_allows, verify_tenant_active, AuthAction,
    AuthMethod, AuthPrincipal, ProjectId, Role, TenantId, TenantQuota, TenantRecord, TenantStatus,
    DEFAULT_PROJECT_ID, DEFAULT_TENANT_ID,
};
pub use budget::{
    BudgetDelta, BudgetDimension, BudgetHierarchy, BudgetLimits, BudgetReservation, BudgetScope,
    BudgetThresholds, BudgetTier, NanoUsd, SettlementReport, ThresholdCrossed, ThresholdKind,
    MAX_SAFE_BUDGET_UNITS,
};
pub use capability::{
    AuthorizationDecision, Capability, CapabilityGrant, CapabilitySet, WildcardPolicy,
};
pub use checkpoint::{CheckpointKind, CheckpointRecord, ExecutionMode, PayloadRef};
pub use comms::{
    check_mailbox_rate_limit, evaluate_supervision, validate_mailbox_or_topic_name,
    validate_payload_against_schema, MessageDeliveryKind, MessageEnvelope, MessageStatus,
    SupervisionDecision, SupervisionPolicy,
};
pub use context_builder::{
    assemble_context_bundle, merge_taint_states, sha256_hex, strip_raw_history, ArtifactCandidate,
    BlackboardCandidate, ContextBudgetConfig, ContextBundle, ContextSourceItem, UpstreamCandidate,
};
pub use dag::{
    evaluate_barrier, evaluate_dag_readiness, validate_dag, BarrierDecision, BarrierSpec,
    BarrierStatus, BarrierTimeoutPolicy, DagFailurePolicy, DagNodeSnapshot, DagReadinessActions,
};
pub use effect::{
    verify_idempotent_lookup, EffectRecord, EffectResolutionSource, EffectStatus, EffectTransition,
};
pub use error::CoreError;
pub use event::{EventKind, EventRecord};
pub use ids::{
    AgentId, AttemptEpoch, BarrierId, ContentDigest, ContextBundleId, EffectId, EventSeq, GrantId,
    IdempotencyKey, MessageId, PlanId, ReservationId, StepKey, TaskId, ToolId, VerificationId,
    WorkflowId, MAX_KEY_LEN,
};
pub use planning::{
    validate_replan_eligibility, validate_untrusted_plan, ExecutionPlan, PlanStatus,
    PlannedTaskSpec, PlannerConfig, ReplanProposal,
};
pub use provider::{
    builtin_provider_presets, resolve_provider_and_model, validate_provider_id,
    validate_provider_spec, ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec,
};
pub use routing::{
    compute_llm_cache_key, evaluate_budget_pressure, is_cache_eligible, select_model,
    BudgetPolicyThresholds, BudgetPressureState, ModelCapability, ModelCostTier, ModelHealthStatus,
    ModelSpec, RoutingDecision, RoutingMode, RoutingPreference, SkippedModelReason,
};
pub use sandbox::{
    validate_container_mount_path, validate_sandbox_policy, ComputeQuota, IsolationTier,
    SandboxExecutionMetrics, SandboxPolicy, DEFAULT_CONTAINER_MAX_MEMORY_BYTES,
    DEFAULT_CONTAINER_MAX_PIDS, DEFAULT_SANDBOX_MAX_OUTPUT_BYTES, DEFAULT_SANDBOX_WALL_TIME_MS,
    DEFAULT_WASM_MAX_FUEL, DEFAULT_WASM_MAX_MEMORY_BYTES,
};
pub use scheduler::{
    check_admission, effective_priority, normalize_runtime_key, select_best_worker,
    select_preemption_victim, worker_matches_requirements, worker_matches_tags, DrrScheduler,
    FairnessConfig, PriorityCounts, QueuedTaskCandidate, RunningTaskCandidate, RunningTaskSlot,
    ScheduleOutcome, SelectedDispatch, TaskPriority, WorkerNodeDescriptor, WorkerSlot,
};
pub use state_coord::{
    authorize_state_read, authorize_state_read_any, authorize_state_write,
    authorize_state_write_any, can_acquire_lease, evaluate_state_write, exclusive_state_lease_key,
    validate_lease_owner, validate_state_key_and_namespace, ConflictPolicy, LeaseRecord, StateAcl,
    StateConflictDecision, StateScope, StateWriteEvaluationInput,
};
pub use task_fsm::{TaskRecord, TaskState, TaskTransitionTrigger};
pub use tool::{
    evaluate_taint_policy, verify_definition_pin, TaintState, ToolKind, ToolReplayPolicy,
    ToolSideEffectClass, ToolSpec, ToolTrustLevel,
};
pub use verification::{
    decide_verification_verdict, evaluate_deterministic_check, VerificationCheckOutcome,
    VerificationCheckSpec, VerificationFailureAction, VerificationPolicy, VerificationVerdict,
};
pub use watchdog::{
    CallFingerprint, SpiralPattern, TaskWatchdogState, UsageSource, WatchdogConfig,
    WatchdogOperationKind, WatchdogVerdict,
};
