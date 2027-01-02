//! Language-neutral Stage 1 HTTP/JSON DTOs (`/v1/...`).

pub use orbit_core::{
    aggregate_cascade_summaries, AtomicClaimVerdict, BarrierStatus, BarrierTimeoutPolicy,
    BudgetPolicyThresholds, BudgetPressureState, ClaimEntailmentStatus, ConflictKind,
    ConflictPolicy, ContextBudgetConfig, ContextBundle, ContextSourceItem, DagFailurePolicy,
    DeterministicCheckStatus, DeterministicClaimCheck, EvidenceSourceSlice, ExecutionPlan,
    MessageDeliveryKind, MessageStatus, ModelCapability, ModelCostTier, ModelHealthStatus,
    ModelSpec, PlanStatus, PlannedTaskSpec, PlannerConfig, ProviderAuthScheme, ProviderProtocol,
    ProviderQuirks, QuarantinedExtractPolicy, ReplanProposal, RoutingDecision, RoutingMode,
    RoutingPreference, SandboxEnforcementTier, SandboxPolicy, SkippedModelReason, StateAcl,
    StateScope, SupervisionDecision, SupervisionPolicy, SurgicalRepairDirective, TaskPriority,
    VerificationCascadeSummary, VerificationCheckOutcome, VerificationCheckSpec,
    VerificationFailureAction, VerificationPolicy, VerificationVerdict, WorkspaceConflictDetail,
    WorkspaceEnforcementPolicy, WorkspaceId, WorkspacePatchOp,
};
use orbit_core::{
    AgentId, AgentStatus, AttemptEpoch, BarrierId, BudgetDelta, BudgetLimits, Capability,
    CheckpointKind, ContentDigest, EffectId, EffectResolutionSource, EffectStatus, EventKind,
    EventSeq, ExecutionMode, GrantId, IdempotencyKey, MessageId, NanoUsd, PayloadRef, PlanId,
    PriorityCounts, Role, StepKey, TaintState, TaskId, TaskState, TenantId, TenantQuota,
    TenantRecord, TenantStatus, ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass,
    ToolTrustLevel, VerificationId, WorkflowId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use time::OffsetDateTime;
use uuid::Uuid;

/// Storage and artifact subsystem health diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageHealthDto {
    pub status: String,
    pub sqlite_version: String,
    pub journal_mode: String,
    pub reader_pool_ok: bool,
    pub writer_pool_ok: bool,
    pub integrity_ok: bool,
    pub artifact_store_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synchronous_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_backend: Option<String>,
}

/// Offline license status summary returned by `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseStatusDto {
    pub tier: String,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub in_grace_period: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// `GET /v1/health` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub sqlite_version: String,
    pub wal_enabled: bool,
    #[serde(default)]
    pub active_concurrency: usize,
    #[serde(default)]
    pub queued_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<StorageHealthDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpc_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_workers_connected: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_sandbox_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_sandbox_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_providers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<LicenseStatusDto>,
}

/// `POST /v1/agents` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterAgentRequest {
    pub agent_id: AgentId,
    pub version: String,
    pub name: String,
    pub runtime: String,
    pub entrypoint: String,
    pub capability_ceiling: Vec<CapabilityGrantDto>,
    pub default_budget: BudgetLimits,
    pub checkpoint_schema_version: u32,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
}

/// Serializable capability grant entry for `/v1` requests and responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGrantDto {
    pub grant_id: GrantId,
    pub capability: Capability,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bound_params: BTreeMap<String, serde_json::Value>,
}

/// `POST /v1/agents`, `GET /v1/agents/{agent_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResponse {
    pub agent_id: AgentId,
    pub version: String,
    pub name: String,
    pub runtime: String,
    pub entrypoint: String,
    pub checkpoint_schema_version: u32,
    pub status: AgentStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
}

/// `POST /v1/goals` request for the One-Command Smart Goal Runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunGoalRequest {
    pub goal: String,
    #[serde(default)]
    pub mode: orbit_core::GoalExecutionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner_config: Option<orbit_core::PlannerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_limits: Option<BudgetLimits>,
    #[serde(default)]
    pub require_human_approval: bool,
    #[serde(default)]
    pub wait: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<serde_json::Value>,
}

/// `POST /v1/goals` and `GET /v1/goals/{goal_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalResponse {
    pub goal_id: orbit_core::GoalId,
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub goal: String,
    pub mode: orbit_core::GoalExecutionMode,
    pub routing_decision: orbit_core::GoalRoutingDecision,
    pub status: orbit_core::GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<PlanId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_output: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_artifact_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub completed_at: Option<OffsetDateTime>,
}

/// `GET /v1/goals` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListGoalsResponse {
    pub goals: Vec<GoalResponse>,
}

/// `GET /v1/agents` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAgentsResponse {
    pub agents: Vec<AgentResponse>,
}

/// `POST /v1/tasks` request (`REQ-TSK-001`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitTaskRequest {
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub agent_version: String,
    pub idempotency_key: IdempotencyKey,
    #[serde(default)]
    pub priority: TaskPriority,
    pub input: serde_json::Value,
    #[serde(default)]
    pub requested_capabilities: Vec<CapabilityGrantDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_override: Option<BudgetLimits>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub deadline_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub required_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_steer_topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_policy: Option<SupervisionPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_card_id: Option<orbit_core::WorkerCardId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_card_digest: Option<ContentDigest>,
}

/// `POST /v1/tasks`, `GET /v1/tasks/{task_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskResponse {
    pub task_id: TaskId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub agent_version: String,
    pub state: TaskState,
    pub attempt_epoch: AttemptEpoch,
    pub priority: TaskPriority,
    pub budget_usage: BudgetDelta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub deadline_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub required_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_steer_topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dag_node_key: Option<String>,
    #[serde(default)]
    pub supervision_restarts: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// `GET /v1/tasks` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTasksResponse {
    pub tasks: Vec<TaskResponse>,
}

/// `POST /v1/tasks/{task_id}/cancel` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelTaskRequest {
    pub reason: String,
    #[serde(default)]
    pub force: bool,
}

/// `GET /v1/executions/{execution_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionResponse {
    pub execution_id: Uuid,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub state: TaskState,
    pub execution_mode: ExecutionMode,
}

/// Event item in `GET /v1/executions/{execution_id}/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventItemDto {
    pub seq_id: EventSeq,
    #[serde(with = "time::serde::rfc3339")]
    pub ts: OffsetDateTime,
    pub workflow_id: WorkflowId,
    pub task_id: Option<TaskId>,
    pub attempt_epoch: Option<AttemptEpoch>,
    pub execution_mode: ExecutionMode,
    pub kind: EventKind,
    pub detail: serde_json::Value,
}

/// `GET /v1/executions/{execution_id}/events` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionEventsResponse {
    pub execution_id: Uuid,
    pub events: Vec<EventItemDto>,
}

/// Worker operational status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Healthy,
    Unhealthy,
    Draining,
    Stopped,
}

/// Worker summary in `GET /v1/workers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerDto {
    pub worker_id: Uuid,
    pub runtime: String,
    pub pid: u32,
    pub status: WorkerStatus,
    #[serde(default)]
    pub capabilities_tags: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub last_heartbeat_at: OffsetDateTime,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default)]
    pub labels: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_worker_max_concurrency")]
    pub max_concurrency: u32,
    #[serde(default)]
    pub active_tasks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_load_pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_rss_bytes: Option<u64>,
    #[serde(default)]
    pub draining: bool,
}

fn default_worker_max_concurrency() -> u32 {
    1
}

/// `GET /v1/workers` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListWorkersResponse {
    pub workers: Vec<WorkerDto>,
}

/// `POST /v1/tasks/{task_id}/preempt` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PreemptTaskRequest {
    #[serde(default)]
    pub reason: String,
}

/// `POST /v1/workers/{worker_id}/drain` optional request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainWorkerRequest {
    #[serde(default = "default_true")]
    pub draining: bool,
}

/// Checkpoint commit request (`POST /v1/tasks/{task_id}/checkpoints`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitCheckpointRequest {
    pub attempt_epoch: AttemptEpoch,
    pub step_key: StepKey,
    pub schema_version: u32,
    pub kind: CheckpointKind,
    pub payload_ref: PayloadRef,
    pub payload_digest: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_digest: Option<ContentDigest>,
    pub cost_nano_usd: NanoUsd,
}

/// Checkpoint fetch response (`GET /v1/tasks/{task_id}/checkpoints`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointDto {
    pub task_id: TaskId,
    pub step_key: StepKey,
    pub attempt_epoch: AttemptEpoch,
    pub schema_version: u32,
    pub kind: CheckpointKind,
    pub payload_ref: PayloadRef,
    pub payload_digest: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_digest: Option<ContentDigest>,
    pub cost_nano_usd: NanoUsd,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Replay request (`POST /v1/executions/{execution_id}/replay`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayTaskRequest {
    pub mode: ExecutionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_after_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_override: Option<serde_json::Value>,
}

/// Replay response (`POST /v1/executions/{execution_id}/replay`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayTaskResponse {
    pub replay_task_id: TaskId,
    pub source_task_id: TaskId,
    pub mode: ExecutionMode,
    pub status: TaskState,
}

/// Side-effect begin request (`POST /v1/effects/begin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeginEffectRequest {
    pub effect_id: EffectId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub capability: Capability,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
}

/// Side-effect completion request (`POST /v1/effects/{effect_id}/complete`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteEffectRequest {
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub outcome: EffectOutcomeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_ref: Option<PayloadRef>,
}

/// Outcome reported by a worker/gateway after an `in_flight` external effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectOutcomeKind {
    Succeeded,
    FailedSafe,
    OutcomeUnknown,
}

/// Reconcile or human approval request for `outcome_unknown` (`POST /v1/effects/{effect_id}/resolve`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveEffectRequest {
    pub source: EffectResolutionSource,
    pub resolved_status: ResolvedEffectTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_ref: Option<PayloadRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedEffectTarget {
    Succeeded,
    FailedSafe,
}

/// Side-effect ledger DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectResponse {
    pub effect_id: EffectId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub status: EffectStatus,
    pub idempotency_key: IdempotencyKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_ref: Option<PayloadRef>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// `GET /v1/executions/{execution_id}/effects` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEffectsResponse {
    pub effects: Vec<EffectResponse>,
}

/// Capability grant request (`POST /v1/tasks/{task_id}/capabilities`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantCapabilityRequest {
    pub grant: CapabilityGrantDto,
}

/// Capability revocation request (`POST /v1/tasks/{task_id}/capabilities/{grant_id}/revoke`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeCapabilityRequest {
    pub reason: String,
}

/// Tool registration request (`POST /v1/tools`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterToolRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<ToolId>,
    pub name: String,
    pub kind: ToolKind,
    #[serde(default)]
    pub description: String,
    pub input_schema: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_definition_digest: Option<ContentDigest>,
    pub trust_level: ToolTrustLevel,
    pub side_effect_class: ToolSideEffectClass,
    pub default_replay_policy: ToolReplayPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_dir: Option<String>,
    #[serde(default = "default_tool_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<SandboxPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_bytes_base64: Option<String>,
}

const fn default_tool_timeout_ms() -> u64 {
    10_000
}

/// Registered tool DTO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResponse {
    pub tool_id: ToolId,
    pub name: String,
    pub kind: ToolKind,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub pinned_definition_digest: ContentDigest,
    pub trust_level: ToolTrustLevel,
    pub side_effect_class: ToolSideEffectClass,
    pub default_replay_policy: ToolReplayPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_dir: Option<String>,
    pub quarantined: bool,
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<SandboxPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_artifact_ref: Option<PayloadRef>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// `GET /v1/tools` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListToolsResponse {
    pub tools: Vec<ToolResponse>,
}

/// Human approval request to un-quarantine a tool and update its pinned digest (`POST /v1/tools/{tool_id}/approve-pin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveToolPinRequest {
    pub pinned_definition_digest: ContentDigest,
}

/// Tool syscall invocation request (`POST /v1/tools/invoke`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeToolRequest {
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_key: Option<StepKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<IdempotencyKey>,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_definition_digest: Option<ContentDigest>,
    #[serde(default)]
    pub approved_taint_override: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_token: Option<String>,
}

/// Tool syscall invocation response (`POST /v1/tools/invoke`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeToolResponse {
    pub status: String,
    pub output: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
    pub paged: bool,
    pub replayed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<EffectId>,
    pub task_taint: TaintState,
}

/// Query parameters for `GET /v1/artifacts/{digest}/slice`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArtifactSliceQuery {
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

/// Bounded slice of a content-addressed artifact (`GET /v1/artifacts/{digest}/slice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSliceResponse {
    pub digest: ContentDigest,
    pub offset: u64,
    pub limit: u64,
    pub total_bytes: u64,
    pub content: String,
    pub eof: bool,
}

/// Per-model execution & cost breakdown (`GET /v1/metrics`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelMetricsDto {
    pub model: String,
    pub calls_total: u64,
    pub calls_replayed: u64,
    pub measured_input_tokens: u64,
    pub measured_output_tokens: u64,
    pub measured_cost_nano_usd: u64,
    pub estimated_input_tokens: u64,
    pub estimated_output_tokens: u64,
    pub estimated_cost_nano_usd: u64,
}

/// Per-tool execution & latency breakdown (`GET /v1/metrics`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolMetricsDto {
    pub tool_name: String,
    pub calls_total: u64,
    pub calls_replayed: u64,
    pub mean_latency_ms: f64,
}

/// Complete kernel reliability, efficiency, and overhead snapshot (`GET /v1/metrics`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSnapshotResponse {
    pub tasks_total: u64,
    pub tasks_completed: u64,
    pub tasks_failed: u64,
    pub tasks_paused: u64,
    pub task_success_rate: f64,
    pub recoveries_total: u64,
    pub recovery_success_rate: f64,
    pub mean_recovery_time_ms: f64,
    pub mean_queue_wait_ms: f64,
    pub measured_input_tokens: u64,
    pub measured_output_tokens: u64,
    pub measured_cost_nano_usd: u64,
    pub estimated_input_tokens: u64,
    pub estimated_output_tokens: u64,
    pub estimated_cost_nano_usd: u64,
    pub tokens_per_successful_task: f64,
    pub cost_per_successful_task_nano_usd: f64,
    pub llm_calls_total: u64,
    pub llm_calls_replayed: u64,
    pub tool_calls_total: u64,
    pub tool_calls_replayed: u64,
    pub llm_calls_per_task: f64,
    pub tool_calls_per_task: f64,
    pub replay_avoided_cost_nano_usd: u64,
    pub gateway_overhead_median_ms: f64,
    pub gateway_overhead_p95_ms: f64,
    pub by_model: Vec<ModelMetricsDto>,
    pub by_tool: Vec<ToolMetricsDto>,
    #[serde(default)]
    pub queue_depth: u64,
    #[serde(default)]
    pub backpressure_rejections_total: u64,
    #[serde(default)]
    pub active_workflows_running: u64,
    #[serde(default)]
    pub per_priority_queued: PriorityCounts,
    #[serde(default)]
    pub llm_cache_hits_total: u64,
    #[serde(default)]
    pub cache_avoided_cost_nano_usd: u64,
    #[serde(default)]
    pub model_fallbacks_total: u64,
    #[serde(default)]
    pub budget_tier_restrictions_total: u64,
    #[serde(default)]
    pub preemptions_total: u64,
    #[serde(default)]
    pub remote_dispatches_total: u64,
    #[serde(default)]
    pub unschedulable_placement_tasks: u64,
}

