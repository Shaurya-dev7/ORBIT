"""Language-neutral v1 Pydantic models matching `orbit-protocol` & `protocol/schemas/v1/`."""

from __future__ import annotations

from datetime import datetime
from enum import StrEnum
from typing import Any, Literal
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field


class AgentStatus(StrEnum):
    ACTIVE = "active"
    PAUSED = "paused"
    DEPRECATED = "deprecated"
    DEREGISTERED = "deregistered"


class TaskState(StrEnum):
    CREATED = "created"
    QUEUED = "queued"
    RUNNING = "running"
    WAITING_SYNC = "waiting_sync"
    PAUSED = "paused"
    RECOVERING = "recovering"
    COMPLETED = "completed"
    FAILED = "failed"
    CANCELLED = "cancelled"


class TaskPriority(StrEnum):
    LOW = "low"
    NORMAL = "normal"
    HIGH = "high"
    CRITICAL = "critical"


class ExecutionMode(StrEnum):
    LIVE = "live"
    RECORDED_REPLAY = "recorded_replay"
    HYBRID_FORK = "hybrid_fork"


class DagFailurePolicy(StrEnum):
    FAIL_FAST = "fail_fast"
    CANCEL_DOWNSTREAM = "cancel_downstream"
    CONTINUE_WITH_ERROR = "continue_with_error"


class BarrierTimeoutPolicy(StrEnum):
    FAIL = "fail"
    PROCEED_WITH_COMPLETED = "proceed_with_completed"


class BarrierStatus(StrEnum):
    WAITING = "waiting"
    SATISFIED = "satisfied"
    FAILED = "failed"
    TIMED_OUT = "timed_out"


class CheckpointKind(StrEnum):
    STEP = "step"
    LLM_RESPONSE = "llm_response"
    TOOL_RESPONSE = "tool_response"


class ToolKind(StrEnum):
    MCP = "mcp"
    HTTP = "http"
    FILESYSTEM = "filesystem"


class ToolTrustLevel(StrEnum):
    TRUSTED = "trusted"
    CONFIDENTIAL_INTERNAL = "confidential_internal"
    UNTRUSTED_EXTERNAL = "untrusted_external"


class ToolSideEffectClass(StrEnum):
    READ_ONLY = "read_only"
    MUTATING = "mutating"


class ToolReplayPolicy(StrEnum):
    REPLAY = "replay"
    BLOCK = "block"
    LIVE = "live"


class EffectStatus(StrEnum):
    PENDING = "pending"
    IN_FLIGHT = "in_flight"
    SUCCEEDED = "succeeded"
    FAILED_SAFE = "failed_safe"
    OUTCOME_UNKNOWN = "outcome_unknown"


class EffectOutcomeKind(StrEnum):
    SUCCEEDED = "succeeded"
    FAILED_SAFE = "failed_safe"
    OUTCOME_UNKNOWN = "outcome_unknown"


class ResolvedEffectTarget(StrEnum):
    SUCCEEDED = "succeeded"
    FAILED_SAFE = "failed_safe"


class WorkerStatus(StrEnum):
    HEALTHY = "healthy"
    UNHEALTHY = "unhealthy"
    DRAINING = "draining"
    STOPPED = "stopped"


class BudgetLimits(BaseModel):
    cost_nano_usd: int | None = None
    input_tokens: int | None = None
    output_tokens: int | None = None
    model_calls: int | None = None
    tool_calls: int | None = None
    runtime_seconds: int | None = None
    soft_downgrade_ratio: float | None = None
    soft_downgrade_model_id: str | None = None


class BudgetDelta(BaseModel):
    cost_nano_usd: int = 0
    input_tokens: int = 0
    output_tokens: int = 0
    model_calls: int = 0
    tool_calls: int = 0
    runtime_seconds: int = 0


class Capability(BaseModel):
    kind: str
    model: str | None = None
    server: str | None = None
    tool: str | None = None
    path_prefix: str | None = None
    host: str | None = None
    namespace: str | None = None


class CapabilityGrantDto(BaseModel):
    grant_id: UUID
    capability: dict[str, Any]
    expires_at: datetime
    bound_params: dict[str, Any] = Field(default_factory=dict)


class PayloadRefInline(BaseModel):
    storage: Literal["inline"] = "inline"
    media_type: str
    body: str


class PayloadRefBlob(BaseModel):
    storage: Literal["blob"] = "blob"
    digest: str
    media_type: str
    byte_len: int


PayloadRef = PayloadRefInline | PayloadRefBlob


class ApiErrorResponse(BaseModel):
    code: str
    message: str
    retryable: bool
    request_id: UUID | None = None
    details: dict[str, Any] | None = None


class HealthResponse(BaseModel):
    status: str
    version: str
    sqlite_version: str
    wal_enabled: bool
    auth_mode: str | None = None
    ui_enabled: bool | None = None


