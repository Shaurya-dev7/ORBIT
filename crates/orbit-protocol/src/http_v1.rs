//! Language-neutral Stage 1 HTTP/JSON DTOs (`/v1/...`).

use orbit_core::{
    AgentId, AgentStatus, AttemptEpoch, BarrierId, BudgetDelta, BudgetLimits, Capability,
    CheckpointKind, ContentDigest, EffectId, EffectResolutionSource, EffectStatus, EventKind,
    EventSeq, ExecutionMode, GrantId, IdempotencyKey, MessageId, NanoUsd, PayloadRef, PlanId,
    PriorityCounts, Role, StepKey, TaintState, TaskId, TaskState, TenantId, TenantQuota,
    TenantRecord, TenantStatus, ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass,
    ToolTrustLevel, VerificationId, WorkflowId,
};
pub use orbit_core::{
    AtomicClaimVerdict, BarrierStatus, BarrierTimeoutPolicy, BudgetPolicyThresholds,
    BudgetPressureState, ClaimEntailmentStatus, ConflictPolicy, ContextBudgetConfig, ContextBundle,
    ContextSourceItem, DagFailurePolicy, ExecutionPlan, MessageDeliveryKind, MessageStatus,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, PlanStatus, PlannedTaskSpec,
    PlannerConfig, ProviderAuthScheme, ProviderProtocol, ProviderQuirks, QuarantinedExtractPolicy,
    ReplanProposal, RoutingDecision, RoutingMode, RoutingPreference, SandboxPolicy,
    SkippedModelReason, StateAcl, StateScope, SupervisionDecision, SupervisionPolicy,
    SurgicalRepairDirective, TaskPriority, VerificationCheckOutcome, VerificationCheckSpec,
    VerificationFailureAction, VerificationPolicy, VerificationVerdict,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterAgentRequest {
    pub agent_id: AgentId,
    pub version: String,
    pub name: String,
    pub runtime: String,
    pub entrypoint: String,
    pub capability_ceiling: Vec<CapabilityGrantDto>,
    pub default_budget: BudgetLimits,
    pub checkpoint_schema_version: u32,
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
}

/// `GET /v1/agents` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAgentsResponse {
    pub agents: Vec<AgentResponse>,
}

/// `POST /v1/tasks` request (`REQ-TSK-001`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeSpec {
    pub node_key: String,
    pub agent_id: AgentId,
    pub agent_version: String,
    #[serde(default)]
    pub priority: TaskPriority,
    pub input: serde_json::Value,
    #[serde(default)]
    pub depends_on: Vec<String>,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub key_prefix: String,
    pub roles: Vec<Role>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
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