/// Single node specification inside `POST /v1/workflows/dag` (`REQ-WFL-001`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DagNodeSpec {
    pub node_key: String,
    pub agent_id: AgentId,
    pub agent_version: String,
    #[serde(default)]
    pub priority: TaskPriority,
    pub input: serde_json::Value,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_inject_parent_context: bool,
    #[serde(default)]
    pub requested_capabilities: Vec<CapabilityGrantDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_override: Option<BudgetLimits>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub deadline_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub required_tags: Vec<String>,
}

/// Request body for `POST /v1/workflows/dag`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitDagRequest {
    pub workflow_id: WorkflowId,
    #[serde(default)]
    pub failure_policy: DagFailurePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_policy: Option<SupervisionPolicy>,
    pub nodes: Vec<DagNodeSpec>,
}

/// Response for `POST /v1/workflows/dag`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitDagResponse {
    pub workflow_id: WorkflowId,
    pub task_ids_by_node: BTreeMap<String, TaskId>,
    pub root_task_ids: Vec<TaskId>,
    pub waiting_task_ids: Vec<TaskId>,
}

/// Request body for `POST /v1/tasks/{task_id}/children` (`INV-06`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnChildTaskRequest {
    pub agent_id: AgentId,
    pub agent_version: String,
    pub idempotency_key: IdempotencyKey,
    #[serde(default)]
    pub priority: TaskPriority,
    pub input: serde_json::Value,
    #[serde(default)]
    pub requested_capabilities: Vec<CapabilityGrantDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_override: Option<BudgetLimits>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub deadline_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub required_tags: Vec<String>,
}

/// Request body for `POST /v1/barriers` (`REQ-WFL-004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateBarrierRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_key: Option<String>,
    pub watched_task_ids: Vec<TaskId>,
    pub quorum_count: u32,
    #[serde(default)]
    pub on_timeout: BarrierTimeoutPolicy,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub timeout_at: Option<OffsetDateTime>,
}

/// Quorum barrier status DTO (`POST /v1/barriers`, `GET /v1/barriers/{barrier_id}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarrierResponse {
    pub barrier_id: BarrierId,
    pub workflow_id: WorkflowId,
    pub owner_task_id: TaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_key: Option<String>,
    pub watched_task_ids: Vec<TaskId>,
    pub quorum_count: u32,
    pub on_timeout: BarrierTimeoutPolicy,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub timeout_at: Option<OffsetDateTime>,
    pub status: BarrierStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub resolved_at: Option<OffsetDateTime>,
}

/// Directed DAG dependency edge (`depends_on_task_id -> task_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagEdgeDto {
    pub task_id: TaskId,
    pub depends_on_task_id: TaskId,
    #[serde(default = "default_true")]
    pub auto_inject_parent_context: bool,
}

/// Summary response for `GET /v1/workflows/{workflow_id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSummaryResponse {
    pub workflow_id: WorkflowId,
    pub failure_policy: DagFailurePolicy,
    #[serde(default)]
    pub supervision_policy: SupervisionPolicy,
    pub tasks: Vec<TaskResponse>,
    pub dependencies: Vec<DagEdgeDto>,
    pub barriers: Vec<BarrierResponse>,
}

/// Request body for `PUT /v1/state/{scope_kind}/{scope_id}/{key}` (`REQ-STA-001`..`REQ-STA-004`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PutStateRequest {
    pub value: serde_json::Value,
    #[serde(default)]
    pub expected_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<ConflictPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<StateAcl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_value: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
}

/// Optional request body for `DELETE /v1/state/{scope_kind}/{scope_id}/{key}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeleteStateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}

/// Response for reading or writing a versioned blackboard entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateEntryResponse {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub value: serde_json::Value,
    pub acl: StateAcl,
    pub conflict_policy: ConflictPolicy,
    pub taint_state: TaintState,
    pub offloaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_ref: Option<PayloadRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_task_id: Option<TaskId>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Summary entry returned by `GET /v1/state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSummaryDto {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub conflict_policy: ConflictPolicy,
    pub offloaded: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Single operation inside an atomic multi-key state transaction (`POST /v1/state/tx`, `REQ-TXN-001`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum StateTxOp {
    Put {
        scope: StateScope,
        scope_id: String,
        key: String,
        value: serde_json::Value,
        #[serde(default)]
        expected_version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conflict_policy: Option<ConflictPolicy>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acl: Option<StateAcl>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_value: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_seconds: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
    },
    Delete {
        scope: StateScope,
        scope_id: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_version: Option<u64>,
    },
}

/// Request body for `POST /v1/state/search` (1-level progressive disclosure search).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchStateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_epoch: Option<u64>,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_snippet: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hydrate_top_k: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hydrated_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_embedding: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrf_k: Option<f64>,
}

/// Single progressive-disclosure search hit returned by `POST /v1/state/search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateSearchHitDto {
    pub scope_kind: String,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub summary: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    pub score: f64,
    pub byte_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
    pub taint_state: serde_json::Value,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hydrated_value: Option<serde_json::Value>,
    #[serde(default)]
    pub hydrated_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_mode: Option<String>,
}

/// Response body for `POST /v1/state/search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchStateResponse {
    pub query: String,
    pub total_hits: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_taint: Option<serde_json::Value>,
    pub hits: Vec<StateSearchHitDto>,
}

/// Request body for `POST /v1/context/compact`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactContextRequest {
    pub task_id: String,
    pub attempt_epoch: u64,
    pub messages: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserve_recent_turns: Option<usize>,
}

/// Artifact offload reference produced by staged context compaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactedOffloadRefDto {
    pub span_id: String,
    pub digest: String,
    pub artifact_uri: String,
    pub byte_len: usize,
    pub message_indices: Vec<usize>,
}

/// Response body for `POST /v1/context/compact`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactContextResponse {
    pub stage: String,
    pub original_estimated_tokens: u64,
    pub compacted_estimated_tokens: u64,
    pub tokens_saved: u64,
    pub offloaded_bytes: usize,
    pub prefix_preserved_count: usize,
    pub recent_preserved_count: usize,
    pub offloads: Vec<CompactedOffloadRefDto>,
    pub messages: Vec<serde_json::Value>,
}

/// Request body for `POST /v1/tools/search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchToolsRequest {
    pub task_id: String,
    pub attempt_epoch: u64,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_results: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_effect_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_schemas: Option<bool>,
}

/// Matched tool entry returned by `POST /v1/tools/search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSearchMatchDto {
    pub tool_id: String,
    pub name: String,
    pub kind: String,
    pub side_effect_class: String,
    pub description: String,
    pub score: f64,
    #[serde(default)]
    pub matched_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
}

/// Response body for `POST /v1/tools/search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchToolsResponse {
    pub query: String,
    pub total_authorized: usize,
    pub matches: Vec<ToolSearchMatchDto>,
}

/// Single read-only tool call in `POST /v1/tools/batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchToolCallDto {
    pub tool_name: String,
    pub step_key: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_definition_digest: Option<String>,
}

/// Request body for `POST /v1/tools/batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeToolBatchRequest {
    pub task_id: String,
    pub attempt_epoch: u64,
    pub calls: Vec<BatchToolCallDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<usize>,
}

/// Single tool result in `POST /v1/tools/batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchToolResultDto {
    pub index: usize,
    pub tool_name: String,
    pub step_key: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<InvokeToolResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Response body for `POST /v1/tools/batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeToolBatchResponse {
    pub batch_size: usize,
    pub effective_concurrency: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub replayed_count: usize,
    pub wall_time_ms: u64,
    pub task_taint: serde_json::Value,
    pub results: Vec<BatchToolResultDto>,
}

/// Request body for `POST /v1/state/tx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTxRequest {
    pub operations: Vec<StateTxOp>,
}

/// Response for `POST /v1/state/tx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTxResponse {
    pub results: Vec<StateEntryResponse>,
    pub deleted_keys: Vec<String>,
}

/// Durable conflict audit entry (`GET /v1/state/conflicts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateConflictRecordDto {
    pub conflict_id: Uuid,
    pub workflow_id: WorkflowId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub policy: ConflictPolicy,
    pub expected_version: u64,
    pub current_version: u64,
    pub resolution_status: String,
    pub detail: serde_json::Value,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Request body for `POST /v1/leases/acquire` (`REQ-TSK-007`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcquireLeaseRequest {
    pub resource_key: String,
    pub ttl_seconds: u64,
}

/// Request body for `POST /v1/leases/renew`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewLeaseRequest {
    pub resource_key: String,
    pub ttl_seconds: u64,
}

/// Request body for `POST /v1/leases/release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseLeaseRequest {
    pub resource_key: String,
}

/// Lease response returned by lease endpoints and `GET /v1/leases`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseResponse {
    pub resource_key: String,
    pub workflow_id: WorkflowId,
    pub holder_task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub fencing_token: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub acquired_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

fn default_schema_version() -> u32 {
    1
}

fn default_receive_limit() -> u32 {
    10
}

/// Request body for `POST /v1/messages/send` (`Step 3.4` direct typed mailbox).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMailboxMessageRequest {
    pub recipient_mailbox: String,
    pub message_type: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<IdempotencyKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deliveries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

/// Request body for `POST /v1/topics/subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeTopicRequest {
    pub topic: String,
    pub mailbox_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
}

/// Request body for `POST /v1/topics/unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsubscribeTopicRequest {
    pub topic: String,
    pub mailbox_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
}

/// Persisted topic subscription record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicSubscriptionDto {
    pub workflow_id: WorkflowId,
    pub topic: String,
    pub mailbox_id: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Request body for `POST /v1/topics/publish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishTopicRequest {
    pub topic: String,
    pub message_type: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deliveries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default = "default_auto_steer_siblings")]
    pub auto_steer_siblings: bool,
}

fn default_auto_steer_siblings() -> bool {
    true
}

/// Fan-out result returned by `POST /v1/topics/publish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishTopicResponse {
    pub topic: String,
    pub published_count: usize,
    pub message_ids: Vec<MessageId>,
    #[serde(default)]
    pub auto_steered_tasks: usize,
}

/// Request body for `POST /v1/mailboxes/{mailbox_id}/receive`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReceiveMailboxRequest {
    #[serde(default = "default_receive_limit")]
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
}

/// Request body for `POST /v1/messages/{message_id}/nack`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NackMessageRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Wire DTO for a mailbox, pub-sub, or DLQ message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxMessageResponse {
    pub message_id: MessageId,
    pub workflow_id: WorkflowId,
    pub sender_task_id: TaskId,
    pub recipient_mailbox: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub message_type: String,
    pub schema_version: u32,
    pub payload: serde_json::Value,
    pub taint_state: TaintState,
    pub offloaded: bool,
    pub delivery_attempts: u32,
    pub max_deliveries: u32,
    pub status: MessageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dlq_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub acked_at: Option<OffsetDateTime>,
}

/// Response returned by `POST /v1/mailboxes/{mailbox_id}/receive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiveMailboxResponse {
    pub mailbox_id: String,
    pub messages: Vec<MailboxMessageResponse>,
}

/// Request body for `POST /v1/workflows/{workflow_id}/supervision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetSupervisionPolicyRequest {
    pub policy: SupervisionPolicy,
}

/// Request body for `POST /v1/models` (`Step 4.1` Model Catalog).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterModelRequest {
    pub model_id: String,
    pub provider: String,
    pub display_name: String,
    #[serde(default)]
    pub capabilities: Vec<ModelCapability>,
    pub context_window_tokens: u32,
    pub cost_tier: ModelCostTier,
    pub input_nano_usd_per_token: u64,
    pub output_nano_usd_per_token: u64,
    pub expected_latency_ms: u32,
    #[serde(default)]
    pub health: ModelHealthStatus,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_model_id: Option<String>,
}

const fn default_true() -> bool {
    true
}

/// Registered model DTO (`POST /v1/models`, `GET /v1/models`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelResponse {
    pub model_id: String,
    pub provider: String,
    pub display_name: String,
    pub capabilities: Vec<ModelCapability>,
    pub context_window_tokens: u32,
    pub cost_tier: ModelCostTier,
    pub input_nano_usd_per_token: u64,
    pub output_nano_usd_per_token: u64,
    pub expected_latency_ms: u32,
    pub health: ModelHealthStatus,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_model_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Request body for `POST /v1/providers`.
///
/// Raw API keys are NEVER stored in the database; credentials live strictly
/// in `SecretVault` / environment variables (`ORBIT_PROVIDER_<ID>_API_KEY`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterProviderRequest {
    pub provider_id: String,
    pub display_name: String,
    #[serde(default)]
    pub protocol: ProviderProtocol,
    pub base_url: String,
    #[serde(default)]
    pub auth_scheme: ProviderAuthScheme,
    #[serde(default)]
    pub default_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub quirks: ProviderQuirks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tpm: Option<u32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Live Peak-EWMA & circuit-breaker telemetry for a provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderHealthDto {
    pub circuit_state: String,
    pub ewma_latency_ms: f64,
    #[serde(default)]
    pub ewma_ttft_ms: f64,
    #[serde(default)]
    pub ewma_tpot_ms: f64,
    pub error_rate: f64,
    pub in_flight: u32,
    pub cooldown_remaining_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_requests: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_tokens: Option<u64>,
    pub total_requests: u64,
    pub total_failures: u64,
    pub total_rate_limits: u64,
    pub peak_ewma_score: f64,
}

/// Provider metadata DTO (`GET /v1/providers`, `POST /v1/providers`, `GET /v1/providers/{id}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderResponse {
    pub provider_id: String,
    pub display_name: String,
    pub protocol: ProviderProtocol,
    pub base_url: String,
    pub env_api_key_names: Vec<String>,
    pub auth_scheme: ProviderAuthScheme,
    pub default_headers: BTreeMap<String, String>,
    pub quirks: ProviderQuirks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tpm: Option<u32>,
    pub enabled: bool,
    pub builtin: bool,
    /// True when `SecretVault` holds a credential for this provider or `auth_scheme` is `none`.
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<ProviderHealthDto>,
}