class RegisterAgentRequest(BaseModel):
    agent_id: UUID
    version: str
    name: str
    runtime: str
    entrypoint: str
    capability_ceiling: list[CapabilityGrantDto] = Field(default_factory=list)
    default_budget: BudgetLimits = Field(default_factory=BudgetLimits)
    checkpoint_schema_version: int = 1
    description: str = ""
    skills: list[str] = Field(default_factory=list)
    input_schema: dict[str, Any] | None = None
    output_schema: dict[str, Any] | None = None


class AgentResponse(BaseModel):
    agent_id: UUID
    version: str
    name: str
    runtime: str
    entrypoint: str
    checkpoint_schema_version: int
    status: AgentStatus
    created_at: datetime
    description: str = ""
    skills: list[str] = Field(default_factory=list)
    input_schema: dict[str, Any] | None = None
    output_schema: dict[str, Any] | None = None


class GoalExecutionMode(StrEnum):
    AUTO = "auto"
    FORCE_SINGLE_AGENT = "force_single_agent"
    FORCE_MULTI_AGENT = "force_multi_agent"


class GoalStatus(StrEnum):
    PENDING = "pending"
    PLANNING = "planning"
    RUNNING = "running"
    VERIFYING = "verifying"
    AWAITING_APPROVAL = "awaiting_approval"
    COMPLETED = "completed"
    FAILED = "failed"
    CANCELLED = "cancelled"


class GoalResponse(BaseModel):
    goal_id: UUID
    tenant_id: str
    project_id: str | None = None
    goal: str
    mode: GoalExecutionMode = GoalExecutionMode.AUTO
    routing_decision: dict[str, Any]
    status: GoalStatus
    plan_id: UUID | None = None
    workflow_id: UUID | None = None
    root_task_id: UUID | None = None
    verification_result: dict[str, Any] | None = None
    final_output: Any | None = None
    final_artifact_ref: str | None = None
    error_message: str | None = None
    created_at: datetime
    updated_at: datetime
    completed_at: datetime | None = None


class ListGoalsResponse(BaseModel):
    goals: list[GoalResponse] = Field(default_factory=list)


class ListAgentsResponse(BaseModel):
    agents: list[AgentResponse]


class SubmitTaskRequest(BaseModel):
    workflow_id: UUID
    agent_id: UUID
    agent_version: str
    idempotency_key: str
    priority: TaskPriority = TaskPriority.NORMAL
    input: Any
    requested_capabilities: list[CapabilityGrantDto] = Field(default_factory=list)
    budget_override: BudgetLimits | None = None
    deadline_at: datetime | None = None
    required_tags: list[str] = Field(default_factory=list)
    auto_steer_topics: list[str] = Field(default_factory=list)
    supervision_policy: dict[str, Any] | None = None


class TaskResponse(BaseModel):
    task_id: UUID
    workflow_id: UUID
    agent_id: UUID
    agent_version: str
    state: TaskState
    attempt_epoch: int
    priority: TaskPriority
    budget_usage: BudgetDelta
    output: Any | None = None
    deadline_at: datetime | None = None
    required_tags: list[str] = Field(default_factory=list)
    auto_steer_topics: list[str] = Field(default_factory=list)
    parent_task_id: UUID | None = None
    dag_node_key: str | None = None
    supervision_restarts: int = 0
    created_at: datetime
    updated_at: datetime


class CancelTaskRequest(BaseModel):
    reason: str
    force: bool = False


class ExecutionResponse(BaseModel):
    execution_id: UUID
    task_id: UUID
    attempt_epoch: int
    state: TaskState
    execution_mode: ExecutionMode


class EventItemDto(BaseModel):
    seq_id: int
    ts: datetime
    workflow_id: UUID
    task_id: UUID | None = None
    attempt_epoch: int | None = None
    execution_mode: ExecutionMode
    kind: str
    detail: Any


class ExecutionEventsResponse(BaseModel):
    execution_id: UUID
    events: list[EventItemDto]


class CheckpointDto(BaseModel):
    task_id: UUID
    step_key: str
    attempt_epoch: int
    schema_version: int
    kind: CheckpointKind
    payload_ref: PayloadRef
    payload_digest: str
    request_digest: str | None = None
    cost_nano_usd: int
    created_at: datetime


class ReplayTaskRequest(BaseModel):
    mode: ExecutionMode
    fork_after_step: str | None = None
    input_override: Any | None = None


class ReplayTaskResponse(BaseModel):
    replay_task_id: UUID
    source_task_id: UUID
    mode: ExecutionMode
    status: TaskState


class RegisterToolRequest(BaseModel):
    tool_id: UUID | None = None
    name: str
    kind: ToolKind
    description: str = ""
    input_schema: dict[str, Any] = Field(default_factory=dict)
    pinned_definition_digest: str | None = None
    trust_level: ToolTrustLevel
    side_effect_class: ToolSideEffectClass
    default_replay_policy: ToolReplayPolicy = ToolReplayPolicy.REPLAY
    endpoint_url: str | None = None
    root_dir: str | None = None
    timeout_ms: int = 10_000


class ToolResponse(BaseModel):
    tool_id: UUID
    name: str
    kind: ToolKind
    description: str
    input_schema: dict[str, Any]
    pinned_definition_digest: str
    trust_level: ToolTrustLevel
    side_effect_class: ToolSideEffectClass
    default_replay_policy: ToolReplayPolicy
    endpoint_url: str | None = None
    root_dir: str | None = None
    quarantined: bool
    timeout_ms: int
    created_at: datetime


class ListToolsResponse(BaseModel):
    tools: list[ToolResponse]


class InvokeToolRequest(BaseModel):
    tool_name: str
    step_key: str | None = None
    idempotency_key: str | None = None
    arguments: dict[str, Any] = Field(default_factory=dict)
    observed_definition_digest: str | None = None
    approved_taint_override: bool = False


class InvokeToolResponse(BaseModel):
    status: str
    output: Any
    artifact_ref: str | None = None
    paged: bool
    replayed: bool
    effect_id: UUID | None = None
    task_taint: dict[str, Any]


class ArtifactSliceResponse(BaseModel):
    digest: str
    offset: int
    limit: int
    total_bytes: int
    content: str
    eof: bool


class EffectResponse(BaseModel):
    effect_id: UUID
    task_id: UUID
    attempt_epoch: int
    status: EffectStatus
    idempotency_key: str
    receipt_ref: PayloadRef | None = None
    updated_at: datetime


class WorkerDto(BaseModel):
    worker_id: UUID
    runtime: str
    pid: int
    status: WorkerStatus
    capabilities_tags: list[str] = Field(default_factory=list)
    last_heartbeat_at: datetime


class ListWorkersResponse(BaseModel):
    workers: list[WorkerDto]


class IpcEnvelope(BaseModel):
    protocol_version: str = "v1"
    request_id: UUID
    correlation_id: UUID
    task_id: UUID | None = None
    attempt_epoch: int | None = None
    traceparent: str | None = None
    sent_at: datetime
    payload: dict[str, Any]


class ModelMetricsDto(BaseModel):
    model: str
    calls_total: int
    calls_replayed: int
    measured_input_tokens: int
    measured_output_tokens: int
    measured_cost_nano_usd: int
    estimated_input_tokens: int
    estimated_output_tokens: int
    estimated_cost_nano_usd: int


class ToolMetricsDto(BaseModel):
    tool_name: str
    calls_total: int
    calls_replayed: int
    mean_latency_ms: float


class PriorityCounts(BaseModel):
    low: int = 0
    normal: int = 0
    high: int = 0
    critical: int = 0


class MetricsSnapshotResponse(BaseModel):
    tasks_total: int
    tasks_completed: int
    tasks_failed: int
    tasks_paused: int
    task_success_rate: float
    recoveries_total: int
    recovery_success_rate: float
    mean_recovery_time_ms: float
    mean_queue_wait_ms: float
    measured_input_tokens: int
    measured_output_tokens: int
    measured_cost_nano_usd: int
    estimated_input_tokens: int
    estimated_output_tokens: int
    estimated_cost_nano_usd: int
    tokens_per_successful_task: float
    cost_per_successful_task_nano_usd: float
    llm_calls_total: int
    llm_calls_replayed: int
    tool_calls_total: int
    tool_calls_replayed: int
    llm_calls_per_task: float
    tool_calls_per_task: float
    replay_avoided_cost_nano_usd: int
    gateway_overhead_median_ms: float
    gateway_overhead_p95_ms: float
    by_model: list[ModelMetricsDto]
    by_tool: list[ToolMetricsDto]
    queue_depth: int = 0
    backpressure_rejections_total: int = 0
    active_workflows_running: int = 0
    per_priority_queued: PriorityCounts = Field(default_factory=PriorityCounts)
    llm_cache_hits_total: int = 0
    cache_avoided_cost_nano_usd: int = 0
    model_fallbacks_total: int = 0
    budget_tier_restrictions_total: int = 0


class DagNodeSpec(BaseModel):
    node_key: str
    agent_id: UUID
    agent_version: str
    priority: TaskPriority = TaskPriority.NORMAL
    input: Any
    depends_on: list[str] = Field(default_factory=list)
    requested_capabilities: list[CapabilityGrantDto] = Field(default_factory=list)
    budget_override: BudgetLimits | None = None
    deadline_at: datetime | None = None
    required_tags: list[str] = Field(default_factory=list)


class SubmitDagRequest(BaseModel):
    workflow_id: UUID
    failure_policy: DagFailurePolicy = DagFailurePolicy.FAIL_FAST
    supervision_policy: dict[str, Any] | None = None
    nodes: list[DagNodeSpec]


class SubmitDagResponse(BaseModel):
    workflow_id: UUID
    task_ids_by_node: dict[str, UUID]
    root_task_ids: list[UUID]
    waiting_task_ids: list[UUID]


class DagEdgeDto(BaseModel):
    task_id: UUID
    depends_on_task_id: UUID


class SpawnChildTaskRequest(BaseModel):
    agent_id: UUID
    agent_version: str
    idempotency_key: str
    priority: TaskPriority = TaskPriority.NORMAL
    input: Any
    requested_capabilities: list[CapabilityGrantDto] = Field(default_factory=list)
    budget_override: BudgetLimits | None = None
    deadline_at: datetime | None = None
    required_tags: list[str] = Field(default_factory=list)