/// `GET /v1/providers` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListProvidersResponse {
    pub providers: Vec<ProviderResponse>,
}

/// `GET /v1/models` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListModelsResponse {
    pub models: Vec<ModelResponse>,
}

/// Request body for `POST /v1/models/{model_id}/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelHealthRequest {
    pub health: ModelHealthStatus,
}

/// Request body for `POST /v1/models/route`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteModelRequest {
    pub policy: RoutingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default)]
    pub budget_pressure_restrict_premium: bool,
}

/// Response for `POST /v1/models/route`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingDecisionResponse {
    pub selected_model_id: String,
    pub provider: String,
    pub cost_tier: ModelCostTier,
    pub fallback_used: bool,
    pub budget_tier_restricted: bool,
    pub reason: String,
    pub skipped_models: Vec<SkippedModelReason>,
    pub candidate_chain: Vec<String>,
}

/// Opt-in exact-key LLM response cache policy carried optionally on `/v1/llm/chat/completions`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LlmCachePolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_cache_ttl_seconds")]
    pub ttl_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default)]
    pub force: bool,
}

const fn default_cache_ttl_seconds() -> u64 {
    300
}

/// Request body for `POST /v1/plans` (`CAP-012` Step 4.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePlanRequest {
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(default)]
    pub planner_config: PlannerConfig,
    #[serde(default)]
    pub capability_ceiling: Vec<CapabilityGrantDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_agent_ids: Option<Vec<AgentId>>,
    #[serde(default = "default_true")]
    pub auto_execute: bool,
}

/// Append-only plan revision audit entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRevisionDto {
    pub revision_id: Uuid,
    pub plan_id: PlanId,
    pub plan_version: u32,
    pub planner_model_id: String,
    pub status: PlanStatus,
    pub plan: ExecutionPlan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response returned by `POST /v1/plans`, `GET /v1/plans/{plan_id}`, `approve`, and `replan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPlanResponse {
    pub plan: ExecutionPlan,
    #[serde(default)]
    pub revisions: Vec<PlanRevisionDto>,
    #[serde(default)]
    pub submitted_task_ids_by_node: BTreeMap<String, TaskId>,
}

/// Response returned by `GET /v1/plans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPlansResponse {
    pub plans: Vec<ExecutionPlan>,
}

/// Request body for `POST /v1/plans/{plan_id}/replan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerReplanRequest {
    pub failed_node_key: String,
    pub failure_reason: String,
}

/// Reference to a scoped blackboard key for context assembly (`CAP-012` Step 4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlackboardKeyRef {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
}

/// Explicit artifact handle reference for context assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextArtifactRef {
    pub label: String,
    pub digest: ContentDigest,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hint: Option<String>,
}

/// Request body for `POST /v1/context/build`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildContextRequest {
    pub workflow_id: WorkflowId,
    pub target_task_id: TaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_model_id: Option<String>,
    #[serde(default)]
    pub upstream_task_ids: Vec<TaskId>,
    #[serde(default)]
    pub blackboard_keys: Vec<BlackboardKeyRef>,
    #[serde(default)]
    pub artifact_refs: Vec<ContextArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_config: Option<ContextBudgetConfig>,
}

/// Response returned by `POST /v1/context/build`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBundleResponse {
    pub bundle: ContextBundle,
}

/// Response returned by `GET /v1/workflows/{workflow_id}/context-bundles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListContextBundlesResponse {
    pub bundles: Vec<ContextBundle>,
}

/// Request body for `POST /v1/verifications/run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunVerificationRequest {
    pub workflow_id: WorkflowId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<PlanId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    pub target_output: serde_json::Value,
    pub policy: VerificationPolicy,
    #[serde(default)]
    pub capability_ceiling: Vec<CapabilityGrantDto>,
}

/// Stored verification record DTO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationRecordDto {
    pub verification_id: VerificationId,
    pub workflow_id: WorkflowId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<PlanId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    pub verdict: VerificationVerdict,
    pub policy: VerificationPolicy,
    pub outcomes: Vec<VerificationCheckOutcome>,
    pub remediation_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_model_id: Option<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade_summary: Option<VerificationCascadeSummary>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response returned by `POST /v1/verifications/run` and `GET /v1/verifications/{verification_id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationResponse {
    pub verification: VerificationRecordDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replan_triggered_plan: Option<ExecutionPlanResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_directive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surgical_repair: Option<SurgicalRepairDirective>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade_summary: Option<VerificationCascadeSummary>,
}

/// Response returned by `GET /v1/workflows/{workflow_id}/verifications`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListVerificationsResponse {
    pub verifications: Vec<VerificationRecordDto>,
}

// ── Phase 6 Step 6.1: Multi-Tenancy, API Keys & Audit Export DTOs ────────────

/// `POST /v1/quarantine/extract` request (CaMeL-style `Q-LLM` structured extraction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuarantinedExtractRequest {
    pub task_id: TaskId,
    pub attempt_epoch: u64,
    pub untrusted_text: String,
    pub extraction_goal: String,
    pub output_schema: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_policy: Option<RoutingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<QuarantinedExtractPolicy>,
}

/// `POST /v1/quarantine/extract` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuarantinedExtractResponse {
    pub extracted: serde_json::Value,
    pub have_enough_information: bool,
    pub model_id: String,
    pub provider_id: String,
    pub token_usage: serde_json::Value,
}

/// `POST /v1/tasks/{task_id}/worker-complete` request (serverless `http_push` callback).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerCompleteRequest {
    pub attempt_epoch: u64,
    pub output: serde_json::Value,
}

/// `POST /v1/tasks/{task_id}/worker-fail` request (serverless `http_push` callback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerFailRequest {
    pub attempt_epoch: u64,
    pub error: String,
    #[serde(default)]
    pub retryable: bool,
}

/// `POST /v1/tenants` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTenantRequest {
    pub tenant_id: TenantId,
    pub display_name: String,
    #[serde(default)]
    pub quota: TenantQuota,
}

/// `PATCH /v1/tenants/{tenant_id}` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTenantRequest {
    pub status: TenantStatus,
}

/// Single tenant DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantResponse {
    pub tenant: TenantRecord,
}

/// `GET /v1/tenants` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTenantsResponse {
    pub tenants: Vec<TenantRecord>,
}

/// `POST /v1/auth/keys` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateApiKeyRequest {
    pub tenant_id: TenantId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub roles: Vec<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_seconds: Option<u64>,
}

/// Non-secret metadata for an API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyDto {
    pub key_id: Uuid,
    pub tenant_id: TenantId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub key_prefix: String,
    #[serde(default)]
    pub masked_key: String,
    #[serde(default)]
    pub retrievable: bool,
    pub roles: Vec<Role>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub total_requests: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

fn default_true_api() -> bool {
    true
}

/// `POST /v1/tenants/{tenant_id}/api-keys/{key_id}/reveal` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealApiKeyResponse {
    pub key_id: Uuid,
    pub api_key: String,
    pub masked_key: String,
}

/// `POST /v1/tenants/{tenant_id}/api-keys/{key_id}/rotate` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateApiKeyRequest {
    #[serde(default = "default_true_api")]
    pub revoke_old: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Single log entry returned by `GET /v1/tenants/{tenant_id}/projects/{project_id}/logs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectLogEntryDto {
    pub log_id: String,
    pub timestamp: String,
    pub severity: String,
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_key_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i32>,
    pub latency_ms: i64,
    pub cost_nano_usd: i64,
    pub message: String,
    #[serde(default)]
    pub details: serde_json::Value,
}

/// `GET /v1/tenants/{tenant_id}/projects/{project_id}/logs` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListProjectLogsResponse {
    pub project_id: String,
    pub project_slug: String,
    pub critical_count: usize,
    pub warning_count: usize,
    pub total_count: usize,
    pub logs: Vec<ProjectLogEntryDto>,
}

/// `POST /v1/auth/keys` response (returns `plaintext_key` ONCE on creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateApiKeyResponse {
    pub key: ApiKeyDto,
    pub plaintext_key: String,
}

/// `GET /v1/auth/keys` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListApiKeysResponse {
    pub keys: Vec<ApiKeyDto>,
}

/// `GET /v1/audit/export` response with tamper-evident SHA-256 bundle digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditExportResponse {
    pub tenant_id: TenantId,
    #[serde(with = "time::serde::rfc3339")]
    pub exported_at: OffsetDateTime,
    pub event_count: usize,
    pub bundle_digest: ContentDigest,
    pub events: Vec<EventItemDto>,
}

/// `GET /v1/dashboard/summary` consolidated operator snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardSummaryResponse {
    pub tenant_id: String,
    pub auth_mode: String,
    pub health: HealthResponse,
    pub metrics: MetricsSnapshotResponse,
    pub active_tasks_count: u64,
    pub queued_tasks_count: u64,
    pub paused_tasks_count: u64,
    pub completed_tasks_count: u64,
    pub failed_tasks_count: u64,
    pub pending_approvals_count: u64,
    pub workers_online: u64,
    pub workers_draining: u64,
    pub workers_remote: u64,
    pub recent_events: Vec<EventItemDto>,
}

/// `GET /v1/approvals/pending` tenant-scoped human-in-the-loop queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingApprovalsResponse {
    pub outcome_unknown_effects: Vec<EffectResponse>,
    pub pending_plans: Vec<ExecutionPlan>,
    pub quarantined_tools: Vec<ToolResponse>,
}

/// Active agent run inside a workflow (`GET /v1/workflows`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveAgentRunDto {
    pub task_id: TaskId,
    pub agent_id: AgentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<Uuid>,
    pub attempt_epoch: AttemptEpoch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<String>,
    pub state: TaskState,
    pub elapsed_ms: u64,
}

/// Per-workflow real-time progress, honest ETA, and savings summary (`GET /v1/workflows`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowProgressDto {
    pub workflow_id: WorkflowId,
    pub status: String,
    pub total_tasks: u64,
    pub completed_tasks: u64,
    pub running_tasks: u64,
    pub paused_tasks: u64,
    pub failed_tasks: u64,
    pub progress_pct: f64,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_ms: Option<u64>,
    pub active_agents: Vec<ActiveAgentRunDto>,
    pub spent_nano_usd: u64,
    pub saved_nano_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub replayed_calls: u64,
    pub cache_hits: u64,
}

/// `GET /v1/workflows` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListWorkflowsResponse {
    pub workflows: Vec<WorkflowProgressDto>,
}

/// Aggregate spend, token, and savings totals (`GET /v1/analytics/timeseries`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsTotalsDto {
    pub spent_measured_nano_usd: u64,
    pub spent_estimated_nano_usd: u64,
    pub saved_replay_nano_usd: u64,
    pub saved_cache_nano_usd: u64,
    pub total_saved_nano_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub tokens_per_sec_recent: f64,
    pub cost_per_completed_task_nano_usd: u64,
    pub context_offloaded_bytes: u64,
    pub tasks_completed: u64,
    pub tasks_failed: u64,
    #[serde(default)]
    pub compactions_triggered: u64,
    #[serde(default)]
    pub compaction_tokens_saved: u64,
    #[serde(default)]
    pub tool_batches_executed: u64,
    #[serde(default)]
    pub tool_batch_items_executed: u64,
}

/// Safety & resilience events blocked or recovered by ORBIT (`GET /v1/analytics/timeseries`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SafetyShieldDto {
    pub crashes_recovered: u64,
    pub outcome_unknown_paused: u64,
    pub watchdog_loops_stopped: u64,
    pub taint_blocks: u64,
    pub mcp_rugpulls_quarantined: u64,
    pub capability_denials: u64,
    pub provider_failovers: u64,
    #[serde(default)]
    pub loops_healed: u64,
    #[serde(default)]
    pub steering_interventions: u64,
}

/// Request body for `POST /v1/tasks/{task_id}/steer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerTaskRequest {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default)]
    pub persistent: bool,
}

/// Durable steering directive record returned by steering endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteeringDirectiveDto {
    pub directive_id: String,
    pub task_id: String,
    pub source: String,
    pub actor: String,
    pub message: String,
    pub status: String,
    #[serde(default)]
    pub persistent: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_attempt_epoch: Option<u64>,
}

/// Response returned by `DELETE /v1/tasks/{task_id}/steer/{directive_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearSteeringResponse {
    pub task_id: String,
    pub directive_id: String,
    pub cleared: bool,
}

/// Response body for `GET /v1/tasks/{task_id}/steering`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSteeringResponse {
    pub task_id: String,
    pub directives: Vec<SteeringDirectiveDto>,
}

/// Time-bucketed spend, savings, tokens, and task outcomes (`GET /v1/analytics/timeseries`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyticsBucketDto {
    #[serde(with = "time::serde::rfc3339")]
    pub bucket_start: OffsetDateTime,
    pub spent_nano_usd: u64,
    pub saved_nano_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tasks_completed: u64,
    pub tasks_failed: u64,
}

/// Per-provider usage & latency breakdown (`GET /v1/analytics/timeseries`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUsageDto {
    pub provider: String,
    pub calls: u64,
    pub fallbacks: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub spent_nano_usd: u64,
    pub avg_latency_ms: u64,
}

/// Per-model usage & savings breakdown (`GET /v1/analytics/timeseries`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsageDto {
    pub model: String,
    pub provider: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub spent_nano_usd: u64,
    pub cache_hits: u64,
    pub replayed_calls: u64,
}

/// `GET /v1/analytics/timeseries` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsTimeseriesResponse {
    pub range: String,
    pub totals: AnalyticsTotalsDto,
    pub safety_shield: SafetyShieldDto,
    pub buckets: Vec<AnalyticsBucketDto>,
    pub by_provider: Vec<ProviderUsageDto>,
    pub by_model: Vec<ModelUsageDto>,
}

/// `POST /v1/demo/simulate` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoSimulationResponse {
    pub workflow_id: String,
    pub task_ids: Vec<String>,
    pub message: String,
}

/// `PUT /v1/tenant/provider-keys/{provider}` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertTenantProviderKeyRequest {
    pub api_key: String,
}

/// Metadata-only view of a tenant's BYOK provider key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProviderKeyMetaDto {
    #[serde(default)]
    pub key_id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub key_version: i32,
    #[serde(default)]
    pub priority_rank: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub role_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_balance_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_remaining_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_checked_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    pub updated_at: String,
}

/// `POST /v1/tenants/{tenant_id}/provider-keys` request (`+ Add Key`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateNamedProviderKeyRequest {
    pub name: String,
    pub provider: String,
    pub api_key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub role_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_balance_usd: Option<f64>,
    #[serde(default)]
    pub verify: bool,
}

/// `PATCH /v1/tenants/{tenant_id}/provider-keys/{key_id}` request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateNamedProviderKeyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_rank: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_balance_usd: Option<Option<f64>>,
}

/// `PUT /v1/tenants/{tenant_id}/provider-keys/order` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderProviderKeysRequest {
    pub key_ids: Vec<String>,
}

/// `DELETE /v1/tenants/{tenant_id}/provider-keys/{key_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteNamedProviderKeyResponse {
    pub key_id: String,
    pub deleted: bool,
}

/// `POST /v1/tenants/{tenant_id}/provider-keys/{key_id}/verify` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyProviderKeyResponse {
    pub key_id: String,
    pub provider: String,
    #[serde(default)]
    pub ok: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub message: String,
    pub checked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_remaining_nano_usd: Option<i64>,
}

/// `PATCH /v1/tenants/{tenant_id}/api-keys/{key_id}` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameApiKeyRequest {
    pub name: String,
}

/// Project DTO for `/v1/tenants/{tenant_id}/projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDto {
    pub project_id: String,
    pub tenant_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_nano_usd: Option<i64>,
    pub daily_spent_nano_usd: i64,
    pub budget_day_utc: String,
    pub protection_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_preset_override: Option<String>,
    pub routing_mode: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "allowed_provider_key_ids"
    )]
    pub pinned_provider_key_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_config_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_config: Option<serde_json::Value>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// `GET /v1/tenants/{tenant_id}/projects` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListProjectsResponse {
    pub projects: Vec<ProjectDto>,
}

/// Deserializes `Option<Option<T>>` so that an omitted JSON field becomes `None`
/// while an explicit JSON `null` becomes `Some(None)`.
pub fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

/// `GET /v1/gateway/runs/{run_id}` DTO (zero secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayRunDto {
    pub run_id: String,
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_key_name: Option<String>,
    pub selected_provider: String,
    pub selected_model: String,
    #[serde(default)]
    pub parent_run_ids: Vec<String>,
    pub summary_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_digest: Option<String>,
    pub payload_bytes: u64,
    pub taint_state: orbit_core::TaintState,
    pub created_at: String,
    pub expires_at: String,
}

/// `GET /v1/gateway/runs` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListGatewayRunsResponse {
    pub runs: Vec<GatewayRunDto>,
}

/// `POST /v1/tenants/{tenant_id}/projects` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    #[serde(default)]
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_nano_usd: Option<i64>,
    #[serde(default = "default_true")]
    pub protection_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_preset_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_mode: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "allowed_provider_key_ids"
    )]
    pub pinned_provider_key_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_config_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_config: Option<serde_json::Value>,
}

/// `PATCH /v1/tenants/{tenant_id}/projects/{project_id}` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProjectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub description: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub daily_budget_nano_usd: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection_enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub pii_preset_override: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_mode: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "allowed_provider_key_ids",
        deserialize_with = "deserialize_double_option"
    )]
    pub pinned_provider_key_ids: Option<Option<Vec<String>>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_model: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub routing_config_json: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub routing_config: Option<Option<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// OpenAI-compatible fail-fast gateway configuration error details (zero secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayErrorDetails {
    pub requested_model: String,
    pub resolved_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub available_providers: Vec<String>,
    pub available_key_names: Vec<String>,
    pub pinned_key_names: Vec<String>,
    pub configured_roles: Vec<String>,
    pub suggested_fixes: Vec<String>,
    pub docs_url: String,
}

/// Inner OpenAI-compatible error body for fail-fast gateway rejections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayErrorBody {
    #[serde(rename = "type")]
    pub error_type: String,
    pub code: String,
    pub param: String,
    pub message: String,
    pub retryable: bool,
    pub details: GatewayErrorDetails,
}

/// OpenAI-compatible structured fail-fast gateway error response (`{ "error": { ... } }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayErrorResponse {
    pub error: GatewayErrorBody,
}

impl GatewayErrorResponse {
    #[must_use]
    pub fn from_route_failure(f: &orbit_core::GatewayRouteFailure) -> Self {
        let code = f.code.as_str().to_string();
        Self {
            error: GatewayErrorBody {
                error_type: "orbit_configuration_error".to_string(),
                code: code.clone(),
                param: f.param.clone(),
                message: f.message.clone(),
                retryable: false,
                details: GatewayErrorDetails {
                    requested_model: f.requested_model.clone(),
                    resolved_provider: f.resolved_provider.clone(),
                    project: f.project.clone(),
                    available_providers: f.available_providers.clone(),
                    available_key_names: f.available_key_names.clone(),
                    pinned_key_names: f.pinned_key_names.clone(),
                    configured_roles: f.configured_roles.clone(),
                    suggested_fixes: f.suggested_fixes.clone(),
                    docs_url: format!("/docs/errors/#{code}"),
                },
            },
        }
    }
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteProjectResponse {
    pub project_id: String,
    pub deleted: bool,
}

/// A single project-isolated memory entry (`proj:<slug>:` prefix stripped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemoryEntryDto {
    pub scope: String,
    pub scope_id: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub updated_at: String,
}

/// `POST /v1/tenants/{tenant_id}/projects/{project_id}/memory` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertProjectMemoryRequest {
    pub key: String,
    pub value: serde_json::Value,
    #[serde(default)]
    pub pinned: Option<bool>,
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}/memory/{key}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteProjectMemoryKeyResponse {
    pub project_id: String,
    pub slug: String,
    pub key: String,
    pub deleted: bool,
}

/// `GET /v1/tenants/{tenant_id}/projects/{project_id}/memory` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemoryListResponse {
    pub project_id: String,
    pub slug: String,
    pub entries: Vec<ProjectMemoryEntryDto>,
    pub total_count: usize,
}

/// `DELETE /v1/tenants/{tenant_id}/projects/{project_id}/memory` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearProjectMemoryResponse {
    pub project_id: String,
    pub slug: String,
    pub deleted_count: usize,
}

/// `GET /v1/tenant/provider-keys` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTenantProviderKeysResponse {
    pub keys: Vec<TenantProviderKeyMetaDto>,
}

/// `DELETE /v1/tenant/provider-keys/{provider}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTenantProviderKeyResponse {
    pub provider: String,
    pub deleted: bool,
}

/// Prepaid credit ledger entry DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditLedgerEntryDto {
    pub entry_id: String,
    pub kind: String,
    pub amount_nano_usd: i64,
    pub balance_after_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    pub description: String,
    pub created_at: String,
}

/// `GET /v1/tenant/credits` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantCreditsResponse {
    pub tenant_id: String,
    pub balance_nano_usd: i64,
    pub lifetime_credited_nano_usd: i64,
    pub lifetime_debited_nano_usd: i64,
    pub in_grace_period: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_ends_at: Option<String>,
    pub enforced: bool,
    pub ledger: Vec<CreditLedgerEntryDto>,
}

/// `POST /v1/tenants/{tenant_id}/credits/topup` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopupTenantCreditsRequest {
    pub amount_nano_usd: i64,
    #[serde(default)]
    pub external_ref: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub enforce_credits: Option<bool>,
}

/// `POST /v1/tenants/{tenant_id}/credits/topup` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopupTenantCreditsResponse {
    pub tenant_id: String,
    pub balance_nano_usd: i64,
    pub idempotent_replay: bool,
    pub entry: CreditLedgerEntryDto,
}

/// `POST /v1/tenants/{tenant_id}/credits/meter-storage` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterStorageRequest {
    pub milli_gb_days: u64,
    pub external_ref: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// `POST /v1/tenants/{tenant_id}/credits/meter-storage` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterStorageResponse {
    pub tenant_id: String,
    pub amount_nano_usd: i64,
    pub balance_nano_usd: i64,
    pub idempotent_replay: bool,
}

/// `PUT /v1/tenant/guardrails` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTenantGuardrailsRequest {
    #[serde(default)]
    pub pii_mode: Option<String>,
    #[serde(default)]
    pub pii_preset: Option<String>,
    #[serde(default)]
    pub daily_spend_cap_nano_usd: Option<u64>,
    #[serde(default)]
    pub enforce_loop_healing: Option<bool>,
    #[serde(default)]
    pub enforce_disclosed_tool_surface: Option<bool>,
}

/// `GET` / `PUT /v1/tenant/guardrails` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantGuardrailsResponse {
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_spend_cap_nano_usd: Option<u64>,
    pub enforce_loop_healing: bool,
    pub enforce_disclosed_tool_surface: bool,
    pub updated_at: String,
}

/// `GET /v1/admin/audit-log/verify` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAuditVerifyResponse {
    pub verified: bool,
    pub total_entries: u64,
    pub latest_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_broken_seq_id: Option<i64>,
}

/// `GET /v1/admin/overview` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOverviewResponse {
    pub total_tenants: u64,
    pub active_tenants: u64,
    pub suspended_tenants: u64,
    pub active_tasks: u64,
    pub paused_tasks: u64,
    pub failed_tasks: u64,
    pub total_credit_float_nano_usd: i64,
    pub total_lifetime_credited_nano_usd: i64,
    pub total_lifetime_debited_nano_usd: i64,
    pub total_active_api_keys: u64,
    pub total_byok_keys: u64,
    pub audit_chain: AdminAuditVerifyResponse,
}

/// Query parameters for `GET /v1/admin/tenants`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminTenantsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Summary row for `GET /v1/admin/tenants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTenantSummaryDto {
    pub tenant_id: String,
    pub display_name: String,
    pub status: String,
    pub balance_nano_usd: i64,
    pub enforced: bool,
    pub active_tasks: u64,
    pub active_api_keys: u64,
    pub byok_provider_count: u64,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(default)]
    pub has_gstin: bool,
    #[serde(default)]
    pub consent_withdrawn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_purge_at: Option<String>,
}

/// `GET /v1/admin/tenants` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTenantsResponse {
    pub tenants: Vec<AdminTenantSummaryDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

/// `POST /v1/admin/tenants` request (1-click pilot tenant provisioning).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCreateTenantRequest {
    #[serde(default)]
    pub tenant_id: Option<String>,
    pub display_name: String,
    #[serde(default)]
    pub owner_email: Option<String>,
    #[serde(default)]
    pub initial_credit_nano_usd: Option<i64>,
    #[serde(default)]
    pub initial_credit_ref: Option<String>,
    #[serde(default)]
    pub mint_initial_api_key: bool,
    #[serde(default)]
    pub key_label: Option<String>,
    #[serde(default)]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub daily_spend_cap_nano_usd: Option<i64>,
}

/// `POST /v1/admin/tenants` response.
/// `initial_api_key` is returned ONCE at creation time and never stored in audit logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCreateTenantResponse {
    pub tenant: TenantResponse,
    pub initial_balance_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_api_key_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_api_key_id: Option<String>,
}

/// Query parameters for `GET /v1/admin/members`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminMembersQuery {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Cross-tenant member row returned by `GET /v1/admin/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminMemberDto {
    pub member_id: String,
    pub tenant_id: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub role: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by_email: Option<String>,
    pub joined_at: String,
}

/// Cross-tenant pending team invite row returned by `GET /v1/admin/members` (never exposes token hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminInviteDto {
    pub invite_id: String,
    pub tenant_id: String,
    pub email: String,
    pub role: String,
    pub status: String,
    pub invited_by_email: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    pub created_at: String,
}

/// `GET /v1/admin/members` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminMembersResponse {
    pub members: Vec<AdminMemberDto>,
    pub invites: Vec<AdminInviteDto>,
    #[serde(default)]
    pub members_total: u64,
    #[serde(default)]
    pub members_has_more: bool,
    #[serde(default)]
    pub invites_total: u64,
    #[serde(default)]
    pub invites_has_more: bool,
}

/// `PATCH /v1/admin/tenants/{tenant_id}/members/{member_id}` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateMemberRoleRequest {
    pub role: String,
    #[serde(default)]
    pub force: bool,
}

/// `DELETE /v1/admin/tenants/{tenant_id}/members/{member_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDeleteMemberResponse {
    pub tenant_id: String,
    pub member_id: String,
    pub removed: bool,
}

/// `DELETE /v1/admin/tenants/{tenant_id}/invites/{invite_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDeleteInviteResponse {
    pub tenant_id: String,
    pub invite_id: String,
    pub revoked: bool,
}

/// Safe API key metadata (never contains key hash or plaintext).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminApiKeyMetaDto {
    pub key_id: String,
    pub name: String,
    pub key_prefix: String,
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub created_at: String,
}

/// `GET /v1/admin/tenants/{tenant_id}` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTenantDetailResponse {
    pub tenant: TenantResponse,
    pub credits: TenantCreditsResponse,
    pub byok_keys: Vec<TenantProviderKeyMetaDto>,
    pub guardrails: TenantGuardrailsResponse,
    pub api_keys: Vec<AdminApiKeyMetaDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<TenantProfileDto>,
}

/// `POST /v1/admin/tenants/{tenant_id}/status` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateTenantStatusRequest {
    pub status: String,
}

/// `PUT /v1/admin/tenants/{tenant_id}/quotas` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateTenantQuotasRequest {
    #[serde(default)]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub max_monthly_spend_nano_usd: Option<u64>,
    #[serde(default)]
    pub max_agents: Option<u32>,
    #[serde(default)]
    pub max_api_keys: Option<u32>,
}

/// `POST /v1/admin/tenants/{tenant_id}/api-keys/{key_id}/revoke` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminRevokeApiKeyResponse {
    pub tenant_id: String,
    pub key_id: String,
    pub revoked: bool,
}

/// `POST /v1/admin/tenants/{tenant_id}/credits/adjust` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAdjustCreditsRequest {
    pub amount_nano_usd: i64,
    pub kind: String,
    pub external_ref: String,
    pub description: String,
    #[serde(default)]
    pub enforce_credits: Option<bool>,
}

/// Query parameters for `GET /v1/admin/audit-log`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminAuditLogQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
}

/// Single entry in `GET /v1/admin/audit-log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAuditEntryDto {
    pub seq_id: i64,
    pub entry_id: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_ip: Option<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_resource: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_json: Option<serde_json::Value>,
    pub prev_hash: String,
    pub entry_hash: String,
    pub created_at: String,
}

/// `GET /v1/admin/audit-log` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAuditLogResponse {
    pub entries: Vec<AdminAuditEntryDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

/// Site announcement banner DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteAnnouncementBannerDto {
    pub enabled: bool,
    pub message: String,
    pub level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_url: Option<String>,
}

/// Supplier CGST Rule 46 tax configuration DTO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierTaxConfigDto {
    pub legal_name: String,
    pub address: String,
    pub state_name: String,
    pub state_code: String,
    pub sac_code: String,
    pub gst_registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_gstin: Option<String>,
    pub gst_rate_bps: u32,
    pub prices_gst_inclusive: bool,
    pub invoice_prefix: String,
}