class CreateBarrierRequest(BaseModel):
    barrier_key: str | None = None
    watched_task_ids: list[UUID]
    quorum_count: int
    on_timeout: BarrierTimeoutPolicy = BarrierTimeoutPolicy.FAIL
    timeout_at: datetime | None = None


class BarrierResponse(BaseModel):
    barrier_id: UUID
    workflow_id: UUID
    owner_task_id: UUID
    barrier_key: str | None = None
    watched_task_ids: list[UUID]
    quorum_count: int
    on_timeout: BarrierTimeoutPolicy
    timeout_at: datetime | None = None
    status: BarrierStatus
    result: dict[str, Any] | None = None
    created_at: datetime
    resolved_at: datetime | None = None


class WorkflowSummaryResponse(BaseModel):
    workflow_id: UUID
    failure_policy: DagFailurePolicy
    supervision_policy: dict[str, Any] | None = None
    tasks: list[TaskResponse]
    dependencies: list[DagEdgeDto]
    barriers: list[BarrierResponse]


class StateScope(StrEnum):
    PRIVATE_AGENT = "private_agent"
    TASK = "task"
    WORKFLOW = "workflow"
    SHARED_PROJECT = "shared_project"


class ConflictPolicy(StrEnum):
    REJECT_STALE = "reject_stale"
    SERIALIZE_QUEUE = "serialize_queue"
    EXCLUSIVE_LOCK = "exclusive_lock"
    STRUCTURED_MERGE = "structured_merge"
    ESCALATE = "escalate"


class StateAcl(BaseModel):
    owner: str
    readers: list[str] = Field(default_factory=list)
    writers: list[str] = Field(default_factory=list)


class StateEntryResponse(BaseModel):
    scope: StateScope
    scope_id: str
    key: str
    version: int
    value: Any
    acl: StateAcl
    conflict_policy: ConflictPolicy
    taint_state: dict[str, Any]
    offloaded: bool
    payload_ref: PayloadRef | None = None
    expires_at: datetime | None = None
    updated_by_task_id: UUID | None = None
    updated_at: datetime
    summary: str | None = None
    tags: list[str] = Field(default_factory=list)


class StateSummaryDto(BaseModel):
    scope: StateScope
    scope_id: str
    key: str
    version: int
    conflict_policy: ConflictPolicy
    offloaded: bool
    expires_at: datetime | None = None
    updated_at: datetime
    summary: str | None = None
    tags: list[str] = Field(default_factory=list)


class StateSearchHit(BaseModel):
    scope_kind: str
    scope_id: str
    key: str
    version: int
    summary: str
    tags: list[str] = Field(default_factory=list)
    snippet: str | None = None
    score: float
    byte_len: int
    artifact_ref: str | None = None
    taint_state: dict[str, Any]
    updated_at: str
    hydrated_value: Any | None = None
    hydrated_truncated: bool = False
    vector_score: float | None = None
    match_mode: str | None = None


class SearchStateResponse(BaseModel):
    query: str
    total_hits: int
    task_taint: dict[str, Any] | None = None
    hits: list[StateSearchHit]


class StateTxResponse(BaseModel):
    results: list[StateEntryResponse]
    deleted_keys: list[str]


class StateConflictRecordDto(BaseModel):
    conflict_id: UUID
    workflow_id: UUID
    task_id: UUID
    attempt_epoch: int
    scope: StateScope
    scope_id: str
    key: str
    policy: ConflictPolicy
    expected_version: int
    current_version: int
    resolution_status: str
    detail: dict[str, Any]
    created_at: datetime


class LeaseResponse(BaseModel):
    resource_key: str
    workflow_id: UUID
    holder_task_id: UUID
    attempt_epoch: int
    fencing_token: int
    acquired_at: datetime
    expires_at: datetime


class MessageStatus(StrEnum):
    PENDING = "pending"
    DELIVERED = "delivered"
    ACKED = "acked"
    DEAD_LETTERED = "dead_lettered"
    EXPIRED = "expired"


class TopicSubscriptionDto(BaseModel):
    workflow_id: UUID
    topic: str
    mailbox_id: str
    created_at: datetime


class PublishTopicResponse(BaseModel):
    topic: str
    published_count: int
    message_ids: list[UUID]
    auto_steered_tasks: int = 0


class MailboxMessageResponse(BaseModel):
    message_id: UUID
    workflow_id: UUID
    sender_task_id: UUID
    recipient_mailbox: str
    topic: str | None = None
    message_type: str
    schema_version: int
    payload: Any
    taint_state: dict[str, Any]
    offloaded: bool
    delivery_attempts: int
    max_deliveries: int
    status: MessageStatus
    dlq_reason: str | None = None
    created_at: datetime
    expires_at: datetime | None = None
    acked_at: datetime | None = None


class ReceiveMailboxResponse(BaseModel):
    mailbox_id: str
    messages: list[MailboxMessageResponse]