/// `GET` / `PUT /v1/admin/platform-settings` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformSettingsDto {
    pub signup_mode: String,
    pub starter_grant_nano_usd: i64,
    pub inr_per_usd_rate_millis: i64,
    pub min_topup_usd_cents: i64,
    pub min_topup_inr_paise: i64,
    pub razorpay_enabled: bool,
    pub dodo_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement_banner: Option<SiteAnnouncementBannerDto>,
    #[serde(default)]
    pub maintenance_mode: bool,
    #[serde(default)]
    pub maintenance_message: String,
    #[serde(default = "default_auto_status_override")]
    pub status_override: String,
    #[serde(default)]
    pub promo_badge_text: String,
    #[serde(default)]
    pub site_updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_tax: Option<SupplierTaxConfigDto>,
    pub updated_at: String,
}

fn default_auto_status_override() -> String {
    "auto".to_string()
}

/// `PUT /v1/admin/platform-settings` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlatformSettingsRequest {
    #[serde(default)]
    pub signup_mode: Option<String>,
    #[serde(default)]
    pub starter_grant_nano_usd: Option<i64>,
    #[serde(default)]
    pub inr_per_usd_rate_millis: Option<i64>,
    #[serde(default)]
    pub min_topup_usd_cents: Option<i64>,
    #[serde(default)]
    pub min_topup_inr_paise: Option<i64>,
    #[serde(default)]
    pub razorpay_enabled: Option<bool>,
    #[serde(default)]
    pub dodo_enabled: Option<bool>,
    #[serde(default)]
    pub announcement_banner: Option<SiteAnnouncementBannerDto>,
    #[serde(default)]
    pub clear_announcement_banner: Option<bool>,
    #[serde(default)]
    pub maintenance_mode: Option<bool>,
    #[serde(default)]
    pub maintenance_message: Option<String>,
    #[serde(default)]
    pub status_override: Option<String>,
    #[serde(default)]
    pub promo_badge_text: Option<String>,
    #[serde(default)]
    pub supplier_tax: Option<SupplierTaxConfigDto>,
}

/// `GET /v1/public/site-config` safe read-only response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicSiteConfigDto {
    pub signup_mode: String,
    pub razorpay_enabled: bool,
    pub dodo_enabled: bool,
    pub min_topup_usd_cents: i64,
    pub min_topup_inr_paise: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement_banner: Option<SiteAnnouncementBannerDto>,
    #[serde(default)]
    pub maintenance_mode: bool,
    #[serde(default)]
    pub maintenance_message: String,
    #[serde(default = "default_auto_status_override")]
    pub status_override: String,
    #[serde(default)]
    pub promo_badge_text: String,
    #[serde(default)]
    pub site_updated_at: String,
}

/// `GET` / `PUT /v1/admin/kill-switches` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformKillSwitchesDto {
    pub global_drain_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_reason: Option<String>,
    pub sandbox_execution_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_disable_reason: Option<String>,
    pub updated_at: String,
}

/// `PUT /v1/admin/kill-switches` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlatformKillSwitchesRequest {
    #[serde(default)]
    pub global_drain_mode: Option<bool>,
    #[serde(default)]
    pub drain_reason: Option<String>,
    #[serde(default)]
    pub clear_drain_reason: Option<bool>,
    #[serde(default)]
    pub sandbox_execution_disabled: Option<bool>,
    #[serde(default)]
    pub sandbox_disable_reason: Option<String>,
    #[serde(default)]
    pub clear_sandbox_disable_reason: Option<bool>,
}

/// Query parameters for `GET /v1/admin/fleet/tasks`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminFleetTasksQuery {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Cross-tenant live task summary for `GET /v1/admin/fleet/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminLiveTaskDto {
    pub task_id: String,
    pub tenant_id: String,
    pub workflow_id: String,
    pub agent_id: String,
    pub status: String,
    pub attempt_epoch: u64,
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// `GET /v1/admin/fleet/tasks` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminFleetTasksResponse {
    pub tasks: Vec<AdminLiveTaskDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

/// `POST /v1/admin/tenants/{tenant_id}/kill-all` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTenantKillAllRequest {
    #[serde(default)]
    pub suspend_tenant: Option<bool>,
}

/// `POST /v1/admin/tenants/{tenant_id}/kill-all` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTenantKillAllResponse {
    pub tenant_id: String,
    pub cancelled_tasks: u64,
    pub released_leases: u64,
    pub tenant_suspended: bool,
}

/// `POST /v1/admin/tasks/{task_id}/cancel` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCancelTaskResponse {
    pub task_id: String,
    pub tenant_id: String,
    pub status: String,
}

/// Provider health & manual circuit override row for `GET /v1/admin/providers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminProviderStatusDto {
    pub provider_id: String,
    pub display_name: String,
    pub protocol: String,
    pub enabled: bool,
    pub builtin: bool,
    pub circuit_state: String,
    pub manual_override_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_override_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_override_expires_at: Option<String>,
    pub ewma_latency_ms: f64,
    pub error_rate: f64,
    pub in_flight: u32,
    pub cooldown_remaining_secs: u64,
    pub total_requests: u64,
    pub total_failures: u64,
    pub total_rate_limits: u64,
}

/// `GET /v1/admin/providers` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminProvidersResponse {
    pub providers: Vec<AdminProviderStatusDto>,
}

/// `PUT /v1/admin/providers/{provider_id}/circuit` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSetProviderCircuitRequest {
    pub mode: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

/// Metered credit pricing schedule in integer `NanoUsd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMeteringScheduleDto {
    pub gateway_call_nano_usd: i64,
    pub durable_step_nano_usd: i64,
    pub security_check_nano_usd: i64,
    pub sandbox_exec_nano_usd: i64,
    pub sandbox_vcpu_sec_nano_usd: i64,
    pub storage_gb_day_nano_usd: i64,
}

/// Per-model token pricing override DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPricingOverrideDto {
    pub provider_id: String,
    pub model_id: String,
    pub input_nano_usd_per_token: i64,
    pub output_nano_usd_per_token: i64,
}

/// `GET` / `PUT /v1/admin/pricing` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminPricingResponse {
    pub credit_schedule: CreditMeteringScheduleDto,
    pub model_pricing_overrides: Vec<ModelPricingOverrideDto>,
    pub updated_at: String,
}

/// Partial credit schedule override for `PUT /v1/admin/pricing`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMeteringScheduleOverrideDto {
    #[serde(default)]
    pub gateway_call_nano_usd: Option<i64>,
    #[serde(default)]
    pub durable_step_nano_usd: Option<i64>,
    #[serde(default)]
    pub security_check_nano_usd: Option<i64>,
    #[serde(default)]
    pub sandbox_exec_nano_usd: Option<i64>,
    #[serde(default)]
    pub sandbox_vcpu_sec_nano_usd: Option<i64>,
    #[serde(default)]
    pub storage_gb_day_nano_usd: Option<i64>,
}

/// `PUT /v1/admin/pricing` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAdminPricingRequest {
    #[serde(default)]
    pub credit_schedule: Option<CreditMeteringScheduleOverrideDto>,
    #[serde(default)]
    pub model_pricing_overrides: Option<Vec<ModelPricingOverrideDto>>,
}

/// Query parameters for `GET /v1/admin/security/shield`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminSecurityShieldQuery {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Security event item in `GET /v1/admin/security/shield`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSecurityShieldEventDto {
    pub seq_id: i64,
    pub tenant_id: String,
    pub workflow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub event_kind: String,
    pub detail_json: String,
    pub ts: String,
}

/// Aggregated event count in `GET /v1/admin/security/shield`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSecurityShieldKindCountDto {
    pub event_kind: String,
    pub count: u64,
}

/// `GET /v1/admin/security/shield` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSecurityShieldResponse {
    pub events: Vec<AdminSecurityShieldEventDto>,
    pub totals_by_kind: Vec<AdminSecurityShieldKindCountDto>,
}

/// `GET /v1/admin/system/vitals` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminSystemVitalsResponse {
    pub cpu_usage_pct: f32,
    pub cpu_cores: usize,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_usage_pct: f32,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
    pub disk_usage_pct: f32,
    pub os_name: String,
    pub arch: String,
    pub process_uptime_secs: u64,
    pub storage_backend: String,
    pub active_workers: usize,
    pub orbitd_version: String,
    pub oracle_watchdog_status: String,
    #[serde(default)]
    pub signer_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_active_kid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_trust_tier: Option<String>,
    #[serde(default)]
    pub quarantined_tasks_count: u64,
    #[serde(default)]
    pub conflicted_tasks_count: u64,
    #[serde(default)]
    pub scheduled_worker_cards_count: u64,
}

/// `POST /v1/admin/tenants/{tenant_id}/break-glass` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBreakGlassRequest {
    pub action: String,
    #[serde(default)]
    pub ttl_minutes: Option<u32>,
}

/// `POST /v1/admin/tenants/{tenant_id}/break-glass` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBreakGlassResponse {
    pub tenant_id: String,
    pub action: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// Query parameters for `GET /v1/admin/worker-cards`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminWorkerCardsQuery {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub trust_tier: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Cross-tenant Worker Card summary row for `GET /v1/admin/worker-cards`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminWorkerCardSummaryDto {
    pub card_id: String,
    pub tenant_id: String,
    pub slug: String,
    pub version_seq: u64,
    pub card_digest: String,
    pub model_pin: String,
    pub status: String,
    pub schedule_eligible: bool,
    pub highest_trust_tier: String,
    #[serde(default)]
    pub trust_tiers: std::collections::BTreeMap<String, String>,
    pub created_at: String,
}

/// `GET /v1/admin/worker-cards` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminWorkerCardsResponse {
    pub worker_cards: Vec<AdminWorkerCardSummaryDto>,
}

/// `POST /v1/admin/worker-cards/{card_id}/quarantine` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminQuarantineWorkerCardResponse {
    pub card: AdminWorkerCardSummaryDto,
    pub quarantined_risk_classes: usize,
}

/// Public `POST /v1/public/enterprise-leads` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicEnterpriseLeadRequest {
    pub company_name: String,
    pub contact_name: String,
    pub email: String,
    pub deployment_model: String,
    #[serde(default)]
    pub estimated_agents: Option<u32>,
    #[serde(default)]
    pub compliance_needs: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub website: Option<String>,
}

/// `POST /v1/public/enterprise-leads` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicEnterpriseLeadResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
}

/// `POST /v1/admin/webhooks/deliveries` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordWebhookDeliveryRequest {
    #[serde(default)]
    pub delivery_id: Option<String>,
    pub provider: String,
    pub event_type: String,
    pub external_payment_id: String,
    pub external_ref: String,
    #[serde(default)]
    pub tenant_id: Option<String>,
    pub currency: String,
    pub amount_minor_units: i64,
    pub computed_nano_usd: i64,
    pub signature_verified: bool,
    pub status: String,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub payload_sanitized_json: serde_json::Value,
}

/// Payment webhook delivery DTO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaymentWebhookDeliveryDto {
    pub delivery_id: String,
    pub provider: String,
    pub event_type: String,
    pub external_payment_id: String,
    pub external_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub currency: String,
    pub amount_minor_units: i64,
    pub computed_nano_usd: i64,
    pub signature_verified: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub payload_sanitized_json: serde_json::Value,
    pub replay_count: u32,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_replayed_at: Option<String>,
}

/// `GET /v1/admin/webhooks/deliveries` query parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdminWebhookDeliveriesQuery {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// `GET /v1/admin/webhooks/deliveries` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminWebhookDeliveriesResponse {
    pub deliveries: Vec<PaymentWebhookDeliveryDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

/// `POST /v1/admin/webhooks/deliveries/{delivery_id}/replay` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminWebhookReplayResponse {
    pub delivery: PaymentWebhookDeliveryDto,
    pub credited_now: bool,
    pub new_balance_nano_usd: i64,
}

/// Enterprise CRM lead DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseLeadDto {
    pub lead_id: String,
    pub company_name: String,
    pub contact_name: String,
    pub email: String,
    pub deployment_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_agents: Option<u32>,
    pub compliance_needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_tenant_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// `GET /v1/admin/enterprise/leads` query parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdminEnterpriseLeadsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /v1/admin/enterprise/leads` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminEnterpriseLeadsResponse {
    pub leads: Vec<EnterpriseLeadDto>,
}

/// `PATCH /v1/admin/enterprise/leads/{lead_id}` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateEnterpriseLeadRequest {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub assigned_tenant_id: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// Enterprise license registry record DTO (metadata only; never contains private seeds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseLicenseRecordDto {
    pub registry_id: String,
    pub license_id: String,
    pub kid: String,
    pub subject: String,
    pub tier: String,
    pub status: String,
    pub issued_at: String,
    pub expires_at: String,
    pub grace_hours: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<u32>,
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_orbit_version: Option<String>,
    pub ghcr_pull_token_issued: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eula_accepted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Copy-pasteable offline `orbit-keygen` CLI commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineKeygenCommandsDto {
    pub powershell: String,
    pub bash: String,
}

/// `GET /v1/admin/enterprise/licenses` query parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdminEnterpriseLicensesQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub expiring_within_days: Option<u32>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /v1/admin/enterprise/licenses` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminEnterpriseLicensesResponse {
    pub licenses: Vec<EnterpriseLicenseRecordDto>,
}

/// `POST /v1/admin/enterprise/licenses` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCreateEnterpriseLicenseRequest {
    #[serde(default)]
    pub license_id: Option<String>,
    pub kid: String,
    pub subject: String,
    pub tier: String,
    pub days: u32,
    #[serde(default)]
    pub grace_hours: u32,
    #[serde(default)]
    pub max_tenants: Option<u32>,
    #[serde(default)]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub deployment_binding: Option<String>,
    #[serde(default)]
    pub max_orbit_version: Option<String>,
    #[serde(default)]
    pub ghcr_pull_token_issued: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

/// `POST /v1/admin/enterprise/licenses` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCreateEnterpriseLicenseResponse {
    pub license: EnterpriseLicenseRecordDto,
    pub commands: OfflineKeygenCommandsDto,
}

/// `PATCH /v1/admin/enterprise/licenses/{registry_id}` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateEnterpriseLicenseRequest {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub ghcr_pull_token_issued: Option<bool>,
    #[serde(default)]
    pub eula_accepted: Option<bool>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// `POST /v1/admin/enterprise/licenses/command-preview` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminLicenseCommandPreviewRequest {
    pub kid: String,
    pub subject: String,
    pub tier: String,
    pub days: u32,
    #[serde(default)]
    pub grace_hours: u32,
    #[serde(default)]
    pub max_tenants: Option<u32>,
    #[serde(default)]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub deployment_binding: Option<String>,
    #[serde(default)]
    pub max_orbit_version: Option<String>,
}