class ModelCapability(StrEnum):
    REASONING = "reasoning"
    CODING = "coding"
    TOOL_CALLING = "tool_calling"
    STRUCTURED_OUTPUT = "structured_output"
    LONG_CONTEXT = "long_context"
    FAST_CHEAP = "fast_cheap"


class ModelCostTier(StrEnum):
    ECONOMY = "economy"
    STANDARD = "standard"
    PREMIUM = "premium"


class ModelHealthStatus(StrEnum):
    HEALTHY = "healthy"
    DEGRADED = "degraded"
    UNAVAILABLE = "unavailable"


class RoutingPreference(StrEnum):
    LOWEST_COST = "lowest_cost"
    LOWEST_LATENCY = "lowest_latency"
    HIGHEST_QUALITY = "highest_quality"


class ModelResponse(BaseModel):
    model_id: str
    provider: str
    display_name: str
    capabilities: list[ModelCapability]
    context_window_tokens: int
    cost_tier: ModelCostTier
    input_nano_usd_per_token: int
    output_nano_usd_per_token: int
    expected_latency_ms: int
    health: ModelHealthStatus
    enabled: bool
    updated_at: datetime


class SkippedModelReason(BaseModel):
    model_id: str
    reason: str


class RoutingDecisionResponse(BaseModel):
    selected_model_id: str
    provider: str
    cost_tier: ModelCostTier
    fallback_used: bool
    budget_tier_restricted: bool
    reason: str
    skipped_models: list[SkippedModelReason] = Field(default_factory=list)
    candidate_chain: list[str] = Field(default_factory=list)


class PlanStatus(StrEnum):
    DRAFT = "draft"
    VALIDATED = "validated"
    REJECTED = "rejected"
    PAUSED_FOR_APPROVAL = "paused_for_approval"
    EXECUTING = "executing"
    REPLANNING = "replanning"
    COMPLETED = "completed"
    FAILED = "failed"


class PlannerConfig(BaseModel):
    routing_mode: dict[str, Any] = Field(default_factory=dict)
    max_plan_tasks: int = 20
    max_replans: int = 2
    require_human_approval: bool = False
    budget_limit_nano_usd: int | None = None


class PlannedTaskSpec(BaseModel):
    node_key: str
    agent_id: str
    description: str
    input: Any = Field(default_factory=dict)
    depends_on: list[str] = Field(default_factory=list)
    required_capabilities: list[dict[str, Any]] = Field(default_factory=list)
    routing_mode: dict[str, Any] | None = None
    priority: TaskPriority = TaskPriority.NORMAL
    estimated_cost_nano_usd: int = 0
    acceptance_criteria: list[str] = Field(default_factory=list)


class ExecutionPlan(BaseModel):
    plan_id: UUID
    workflow_id: UUID
    goal: str
    plan_version: int
    schema_version: int
    planner_model_id: str
    tasks: list[PlannedTaskSpec] = Field(default_factory=list)
    failure_policy: DagFailurePolicy = DagFailurePolicy.FAIL_FAST
    supervision_policy: dict[str, Any] = Field(default_factory=dict)
    status: PlanStatus
    replan_count: int = 0
    rejection_reason: str | None = None
    created_at: datetime


class PlanRevisionDto(BaseModel):
    revision_id: UUID
    plan_id: UUID
    plan_version: int
    planner_model_id: str
    status: PlanStatus
    plan: ExecutionPlan
    reason: str | None = None
    created_at: datetime


class ExecutionPlanResponse(BaseModel):
    plan: ExecutionPlan
    revisions: list[PlanRevisionDto] = Field(default_factory=list)
    submitted_task_ids_by_node: dict[str, UUID] = Field(default_factory=dict)


class ListPlansResponse(BaseModel):
    plans: list[ExecutionPlan] = Field(default_factory=list)


class ContextBundle(BaseModel):
    bundle_id: UUID
    workflow_id: UUID
    target_task_id: UUID
    target_model_id: str | None = None
    items: list[dict[str, Any]] = Field(default_factory=list)
    merged_taint: dict[str, Any] = Field(default_factory=dict)
    total_inline_bytes: int
    omitted_raw_history_bytes: int
    context_digest: str
    created_at: datetime


class ContextBundleResponse(BaseModel):
    bundle: ContextBundle


class ListContextBundlesResponse(BaseModel):
    bundles: list[ContextBundle] = Field(default_factory=list)


class QuarantinedExtractPolicy(BaseModel):
    max_input_bytes: int = 32_768
    max_string_field_chars: int = 256
    max_fields: int = 16
    require_enum_or_primitive: bool = True


class QuarantinedExtractResponse(BaseModel):
    extracted: dict[str, Any] = Field(default_factory=dict)
    have_enough_information: bool = True
    model_id: str
    provider_id: str
    token_usage: dict[str, Any] = Field(default_factory=dict)


class VerificationFailureAction(StrEnum):
    FAIL = "fail"
    TRIGGER_REPLAN = "trigger_replan"
    RETRY_WITH_FEEDBACK = "retry_with_feedback"
    ESCALATE_HUMAN = "escalate_human"


class ClaimEntailmentStatus(StrEnum):
    SUPPORTED = "supported"
    UNSUPPORTED = "unsupported"
    CONTRADICTED = "contradicted"
    LABELED_ESTIMATE = "labeled_estimate"


class AtomicClaimVerdict(BaseModel):
    claim_id: str
    claim_text: str
    span_quote: str | None = None
    status: ClaimEntailmentStatus
    witness_source_id: str | None = None
    reason: str
    tier_resolved: int | None = None


class VerificationCascadeSummary(BaseModel):
    tier1_verified: int = 0
    tier1_rejected: int = 0
    tier2_resolved: int = 0
    tier3_judge_attempts: int = 0
    fallback_judges_tried: list[str] = Field(default_factory=list)


class SurgicalRepairDirective(BaseModel):
    preserve_claims: list[str] = Field(default_factory=list)
    repair_claims: list[AtomicClaimVerdict] = Field(default_factory=list)
    instructions: str


class VerificationCheckSpec(BaseModel):
    model_config = ConfigDict(extra="allow")

    kind: str
    schema_: dict[str, Any] | None = Field(default=None, alias="schema")
    must_contain: list[str] = Field(default_factory=list)
    must_not_contain: list[str] = Field(default_factory=list)
    case_sensitive: bool = False
    json_pointer: str | None = None
    min: float | None = None
    max: float | None = None
    routing_mode: dict[str, Any] | None = None
    rubric: str | None = None
    acceptance_criteria: list[str] = Field(default_factory=list)
    min_score: int = 70
    enforce_cross_family: bool = False
    strict_cross_family: bool = False
    producer_model_id: str | None = None
    small_verifier_model_id: str | None = None
    evidence_context_bundle_id: UUID | None = None
    allowed_identifiers: list[str] = Field(default_factory=list)
    pattern_regex: str | None = None
    forbid_unlisted: bool = True
    max_unlisted: int = 0
    max_claims: int = 24
    min_supported_ratio: float = 1.0
    fail_on_contradiction: bool = True
    allow_labeled_estimates: bool = True
    strict_numeric_grounding: bool = False
    custom_rubric: str | None = None

    @classmethod
    def inventory_grounding(
        cls,
        allowed_identifiers: list[str],
        *,
        pattern_regex: str | None = None,
        forbid_unlisted: bool = True,
        max_unlisted: int = 0,
    ) -> VerificationCheckSpec:
        return cls(
            kind="inventory_grounding",
            allowed_identifiers=allowed_identifiers,
            pattern_regex=pattern_regex,
            forbid_unlisted=forbid_unlisted,
            max_unlisted=max_unlisted,
        )

    @classmethod
    def atomic_claims(
        cls,
        *,
        routing_mode: dict[str, Any],
        evidence_context_bundle_id: UUID,
        producer_model_id: str | None = None,
        enforce_cross_family: bool = True,
        strict_cross_family: bool = False,
        small_verifier_model_id: str | None = None,
        max_claims: int = 24,
        min_supported_ratio: float = 1.0,
        fail_on_contradiction: bool = True,
        allow_labeled_estimates: bool = True,
        strict_numeric_grounding: bool = False,
        custom_rubric: str | None = None,
    ) -> VerificationCheckSpec:
        return cls(
            kind="atomic_claims",
            routing_mode=routing_mode,
            evidence_context_bundle_id=evidence_context_bundle_id,
            producer_model_id=producer_model_id,
            enforce_cross_family=enforce_cross_family,
            strict_cross_family=strict_cross_family,
            small_verifier_model_id=small_verifier_model_id,
            max_claims=max_claims,
            min_supported_ratio=min_supported_ratio,
            fail_on_contradiction=fail_on_contradiction,
            allow_labeled_estimates=allow_labeled_estimates,
            strict_numeric_grounding=strict_numeric_grounding,
            custom_rubric=custom_rubric,
        )


class VerificationVerdict(StrEnum):
    PASSED = "passed"
    FAILED = "failed"
    REMEDIATE_REPLAN = "remediate_replan"
    RETRY_TASK_WITH_FEEDBACK = "retry_task_with_feedback"
    ESCALATED_FOR_HUMAN = "escalated_for_human"


class VerificationRecordDto(BaseModel):
    verification_id: UUID
    workflow_id: UUID
    plan_id: UUID | None = None
    task_id: UUID | None = None
    verdict: VerificationVerdict
    policy: dict[str, Any] = Field(default_factory=dict)
    outcomes: list[dict[str, Any]] = Field(default_factory=list)
    remediation_count: int = 0
    verifier_model_id: str | None = None
    detail: str
    cascade_summary: VerificationCascadeSummary | None = None
    created_at: datetime


class VerificationResponse(BaseModel):
    verification: VerificationRecordDto
    replan_triggered_plan: ExecutionPlanResponse | None = None
    feedback_directive: str | None = None
    surgical_repair: SurgicalRepairDirective | None = None
    cascade_summary: VerificationCascadeSummary | None = None