/// Versioned DPDP Rule 3 consent metadata DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpdpConsentDto {
    pub consent_version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notice_purposes: Vec<String>,
    pub consented_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn_at: Option<String>,
}

/// Tenant invoicing & GST billing profile DTO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantBillingProfileDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_entity_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gstin: Option<String>,
}

/// Notification preferences DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantNotificationPreferencesDto {
    #[serde(default = "default_true")]
    pub low_balance_alerts: bool,
    #[serde(default = "default_true")]
    pub billing_receipts: bool,
    #[serde(default = "default_true")]
    pub security_key_alerts: bool,
    #[serde(default)]
    pub weekly_usage_digest: bool,
}

impl Default for TenantNotificationPreferencesDto {
    fn default() -> Self {
        Self {
            low_balance_alerts: true,
            billing_receipts: true,
            security_key_alerts: true,
            weekly_usage_digest: false,
        }
    }
}

/// Progressive onboarding & billing profile DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProfileDto {
    pub tenant_id: String,
    pub account_type: String,
    pub workspace_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub notification_preferences: TenantNotificationPreferencesDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compliance_preset: Option<String>,
    pub onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<DpdpConsentDto>,
    pub billing: TenantBillingProfileDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_purge_at: Option<String>,
    pub updated_at: String,
}

/// `GET /v1/tenant/profile` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProfileResponse {
    pub tenant_id: String,
    pub onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<TenantProfileDto>,
}

/// `PUT /v1/tenant/profile` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertTenantProfileRequest {
    #[serde(default)]
    pub account_type: Option<String>,
    #[serde(default)]
    pub workspace_name: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub clear_avatar: Option<bool>,
    #[serde(default)]
    pub notification_preferences: Option<TenantNotificationPreferencesDto>,
    #[serde(default)]
    pub workspace_slug: Option<String>,
    #[serde(default)]
    pub organization_name: Option<String>,
    #[serde(default)]
    pub role_title: Option<String>,
    #[serde(default)]
    pub team_size: Option<String>,
    #[serde(default)]
    pub compliance_preset: Option<String>,
    #[serde(default)]
    pub onboarding_completed: Option<bool>,
    #[serde(default)]
    pub consent_accepted: Option<bool>,
    #[serde(default)]
    pub consent_version: Option<String>,
    #[serde(default)]
    pub notice_purposes: Option<Vec<String>>,
    #[serde(default)]
    pub actor_email: Option<String>,
    #[serde(default)]
    pub apply_compliance_preset: Option<bool>,
    #[serde(default)]
    pub billing: Option<TenantBillingProfileDto>,
}

/// Checkout order DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutOrderDto {
    pub order_id: String,
    pub tenant_id: String,
    pub provider: String,
    pub pack_id: String,
    pub currency: String,
    pub amount_minor_units: i64,
    pub expected_nano_usd: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_payment_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// `POST /v1/admin/billing/orders` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCheckoutOrderRequest {
    pub order_id: String,
    pub tenant_id: String,
    pub provider: String,
    pub pack_id: String,
    pub currency: String,
    pub amount_minor_units: i64,
    pub expected_nano_usd: i64,
}

/// `PATCH /v1/admin/billing/orders/{order_id}` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckoutOrderRequest {
    pub status: String,
    #[serde(default)]
    pub external_payment_id: Option<String>,
}

/// CGST Rule 46 sequential invoice DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingInvoiceDto {
    pub invoice_id: String,
    pub invoice_number: String,
    pub fy_code: String,
    pub sequence_no: u64,
    pub tenant_id: String,
    pub external_ref: String,
    pub provider: String,
    pub external_payment_id: String,
    pub document_kind: String,
    pub tax_mode: String,
    pub currency: String,
    pub taxable_minor_units: i64,
    pub cgst_minor_units: i64,
    pub sgst_minor_units: i64,
    pub igst_minor_units: i64,
    pub total_minor_units: i64,
    pub credited_nano_usd: i64,
    pub sac_code: String,
    pub reverse_charge: bool,
    pub place_of_supply: String,
    pub supplier_snapshot_json: serde_json::Value,
    pub buyer_snapshot_json: serde_json::Value,
    pub line_description: String,
    pub issued_at: String,
}

/// `GET /v1/tenant/invoices` and `GET /v1/admin/billing/invoices` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListBillingInvoicesResponse {
    pub invoices: Vec<BillingInvoiceDto>,
}

/// `POST /v1/admin/billing/invoices/issue` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueBillingInvoiceRequest {
    pub tenant_id: String,
    pub external_ref: String,
    pub provider: String,
    pub external_payment_id: String,
    pub currency: String,
    pub amount_minor_units: i64,
    pub credited_nano_usd: i64,
    #[serde(default)]
    pub line_description: Option<String>,
}

/// `POST /v1/admin/billing/invoices/issue` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueBillingInvoiceResponse {
    pub created_now: bool,
    pub invoice: BillingInvoiceDto,
}

/// `GET /v1/tenant/privacy/export` zero-secret DPDP JSON export response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantPrivacyExportResponse {
    pub exported_at: String,
    pub export_sha256: String,
    pub tenant: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<TenantProfileDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guardrails: Option<TenantGuardrailsResponse>,
    pub byok_provider_hints: Vec<TenantProviderKeyMetaDto>,
    pub api_keys: Vec<AdminApiKeyMetaDto>,
    pub credit_account: TenantCreditsResponse,
    pub credit_ledger: Vec<CreditLedgerEntryDto>,
    pub invoices: Vec<BillingInvoiceDto>,
}

/// `POST /v1/tenant/privacy/withdraw-consent` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawConsentRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /v1/tenant/privacy/withdraw-consent` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawConsentResponse {
    pub tenant_id: String,
    pub withdrawn_at: String,
    pub revoked_api_keys: u64,
    pub tenant_status: String,
}

/// `POST /v1/tenant/privacy/delete-workspace` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteWorkspaceRequest {
    pub confirmation: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /v1/tenant/privacy/delete-workspace` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteWorkspaceResponse {
    pub tenant_id: String,
    pub deletion_requested_at: String,
    pub scheduled_purge_at: String,
    pub cancelled_tasks: u64,
    pub revoked_api_keys: u64,
    pub deleted_byok_keys: u64,
    pub retained_invoices_note: String,
}

/// `POST /v1/admin/alerts/low-balance/claim` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimLowBalanceAlertsRequest {
    #[serde(default)]
    pub threshold_nano_usd: Option<i64>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Claimed low-balance alert candidate DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowBalanceAlertCandidateDto {
    pub tenant_id: String,
    pub alert_kind: String,
    pub balance_nano_usd: i64,
    pub threshold_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_email: Option<String>,
}

/// `POST /v1/admin/alerts/low-balance/claim` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimLowBalanceAlertsResponse {
    pub alerts: Vec<LowBalanceAlertCandidateDto>,
}

/// `GET /v1/tenant/activation` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantActivationStatusDto {
    pub onboarding_completed: bool,
    pub byok_configured: bool,
    pub guardrails_configured: bool,
    pub api_key_minted: bool,
    pub first_governed_request_received: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_request_at: Option<String>,
    pub completed_steps: u8,
    pub total_steps: u8,
}

/// Organization workspace member DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantMemberDto {
    pub member_id: String,
    pub tenant_id: String,
    pub email: String,
    pub role: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by_email: Option<String>,
    pub joined_at: String,
}

/// Organization team invite DTO (never contains raw invite token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantInviteDto {
    pub invite_id: String,
    pub tenant_id: String,
    pub email: String,
    pub role: String,
    pub status: String,
    pub invited_by_email: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    pub created_at: String,
}

/// `GET /v1/tenant/team` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTenantTeamResponse {
    pub members: Vec<TenantMemberDto>,
    pub invites: Vec<TenantInviteDto>,
}

/// `POST /v1/tenant/team/invites` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTenantInviteRequest {
    pub email: String,
    pub role: String,
    #[serde(default)]
    pub invited_by_email: Option<String>,
}

/// `POST /v1/tenant/team/invites` response (one-time `invite_token`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTenantInviteResponse {
    pub invite: TenantInviteDto,
    pub invite_token: String,
}

/// `POST /v1/admin/team/invites/accept` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptTenantInviteRequest {
    pub invite_token: String,
    pub accepting_email: String,
}

/// `POST /v1/admin/team/invites/accept` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptTenantInviteResponse {
    pub tenant_id: String,
    pub role: String,
    pub member: TenantMemberDto,
}

/// `GET /v1/admin/team/memberships` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListUserMembershipsResponse {
    pub memberships: Vec<TenantMemberDto>,
}

/// `GET /v1/public/status` sanitized public status response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicStatusResponse {
    pub status: String,
    pub drain_mode: bool,
    pub storage_healthy: bool,
    pub uptime_secs: u64,
    pub version: String,
    pub providers_healthy: u32,
    pub providers_degraded: u32,
    pub providers_total: u32,
    pub checked_at: String,
}

/// Top-level KPIs for `GET /v1/tenants/{tenant_id}/dashboard`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DashboardKpisDto {
    pub orbit_balance_nano_usd: i64,
    pub enforce_credits: bool,
    pub approx_provider_bill_nano_usd: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub tokens_exact_ratio: f64,
    pub total_requests: i64,
    pub total_runs: i64,
    pub success_rate_pct: f64,
    pub p50_latency_ms: i64,
    pub crashes_recovered: i64,
    pub failovers_recovered: i64,
    pub duplicates_prevented: i64,
    pub loops_stopped: i64,
    pub pii_masked_count: i64,
    pub estimated_saved_nano_usd: i64,
}

/// Time-series bucket for `GET /v1/tenants/{tenant_id}/dashboard`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardTimeseriesBucketDto {
    pub bucket_ts: String,
    pub requests: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub approx_provider_bill_nano_usd: i64,
    pub orbit_deducted_nano_usd: i64,
    pub crashes_recovered: i64,
    pub failovers: i64,
    pub loops_stopped: i64,
    pub pii_masked: i64,
    pub outcome_unknown_paused: i64,
}

/// Exact `NanoUsd` ORBIT fee breakdown by category.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrbitDeductionBreakdownDto {
    pub gateway_calls: i64,
    pub durable_steps: i64,
    pub security_checks: i64,
    pub sandbox_compute: i64,
    pub storage_gb_day: i64,
}

/// Per-named-BYOK-key health, traffic, and cost statistics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderKeyStatDto {
    pub key_id: String,
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub priority_rank: i32,
    pub enabled: bool,
    pub requests: i64,
    pub traffic_share_pct: f64,
    pub succeeded: i64,
    pub rate_limited_429: i64,
    pub upstream_errors_5xx: i64,
    pub auth_quota_errors: i64,
    pub failovers_away: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub p50_ms: i64,
    pub p95_ms: i64,
    pub approx_cost_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_balance_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_remaining_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_remaining_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
}

/// Per-named-ORBIT-access-key (`orb_...`) usage summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrbitApiKeyStatDto {
    pub key_id: String,
    pub name: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub requests: i64,
    pub projects_touched: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub revoked: bool,
}

/// Per-(provider, model) estimated bill breakdown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelBillBreakdownDto {
    pub provider: String,
    pub model: String,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub input_rate_per_1m_usd: f64,
    pub output_rate_per_1m_usd: f64,
    pub tokens_exact: bool,
    pub approx_cost_nano_usd: i64,
}

/// Per-project daily cap & token summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardProjectSummaryDto {
    pub project_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_nano_usd: Option<i64>,
    pub daily_spent_nano_usd: i64,
    pub total_tokens: i64,
    pub requests: i64,
    pub status: String,
}

/// Crash, failover, loop, PII, or `OUTCOME_UNKNOWN` incident item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardIncidentDto {
    pub ts: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_key_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_key_name: Option<String>,
    pub plain_summary: String,
    pub saved_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_epoch: Option<i64>,
}

/// Exact ORBIT recharge & coin deduction ledger row for `/dashboard`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardLedgerRowDto {
    pub entry_id: String,
    pub ts: String,
    pub entry_type: String,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_or_ref: Option<String>,
    pub quantity: i64,
    pub unit_rate_label: String,
    pub delta_nano_usd: i64,
    pub balance_after_nano_usd: i64,
}

/// `GET /v1/tenants/{tenant_id}/dashboard` complete analytics payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TenantDashboardResponse {
    pub tenant_id: String,
    pub range: String,
    pub from_ts: String,
    pub to_ts: String,
    pub kpis: DashboardKpisDto,
    pub timeseries: Vec<DashboardTimeseriesBucketDto>,
    pub orbit_deduction_breakdown: OrbitDeductionBreakdownDto,
    pub provider_key_stats: Vec<ProviderKeyStatDto>,
    pub orbit_api_key_stats: Vec<OrbitApiKeyStatDto>,
    pub model_bill_breakdown: Vec<ModelBillBreakdownDto>,
    pub project_summaries: Vec<DashboardProjectSummaryDto>,
    pub incident_feed: Vec<DashboardIncidentDto>,
    pub ledger: Vec<DashboardLedgerRowDto>,
}

/// Request body for `POST /v1/tasks/{task_id}/provenance/declassify` (P2.1 CaMeL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclassifyProvenanceRequest {
    pub value_ref: String,
    pub sink_tool_name: String,
    #[serde(default)]
    pub reason: String,
}

/// Response for `POST /v1/tasks/{task_id}/provenance/declassify` (P2.1 CaMeL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclassifyProvenanceResponse {
    pub task_id: TaskId,
    pub value_ref: String,
    pub sink_tool_name: String,
    pub declassified: bool,
}

// =========================================================================
// Coordinated Workspaces & STORM Optimistic Patch Commits (F1)
// =========================================================================

/// Request body for `POST /v1/workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterWorkspaceRequest {
    pub name: String,
    pub root_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default)]
    pub enforcement_policy: WorkspaceEnforcementPolicy,
}

/// Authoritative workspace record returned by workspace control-plane endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDto {
    pub workspace_id: WorkspaceId,
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub name: String,
    pub root_path: String,
    pub enforcement_policy: WorkspaceEnforcementPolicy,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response for `GET /v1/workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWorkspacesResponse {
    pub workspaces: Vec<WorkspaceDto>,
}

/// Authoritative version metadata for a file tracked inside a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileDto {
    pub workspace_id: WorkspaceId,
    pub rel_path: String,
    pub file_version: u64,
    pub content_sha256: ContentDigest,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_epoch: Option<AttemptEpoch>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Response for `GET /v1/workspaces/{workspace_id}/files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWorkspaceFilesResponse {
    pub workspace_id: WorkspaceId,
    pub files: Vec<WorkspaceFileDto>,
}