class ListVerificationsResponse(BaseModel):
    verifications: list[VerificationRecordDto] = Field(default_factory=list)


class ProviderProtocol(StrEnum):
    OPEN_AI_COMPATIBLE = "open_ai_compatible"
    ANTHROPIC_MESSAGES = "anthropic_messages"


class ProviderHealthDto(BaseModel):
    circuit_state: str
    ewma_latency_ms: float
    ewma_ttft_ms: float = 0.0
    ewma_tpot_ms: float = 0.0
    error_rate: float
    in_flight: int
    cooldown_remaining_secs: int
    remaining_requests: int | None = None
    remaining_tokens: int | None = None
    total_requests: int
    total_failures: int
    total_rate_limits: int
    peak_ewma_score: float


class ProviderResponse(BaseModel):
    provider_id: str
    display_name: str
    protocol: ProviderProtocol = ProviderProtocol.OPEN_AI_COMPATIBLE
    base_url: str
    env_api_key_names: list[str] = Field(default_factory=list)
    auth_scheme: dict[str, Any] = Field(default_factory=dict)
    default_headers: dict[str, str] = Field(default_factory=dict)
    quirks: dict[str, Any] = Field(default_factory=dict)
    default_rpm: int | None = None
    default_tpm: int | None = None
    enabled: bool = True
    builtin: bool = False
    configured: bool = False
    health: ProviderHealthDto | None = None


class ListProvidersResponse(BaseModel):
    providers: list[ProviderResponse] = Field(default_factory=list)


class SteeringDirectiveResponse(BaseModel):
    directive_id: UUID
    task_id: UUID
    source: str
    actor: str
    message: str
    status: str
    persistent: bool = False
    created_at: datetime
    consumed_at: datetime | None = None
    consumed_attempt_epoch: int | None = None


class ClearSteeringResponse(BaseModel):
    task_id: UUID
    directive_id: UUID
    cleared: bool


class ListSteeringResponse(BaseModel):
    task_id: UUID
    directives: list[SteeringDirectiveResponse] = Field(default_factory=list)


class CompactedOffloadRef(BaseModel):
    span_id: str
    digest: str
    artifact_uri: str
    byte_len: int
    message_indices: list[int] = Field(default_factory=list)


class CompactContextResponse(BaseModel):
    stage: str
    original_estimated_tokens: int
    compacted_estimated_tokens: int
    tokens_saved: int
    offloaded_bytes: int
    prefix_preserved_count: int
    recent_preserved_count: int
    offloads: list[CompactedOffloadRef] = Field(default_factory=list)
    messages: list[dict[str, Any]] = Field(default_factory=list)


class ToolSearchMatch(BaseModel):
    tool_id: str
    name: str
    kind: str
    side_effect_class: str
    description: str
    score: float
    matched_terms: list[str] = Field(default_factory=list)
    input_schema: dict[str, Any] | None = None


class SearchToolsResponse(BaseModel):
    query: str
    total_authorized: int
    matches: list[ToolSearchMatch] = Field(default_factory=list)


class BatchToolCall(BaseModel):
    tool_name: str
    step_key: str
    arguments: dict[str, Any] = Field(default_factory=dict)
    observed_definition_digest: str | None = None


class BatchToolResult(BaseModel):
    index: int
    tool_name: str
    step_key: str
    ok: bool
    result: dict[str, Any] | None = None
    error_code: str | None = None
    error_message: str | None = None


class InvokeToolBatchResponse(BaseModel):
    batch_size: int
    effective_concurrency: int
    succeeded: int
    failed: int
    replayed_count: int
    wall_time_ms: int
    task_taint: dict[str, Any] = Field(default_factory=dict)
    results: list[BatchToolResult] = Field(default_factory=list)


# ---------------------------------------------------------------------------
# Feature 1 (F1.1–F1.3): Workspaces, Signed Run Receipts & Scoped Recovery
# ---------------------------------------------------------------------------


class WorkspaceDto(BaseModel):
    workspace_id: str
    tenant_id: str = "default"
    project_id: str | None = None
    name: str
    root_path: str
    enforcement_policy: str = "strict_os_enforced"
    created_at: str | None = None


class WorkspaceFileDto(BaseModel):
    workspace_id: str
    rel_path: str
    file_version: int
    content_sha256: str
    byte_len: int = 0
    updated_by_task_id: str | None = None
    updated_at: str | None = None


class WorkspaceLeaseDto(BaseModel):
    resource_key: str
    holder_task_id: str
    attempt_epoch: int
    fencing_token: int | None = None
    expires_at: str


class WorkspaceReadResponse(BaseModel):
    workspace_id: str
    rel_path: str
    file_version: int
    content_sha256: str | None = None
    content_base64: str | None = None
    exists: bool = True


class WorkspaceCommitResponse(BaseModel):
    workspace_id: str
    commit_id: str | None = None
    task_id: str
    attempt_epoch: int
    status: str = "applied"
    committed_files: list[WorkspaceFileDto] = Field(default_factory=list)
    conflicts: list[dict[str, Any]] = Field(default_factory=list)
    base_tree_sha: str | None = None
    post_tree_sha: str | None = None


class ListWorkspacesResponse(BaseModel):
    workspaces: list[WorkspaceDto] = Field(default_factory=list)


class ListWorkspaceFilesResponse(BaseModel):
    files: list[WorkspaceFileDto] = Field(default_factory=list)


class ListWorkspaceLeasesResponse(BaseModel):
    leases: list[WorkspaceLeaseDto] = Field(default_factory=list)


class RunReceiptPayload(BaseModel):
    model_config = ConfigDict(extra="allow")

    receipt_id: str
    task_id: str | None = None
    worker: dict[str, Any] = Field(default_factory=dict)
    workflow_id: str | None = None
    agent_id: str | None = None
    attempt_epoch: int | None = None
    base_tree_sha: str | None = None
    post_tree_sha: str | None = None
    signer_trust_tier: str = "local_dev"
    sandbox_enforcement_tier: str = "unenforced_dev"
    redacted: bool = False
    pre_redaction_payload_sha256: str | None = None


class RunReceiptEnvelope(BaseModel):
    model_config = ConfigDict(extra="allow")

    schema_version: str = "orbit.receipt.v1"
    payload_type: str | None = None
    payload_b64: str | None = None
    kid: str | None = None
    signer_kid: str | None = None
    signer_seq: int = 0
    signature_hex: str
    payload: dict[str, Any] = Field(default_factory=dict)


class RunReceiptVerificationResult(BaseModel):
    model_config = ConfigDict(extra="allow")

    valid: bool
    status: str | dict[str, Any]
    detail: str = ""
    signer_kid: str | None = None
    signer_trust_tier: str | None = None


class VerifyReceiptResponse(BaseModel):
    model_config = ConfigDict(extra="allow")

    receipt_id: str | None = None
    result: RunReceiptVerificationResult


class SigningKeyRecord(BaseModel):
    model_config = ConfigDict(extra="allow")

    kid: str
    signer_trust_tier: str = "local_dev"
    status: str = "active"
    public_key_hex: str
    created_at: str | None = None
    revoked_at: str | None = None
    revocation_reason: str | None = None


class ReceiptKeyringResponse(BaseModel):
    keys: list[SigningKeyRecord] = Field(default_factory=list)


class ActionOutcomeEvidenceDto(BaseModel):
    model_config = ConfigDict(extra="allow")

    outcome_id: str | None = None
    task_id: str | None = None
    action_kind: str | None = None
    reversibility_class: str | None = None
    status: str | None = None
    created_at: str | None = None


class RecoveryPreview(BaseModel):
    model_config = ConfigDict(extra="allow")

    target_task_id: str
    workspace_id: str
    scope: str = "full"
    status: str
    file_actions: list[dict[str, Any]] = Field(default_factory=list)
    saga_compensations: list[dict[str, Any]] = Field(default_factory=list)
    irreversible_effects: list[dict[str, Any]] = Field(default_factory=list)


class RecoveryPreviewResponse(BaseModel):
    preview: RecoveryPreview


class ExecuteRecoveryResponse(BaseModel):
    model_config = ConfigDict(extra="allow")

    recovery_id: str
    workspace_id: str
    target_task_id: str
    status: str
    reverted_files: list[dict[str, Any]] = Field(default_factory=list)
    skipped_dependency_conflicts: list[dict[str, Any]] = Field(default_factory=list)
    compensated_sagas: list[dict[str, Any]] = Field(default_factory=list)
    untouched_irreversible_effects: list[dict[str, Any]] = Field(default_factory=list)
    badges: list[str] = Field(default_factory=list)


class HonestReplayResponse(BaseModel):
    model_config = ConfigDict(extra="allow")

    mode: str
    source_task_id: str
    forked_task_id: str | None = None
    base_tree_sha: str | None = None
    receipt_summary: dict[str, Any] | None = None
    replayed_steps: list[str] = Field(default_factory=list)
    skipped_committed_effects: list[dict[str, Any]] = Field(default_factory=list)
    zero_external_io: bool = True


class SagaCompensatorDto(BaseModel):
    tool_id: str
    compensator_tool_id: str
    arg_mapping_json: dict[str, Any] = Field(default_factory=dict)
    reversibility_class: str = "compensatable_saga"


class RecoveryExecutionDto(BaseModel):
    model_config = ConfigDict(extra="allow")

    recovery_id: str
    workspace_id: str
    target_task_id: str
    recovery_scope: str
    status: str
    reverted_files: list[dict[str, Any]] = Field(default_factory=list)
    skipped_conflicts: list[dict[str, Any]] = Field(default_factory=list)
    compensated_sagas: list[dict[str, Any]] = Field(default_factory=list)
    untouched_irreversible: list[dict[str, Any]] = Field(default_factory=list)
    actor: str = ""
    created_at: str | None = None


class ListRecoveryExecutionsResponse(BaseModel):
    executions: list[RecoveryExecutionDto] = Field(default_factory=list)