/// Response for `GET /v1/workspaces/{workspace_id}/leases`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWorkspaceLeasesResponse {
    pub workspace_id: WorkspaceId,
    pub leases: Vec<LeaseResponse>,
}

/// Request body for `POST /v1/workspaces/{workspace_id}/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceReadRequest {
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_epoch: Option<AttemptEpoch>,
}

/// Response for `POST /v1/workspaces/{workspace_id}/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceReadResponse {
    pub workspace_id: WorkspaceId,
    pub rel_path: String,
    pub file_version: u64,
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<ContentDigest>,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_text: Option<String>,
}

/// Request body for `POST /v1/workspaces/{workspace_id}/commit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCommitRequest {
    pub attempt_epoch: AttemptEpoch,
    pub sandbox_enforcement_tier: SandboxEnforcementTier,
    pub ops: Vec<WorkspacePatchOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_tree_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tree_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservation_ttl_secs: Option<u64>,
}

/// Response for `POST /v1/workspaces/{workspace_id}/commit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCommitResponse {
    pub commit_id: Uuid,
    pub workspace_id: WorkspaceId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub status: String,
    pub sandbox_enforcement_tier: SandboxEnforcementTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_tree_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tree_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_artifact_ref: Option<String>,
    #[serde(default)]
    pub updated_files: Vec<WorkspaceFileDto>,
    #[serde(default)]
    pub conflicts: Vec<WorkspaceConflictDetail>,
    #[serde(default)]
    pub current_files: Vec<WorkspaceFileDto>,
    #[serde(default)]
    pub granted_reservation_keys: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub reservation_expires_at: Option<OffsetDateTime>,
}

/// Request body for `POST /v1/tasks/{task_id}/quarantine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineTaskRequest {
    pub reason: String,
}

/// Request body for `POST /v1/tasks/{task_id}/quarantine/clear`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearQuarantineRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ── F1.2 Signed Run Receipts, Keyring & Action Outcome Evidence DTOs ─────────

/// Request body for `POST /v1/tasks/{task_id}/receipts`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MintReceiptRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_tree_sha: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tree_sha: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_sha256: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_artifact_ref: Option<String>,
    #[serde(default)]
    pub files_changed: Vec<String>,
    #[serde(default)]
    pub tool_calls: Vec<orbit_core::ToolCallProofEntry>,
    #[serde(default)]
    pub verifier_verdicts: Vec<serde_json::Value>,
    #[serde(default)]
    pub action_outcomes: Vec<orbit_core::ActionOutcomeRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_pool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_enforcement_tier: Option<SandboxEnforcementTier>,
    #[serde(default)]
    pub redact_pii: bool,
}

/// Authoritative stored Run Receipt response (`orbit.receipt.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReceiptResponse {
    pub receipt_id: orbit_core::ReceiptId,
    pub tenant_id: String,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    pub worker_id: String,
    pub schema_version: String,
    pub signer_kid: String,
    pub signer_trust_tier: orbit_core::SignerTrustTier,
    pub signer_seq: u64,
    pub pre_redaction_payload_sha256: ContentDigest,
    pub redacted: bool,
    pub envelope: orbit_core::SignedRunReceipt,
    pub payload: orbit_core::RunReceiptPayload,
    #[serde(with = "time::serde::rfc3339")]
    pub signed_at: OffsetDateTime,
}

/// Response for `GET /v1/receipts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListReceiptsResponse {
    pub receipts: Vec<RunReceiptResponse>,
}

/// Request body for `POST /v1/receipts/{receipt_id}/verify`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReceiptRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_worker: Option<orbit_core::WorkerIdentityBinding>,
    #[serde(default)]
    pub strict_reject_revoked: bool,
}

/// Response for `POST /v1/receipts/{receipt_id}/verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReceiptResponse {
    pub result: orbit_core::ReceiptVerificationResult,
}

/// Response for `GET /v1/keys/receipts` (public verifying keys only; never private bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptKeyringResponse {
    pub schema_version: String,
    pub keys: Vec<orbit_core::SigningKeyRecord>,
}

/// Response for `POST /v1/keys/receipts/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateSigningKeyResponse {
    pub active_key: orbit_core::SigningKeyRecord,
}

/// Request body for `POST /v1/keys/receipts/{kid}/revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeSigningKeyRequest {
    pub reason: String,
}

/// Single clean baseline outcome evidence row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutcomeEvidenceDto {
    pub evidence_id: Uuid,
    pub receipt_id: orbit_core::ReceiptId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub action_class: String,
    pub reversibility_class: orbit_core::EffectReversibilityClass,
    pub verification_status: String,
    pub conflict_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_override: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
}

/// Response for `GET /v1/evidence/action-outcomes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutcomeEvidenceListResponse {
    pub evidence: Vec<ActionOutcomeEvidenceDto>,
}

// ── F1.3 Scoped CoW Recovery, Compensators & Honest 3-Mode Replay DTOs ──────

/// Request body for `POST /v1/workspaces/{workspace_id}/recover/preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPreviewRequest {
    pub target_task_id: TaskId,
    #[serde(default)]
    pub scope: orbit_core::RecoveryScope,
    #[serde(default)]
    pub acknowledge_irreversible_effects: bool,
}

/// Response for `POST /v1/workspaces/{workspace_id}/recover/preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPreviewResponse {
    pub preview: orbit_core::RecoveryPreview,
}

/// Request body for `POST /v1/workspaces/{workspace_id}/recover/revert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteRecoveryRequest {
    pub target_task_id: TaskId,
    #[serde(default)]
    pub scope: orbit_core::RecoveryScope,
    #[serde(default)]
    pub acknowledge_irreversible_effects: bool,
    #[serde(default)]
    pub skip_conflicted_files: bool,
    #[serde(default)]
    pub run_saga_compensations: bool,
}

/// Response for `POST /v1/workspaces/{workspace_id}/recover/revert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteRecoveryResponse {
    pub recovery_id: orbit_core::RecoveryId,
    pub workspace_id: WorkspaceId,
    pub target_task_id: TaskId,
    pub scope: orbit_core::RecoveryScope,
    pub status: String,
    #[serde(default)]
    pub reverted_local_files: Vec<orbit_core::FileRevertAction>,
    #[serde(default)]
    pub compensated_sagas: Vec<orbit_core::SagaCompensationPlanStep>,
    #[serde(default)]
    pub skipped_dependency_conflicts: Vec<orbit_core::FileRevertAction>,
    #[serde(default)]
    pub untouched_irreversible_effects: Vec<orbit_core::IrreversibleEffectNotice>,
    #[serde(default)]
    pub badges: Vec<String>,
}

/// Request body for `POST /v1/tasks/{task_id}/replay/honest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HonestReplayRequest {
    pub mode: orbit_core::HonestReplayMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_after_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_base_tree_sha: Option<ContentDigest>,
}

/// Response for `POST /v1/tasks/{task_id}/replay/honest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HonestReplayResponse {
    pub mode: orbit_core::HonestReplayMode,
    pub source_task_id: TaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_tree_sha: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_summary: Option<serde_json::Value>,
    #[serde(default)]
    pub replayed_steps: Vec<String>,
    #[serde(default)]
    pub skipped_committed_effects: Vec<serde_json::Value>,
    pub zero_external_io: bool,
}

/// Request body for `POST /v1/tools/{tool_id}/compensator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSagaCompensatorRequest {
    pub compensator_tool_id: String,
    #[serde(default)]
    pub arg_mapping_json: serde_json::Value,
    #[serde(default = "default_saga_reversibility")]
    pub reversibility_class: orbit_core::EffectReversibilityClass,
}

const fn default_saga_reversibility() -> orbit_core::EffectReversibilityClass {
    orbit_core::EffectReversibilityClass::CompensatableSaga
}

/// Registered deterministic compensator contract DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SagaCompensatorDto {
    pub tool_id: String,
    pub compensator_tool_id: String,
    pub arg_mapping_json: serde_json::Value,
    pub reversibility_class: orbit_core::EffectReversibilityClass,
}

/// Audited recovery execution row DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryExecutionDto {
    pub recovery_id: orbit_core::RecoveryId,
    pub workspace_id: WorkspaceId,
    pub target_task_id: TaskId,
    pub recovery_scope: orbit_core::RecoveryScope,
    pub status: String,
    pub reverted_files: Vec<orbit_core::FileRevertAction>,
    pub skipped_conflicts: Vec<orbit_core::FileRevertAction>,
    pub compensated_sagas: Vec<orbit_core::SagaCompensationPlanStep>,
    pub untouched_irreversible: Vec<orbit_core::IrreversibleEffectNotice>,
    pub actor: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response for `GET /v1/recovery/executions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListRecoveryExecutionsResponse {
    pub executions: Vec<RecoveryExecutionDto>,
}

// ---------------------------------------------------------------------------
// Feature 2 Phase F2.1: Compiled, Content-Addressed Worker Cards
// ---------------------------------------------------------------------------

/// Request body for `POST /v1/worker-cards` (accepts structured JSON `manifest` OR `manifest_yaml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RegisterWorkerCardRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<orbit_core::WorkerCardManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_yaml: Option<String>,
}

/// Request body for `POST /v1/worker-cards/validate` (dry-run compiler preview, zero DB writes).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValidateWorkerCardRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<orbit_core::WorkerCardManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_yaml: Option<String>,
}

/// Response for `POST /v1/worker-cards/validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateWorkerCardResponse {
    pub valid: bool,
    pub card_digest: ContentDigest,
    pub compiled_capabilities: Vec<Capability>,
    pub max_budget_nano_usd: orbit_core::NanoUsd,
    pub max_allowed_trust_tier_by_risk:
        std::collections::BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>,
}

/// Response DTO for a registered, compiled Worker Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCardResponse {
    pub card_id: orbit_core::WorkerCardId,
    pub tenant_id: TenantId,
    pub slug: String,
    pub version_seq: u64,
    pub card_digest: ContentDigest,
    pub schema_version: String,
    pub harness_kind: String,
    pub model_pin: String,
    pub schedule_eligible: bool,
    pub status: orbit_core::WorkerCardStatus,
    pub manifest: orbit_core::WorkerCardManifest,
    pub compiled_capabilities: Vec<Capability>,
    pub max_budget_nano_usd: orbit_core::NanoUsd,
    pub max_allowed_trust_tier_by_risk:
        std::collections::BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>,
    pub trust_states_by_risk:
        std::collections::BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub revoked_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_reason: Option<String>,
}

/// Response for `GET /v1/worker-cards`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWorkerCardsResponse {
    pub worker_cards: Vec<WorkerCardResponse>,
}

/// Request body for `POST /v1/worker-cards/{card_id}/revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeWorkerCardRequest {
    pub reason: String,
}

// ---------------------------------------------------------------------------
// Feature 2 Phase F2.2: 3-Plane Role Separation & Zero-LLM Gatekeeper
// ---------------------------------------------------------------------------

/// Request body for `POST /v1/tasks/{task_id}/verifier-attestations`.
/// Evidence-only — contains NO raw worker chat transcript field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVerifierAttestationRequest {
    pub attempt_epoch: AttemptEpoch,
    pub receipt_id: orbit_core::ReceiptId,
    pub verifier_model_family: String,
    pub verdict: orbit_core::VerifierDecision,
    #[serde(default)]
    pub context_bundle_sha256: Option<ContentDigest>,
    #[serde(default)]
    pub diff_sha256: Option<ContentDigest>,
    #[serde(default)]
    pub deterministic_checks: Vec<orbit_core::DeterministicCheckOutcome>,
    #[serde(default)]
    pub rationale_codes: Vec<String>,
}

/// Response DTO for a recorded Plane 2 verifier attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifierAttestationDto {
    pub attestation: orbit_core::VerifierAttestation,
    pub evidence_summary: serde_json::Value,
    pub created_by: String,
}

/// Response for `GET /v1/tasks/{task_id}/verifier-attestations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListVerifierAttestationsResponse {
    pub attestations: Vec<VerifierAttestationDto>,
}

/// Request body for `POST /v1/gatekeeper/evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatekeeperEvaluateRequest {
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub worker_card_id: orbit_core::WorkerCardId,
    pub tool_id: String,
    pub action_class: String,
    pub target_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    #[serde(default)]
    pub receipt_id: Option<orbit_core::ReceiptId>,
    #[serde(default)]
    pub deterministic_checks: Vec<orbit_core::DeterministicCheckOutcome>,
    #[serde(default)]
    pub approve_as_human: bool,
}

/// Response for `POST /v1/gatekeeper/evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatekeeperEvaluateResponse {
    pub verdict: orbit_core::GatekeeperVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_token_id: Option<orbit_core::ReleaseTokenId>,
    /// Returned strictly once on initial mint; never persisted in plaintext or returned in list APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_token: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
}

/// Audit metadata for a Gatekeeper release token (never includes raw token secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatekeeperTokenAuditDto {
    pub release_token_id: orbit_core::ReleaseTokenId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub card_digest: ContentDigest,
    pub tool_id: String,
    pub action_class: String,
    pub target_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub approved_via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub consumed_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_by_effect_id: Option<EffectId>,
}

/// Response for `GET /v1/gatekeeper/tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListGatekeeperTokensResponse {
    pub tokens: Vec<GatekeeperTokenAuditDto>,
}

// ---------------------------------------------------------------------------
// Feature 2 Phase F2.3: Earned Automation Gates & Policy-Guarded Scheduler
// ---------------------------------------------------------------------------

/// Per-risk autonomy summary entry returned by `GET /v1/worker-cards/{card_id}/autonomy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskAutonomySummaryDto {
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub trust_tier: orbit_core::TrustTier,
    pub max_allowed_trust_tier: orbit_core::TrustTier,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub evidence_window_reset_at: Option<OffsetDateTime>,
    pub sample_count: u64,
    pub success_count: u64,
    pub wilson_lcb_95: f64,
    pub drift: orbit_core::DriftReport,
}

/// Response for `GET /v1/worker-cards/{card_id}/autonomy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardAutonomyStatusResponse {
    pub card_id: orbit_core::WorkerCardId,
    pub card_digest: ContentDigest,
    pub stage: String,
    pub statistical_governance_enabled: bool,
    pub min_baseline_evidence_count: u64,
    pub by_risk: Vec<RiskAutonomySummaryDto>,
}

/// Request body for `POST /v1/worker-cards/{card_id}/promotions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatePromotionRequest {
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub target_tier: orbit_core::TrustTier,
    #[serde(default)]
    pub statistical_governance_enabled: bool,
    #[serde(default)]
    pub min_baseline_evidence_count: Option<u64>,
}

/// DTO for a human-gated trust promotion request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustPromotionRequestDto {
    pub request_id: orbit_core::PromotionRequestId,
    pub card_id: orbit_core::WorkerCardId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub stage: String,
    pub eligibility_snapshot: serde_json::Value,
    pub status: String,
    pub requested_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub reviewed_at: Option<OffsetDateTime>,
}

/// Response for `GET /v1/autonomy/promotions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPromotionsResponse {
    pub promotions: Vec<TrustPromotionRequestDto>,
}

/// Request body for `POST /v1/autonomy/promotions/{request_id}/decide`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecidePromotionRequest {
    pub approve: bool,
    #[serde(default)]
    pub note: String,
}

/// Request body for `POST /v1/worker-cards/{card_id}/evaluate-drift`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvaluateDriftRequest {
    #[serde(default)]
    pub action_risk_class: Option<orbit_core::ActionRiskClass>,
    #[serde(default)]
    pub inject_security_fault_reason: Option<String>,
    #[serde(default)]
    pub governance_config: Option<orbit_core::AutonomyGovernanceConfig>,
}

/// Response for `POST /v1/worker-cards/{card_id}/evaluate-drift`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluateDriftResponse {
    pub card_id: orbit_core::WorkerCardId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub drift: orbit_core::DriftReport,
    pub demoted: bool,
    pub new_trust_tier: orbit_core::TrustTier,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub evidence_window_reset_at: Option<OffsetDateTime>,
}

/// Audit log entry DTO returned by `GET /v1/worker-cards/{card_id}/audit-log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustTierAuditDto {
    pub audit_id: Uuid,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub trigger_kind: String,
    pub actor: String,
    pub reason: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub evidence_window_reset_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response for `GET /v1/worker-cards/{card_id}/audit-log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTrustAuditLogResponse {
    pub entries: Vec<TrustTierAuditDto>,
}

/// Request body for `POST /v1/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCardScheduleRequest {
    pub card_id: orbit_core::WorkerCardId,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub interval_seconds: u64,
    #[serde(default)]
    pub input: serde_json::Value,
    #[serde(default = "default_audit_probe_bps")]
    pub audit_probe_bps: u32,
}

const fn default_audit_probe_bps() -> u32 {
    1_000
}

/// DTO for a policy-guarded Worker Card schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCardScheduleDto {
    pub schedule_id: orbit_core::ScheduleId,
    pub card_id: orbit_core::WorkerCardId,
    pub pinned_card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub interval_seconds: u64,
    pub input: serde_json::Value,
    pub enabled: bool,
    pub audit_probe_bps: u32,
    pub run_seq: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub last_run_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub next_run_at: OffsetDateTime,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Response for `GET /v1/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListCardSchedulesResponse {
    pub schedules: Vec<WorkerCardScheduleDto>,
}

/// Response for `POST /v1/schedules/{schedule_id}/trigger`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerCardScheduleResponse {
    pub schedule_id: orbit_core::ScheduleId,
    pub dispatched: bool,
    pub audit_probe: bool,
    pub run_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
}

// ---------------------------------------------------------------------------
// God-Mode v2 DTOs (Support Tickets, Error Explorer, Rate-Limit Radar,
// Surge Overrides, IP Rules, Anomalies, Diagnostic Bundle, Feature Flags,
// Targeted Notices, Bulk Task Cancel)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportTicketDto {
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub user_email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    pub source: String,
    pub category: String,
    pub severity: String,
    pub status: String,
    pub subject: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default)]
    pub metadata_json: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateSupportTicketRequest {
    #[serde(default)]
    pub user_email: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    pub subject: String,
    pub description: String,
    #[serde(default)]
    pub page_url: Option<String>,
    #[serde(default)]
    pub app_version: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    #[serde(default)]
    pub website: Option<String>, // honeypot field for public submissions
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminSupportTicketsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportTicketsListResponse {
    pub tickets: Vec<SupportTicketDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminUpdateSupportTicketRequest {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub admin_notes: Option<String>,
    #[serde(default)]
    pub resolution_note: Option<String>,
    #[serde(default)]
    pub goodwill_credit_nano_usd: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUpdateSupportTicketResponse {
    pub ticket: SupportTicketDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goodwill_credited_nano_usd: Option<i64>,
    #[serde(default)]
    pub goodwill_idempotent_replay: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublicClientErrorRequest {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub http_status: Option<i32>,
    #[serde(default)]
    pub route: Option<String>,
    pub message: String,
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub context: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicClientErrorResponse {
    pub accepted: bool,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorGroupDto {
    pub fingerprint: String,
    pub source: String,
    pub error_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub title: String,
    pub status: String,
    pub occurrence_count: i64,
    pub affected_tenants_count: i64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorSampleDto {
    pub sample_id: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_stack: Option<String>,
    #[serde(default)]
    pub context_json: serde_json::Value,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminErrorsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminErrorsListResponse {
    pub groups: Vec<ErrorGroupDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminErrorDetailResponse {
    pub group: ErrorGroupDto,
    pub samples: Vec<ErrorSampleDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminUpdateErrorGroupRequest {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub admin_notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitEventDto {
    pub event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub limit_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<i64>,
    pub http_status: i32,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminRateLimitEventsQuery {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub limit_kind: Option<String>,
    #[serde(default)]
    pub client_ip: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminRateLimitEventsResponse {
    pub events: Vec<RateLimitEventDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminRateLimitResetRequest {
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub client_ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminRateLimitResetResponse {
    pub cleared_buckets: u64,
    pub cleared_auth_fail_windows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantRateLimitOverrideDto {
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpm_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks_override: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_spend_cap_override_nano_usd: Option<i64>,
    #[serde(default)]
    pub bypass_rate_limit: bool,
    pub reason: String,
    pub updated_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertTenantRateLimitOverrideRequest {
    #[serde(default)]
    pub rpm_limit: Option<i64>,
    #[serde(default)]
    pub burst_limit: Option<i64>,
    #[serde(default)]
    pub max_concurrent_tasks_override: Option<i64>,
    #[serde(default)]
    pub daily_spend_cap_override_nano_usd: Option<i64>,
    #[serde(default)]
    pub bypass_rate_limit: bool,
    #[serde(default)]
    pub ttl_minutes: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpAccessRuleDto {
    pub rule_id: String,
    pub ip_or_cidr: String,
    pub action: String,
    pub reason: String,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListIpAccessRulesResponse {
    pub rules: Vec<IpAccessRuleDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIpAccessRuleRequest {
    pub ip_or_cidr: String,
    pub action: String,
    #[serde(default)]
    pub ttl_minutes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteIpAccessRuleResponse {
    pub rule_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminAnomaliesQuery {
    #[serde(default)]
    pub window_hours: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnomalyTenantMetricDto {
    pub tenant_id: String,
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAnomaliesResponse {
    pub window_hours: u64,
    pub top_spending_tenants: Vec<AnomalyTenantMetricDto>,
    pub top_erroring_tenants: Vec<AnomalyTenantMetricDto>,
    pub top_rate_limited_tenants: Vec<AnomalyTenantMetricDto>,
    pub stuck_tasks_count: u64,
    pub conflicted_tasks_count: u64,
    pub quarantined_tasks_count: u64,
    pub open_regression_errors_count: u64,
    pub open_support_tickets_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDiagnosticBundleResponse {
    pub tenant_id: String,
    pub generated_at: String,
    pub profile: serde_json::Value,
    pub quotas: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_override: Option<TenantRateLimitOverrideDto>,
    pub feature_flags: Vec<TenantFeatureFlagDto>,
    pub recent_errors: Vec<ErrorSampleDto>,
    pub recent_rate_limits: Vec<RateLimitEventDto>,
    pub recent_failed_or_paused_tasks: Vec<AdminLiveTaskDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantFeatureFlagDto {
    pub tenant_id: String,
    pub flag_key: String,
    pub enabled: bool,
    pub reason: String,
    pub updated_by: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTenantFeatureFlagsResponse {
    pub tenant_id: String,
    pub flags: Vec<TenantFeatureFlagDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertTenantFeatureFlagRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantNoticeDto {
    pub notice_id: String,
    pub target_scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tenant_id: Option<String>,
    pub level: String,
    pub title: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_url: Option<String>,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTenantNoticesResponse {
    pub notices: Vec<TenantNoticeDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTenantNoticeRequest {
    pub target_scope: String,
    #[serde(default)]
    pub target_tenant_id: Option<String>,
    #[serde(default = "default_notice_level")]
    pub level: String,
    pub title: String,
    pub message: String,
    #[serde(default)]
    pub cta_label: Option<String>,
    #[serde(default)]
    pub cta_url: Option<String>,
    #[serde(default)]
    pub ttl_minutes: Option<u64>,
}

fn default_notice_level() -> String {
    "info".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateTenantNoticeRequest {
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissTenantNoticeResponse {
    pub notice_id: String,
    pub dismissed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminBulkCancelTasksRequest {
    pub task_ids: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBulkCancelTasksResponse {
    pub cancelled: Vec<String>,
    pub skipped: Vec<String>,
    pub not_found: Vec<String>,
}

// ---------------------------------------------------------------------------
// God-Mode v2 Part 1B DTOs (Coupons, Live CMS, Media, Status Incidents,
// Changelog, Credit Packs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponDto {
    pub coupon_id: String,
    pub code: String,
    pub description: String,
    pub kind: String,
    pub credit_amount_nano_usd: i64,
    pub bonus_bps: i32,
    pub discount_bps: i32,
    pub min_topup_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_redemptions: Option<i64>,
    pub redeemed_count: i64,
    pub per_tenant_limit: i64,
    pub first_time_only: bool,
    #[serde(default)]
    pub allowed_tenant_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub active: bool,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponRedemptionDto {
    pub redemption_id: String,
    pub coupon_id: String,
    pub code: String,
    pub tenant_id: String,
    pub kind: String,
    pub credited_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_to_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_entry_id: Option<String>,
    pub redeemed_by: String,
    pub redeemed_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminCouponsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCouponsListResponse {
    pub coupons: Vec<CouponDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCouponRequest {
    pub code: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    #[serde(default)]
    pub credit_amount_nano_usd: i64,
    #[serde(default)]
    pub bonus_bps: i32,
    #[serde(default)]
    pub discount_bps: i32,
    #[serde(default)]
    pub min_topup_nano_usd: i64,
    #[serde(default)]
    pub max_redemptions: Option<i64>,
    #[serde(default = "default_per_tenant_limit")]
    pub per_tenant_limit: i64,
    #[serde(default)]
    pub first_time_only: bool,
    #[serde(default)]
    pub allowed_tenant_ids: Vec<String>,
    #[serde(default)]
    pub starts_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default = "default_true_flag")]
    pub active: bool,
}

const fn default_per_tenant_limit() -> i64 {
    1
}
const fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCouponRequest {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub max_redemptions: Option<i64>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponRedemptionsListResponse {
    pub redemptions: Vec<CouponRedemptionDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValidateCouponQuery {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub amount_nano_usd: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateCouponResponse {
    pub valid: bool,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub bonus_credit_nano_usd: i64,
    #[serde(default)]
    pub discount_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemCouponRequest {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemCouponResponse {
    pub redeemed: bool,
    pub redemption: CouponRedemptionDto,
    pub new_balance_nano_usd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteCmsRevisionDto {
    pub revision_id: String,
    pub version_seq: i64,
    pub status: String,
    #[serde(default)]
    pub content_json: serde_json::Value,
    pub change_note: String,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_by: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminCmsRevisionsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<SiteCmsRevisionDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<SiteCmsRevisionDto>,
    pub history: Vec<SiteCmsRevisionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveCmsDraftRequest {
    pub content_json: serde_json::Value,
    #[serde(default)]
    pub change_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicCmsResponse {
    pub version_seq: i64,
    #[serde(default)]
    pub content_json: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteMediaAssetDto {
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_key: Option<String>,
    pub alt_text: String,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256: String,
    pub url: String,
    pub uploaded_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSiteMediaAssetsResponse {
    pub assets: Vec<SiteMediaAssetDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadSiteMediaRequest {
    #[serde(default)]
    pub filename_hint: Option<String>,
    #[serde(default)]
    pub slot_key: Option<String>,
    #[serde(default)]
    pub alt_text: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSiteMediaResponse {
    pub media_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusIncidentDto {
    pub incident_id: String,
    pub title: String,
    pub message: String,
    pub severity: String,
    pub status: String,
    pub is_maintenance: bool,
    #[serde(default)]
    pub affected_components: Vec<String>,
    #[serde(default)]
    pub updates: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_start_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_end_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListStatusIncidentsResponse {
    pub incidents: Vec<StatusIncidentDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateStatusIncidentRequest {
    pub title: String,
    pub message: String,
    #[serde(default = "default_incident_severity")]
    pub severity: String,
    #[serde(default = "default_incident_status")]
    pub status: String,
    #[serde(default)]
    pub is_maintenance: bool,
    #[serde(default)]
    pub affected_components: Vec<String>,
    #[serde(default)]
    pub scheduled_start_at: Option<String>,
    #[serde(default)]
    pub scheduled_end_at: Option<String>,
}

fn default_incident_severity() -> String {
    "minor".to_string()
}
fn default_incident_status() -> String {
    "investigating".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateStatusIncidentRequest {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub update_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangelogEntryDto {
    pub entry_id: String,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_tag: Option<String>,
    pub title: String,
    pub category: String,
    pub summary_md: String,
    pub published: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChangelogResponse {
    pub entries: Vec<ChangelogEntryDto>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublicChangelogQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateChangelogEntryRequest {
    pub slug: String,
    #[serde(default)]
    pub version_tag: Option<String>,
    pub title: String,
    #[serde(default = "default_changelog_cat")]
    pub category: String,
    pub summary_md: String,
    #[serde(default)]
    pub published: bool,
}

fn default_changelog_cat() -> String {
    "feature".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateChangelogEntryRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary_md: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub published: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditPackDto {
    pub pack_id: String,
    pub currency: String,
    pub label: String,
    pub amount_minor: i64,
    pub credit_value_nano_usd: i64,
    pub bonus_bps: i32,
    pub badge_text: String,
    pub sort_order: i32,
    pub active: bool,
    pub updated_by: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListCreditPacksResponse {
    pub packs: Vec<CreditPackDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCreditPackRequest {
    pub currency: String,
    pub label: String,
    pub amount_minor: i64,
    pub credit_value_nano_usd: i64,
    #[serde(default)]
    pub bonus_bps: i32,
    #[serde(default)]
    pub badge_text: String,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default = "default_true_flag")]
    pub active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCreditPackRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub amount_minor: Option<i64>,
    #[serde(default)]
    pub credit_value_nano_usd: Option<i64>,
    #[serde(default)]
    pub bonus_bps: Option<i32>,
    #[serde(default)]
    pub badge_text: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i32>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminExportQuery {
    #[serde(default)]
    pub cohort: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}
