//! Backend-agnostic `StateStore` trait so SQLite (local) and PostgreSQL (cloud)
//! share the exact same kernel persistence contract.

use std::collections::{BTreeMap, HashMap};

use orbit_core::{
    AdminAuditEntry, AgentId, AgentSpec, AttemptEpoch, BarrierId, BarrierStatus,
    BarrierTimeoutPolicy, BillingInvoiceRecord, BudgetDelta, BudgetLimits, Capability,
    CapabilityGrant, CapabilitySet, CheckoutOrderRecord, CheckoutOrderStatus, CheckpointRecord,
    ConflictPolicy, ContentDigest, ContextBundle, ContextBundleId, CreditAccessOutcome,
    CreditLedgerKind, DagFailurePolicy, EffectId, EffectRecord, EffectTransition, EnterpriseLead,
    EnterpriseLeadStatus, EnterpriseLicenseRecord, EnterpriseLicenseStatus, EventKind, EventRecord,
    ExecutionMode, ExecutionPlan, GrantId, IdempotencyKey, LowBalanceAlertKind, MessageId,
    MessageStatus, ModelHealthStatus, ModelSpec, NanoUsd, PayloadRef, PaymentProvider,
    PaymentWebhookDelivery, PlanId, PlanStatus, PlannerConfig, PlatformKillSwitches,
    PlatformRateOverrides, PlatformSettings, PriorityCounts, ProjectRecord, ProjectRoutingMode,
    ProjectStatus, ProviderSpec, ReservationId, Role, SandboxEnforcementTier, StateAcl, StateScope,
    SupervisionDecision, SupervisionPolicy, TaintState, TaskId, TaskRecord, TaskState,
    TaskTransitionTrigger, TenantActivationStatus, TenantCreditAccount, TenantGuardrailPolicy,
    TenantId, TenantInviteRecord, TenantMemberRecord, TenantProfile, TenantQuota, TenantRecord,
    TenantStatus, ThresholdCrossed, ToolId, ToolSpec, UsageSource, VerificationCheckOutcome,
    VerificationId, VerificationPolicy, VerificationVerdict, WebhookDeliveryStatus, WorkflowId,
    WorkspaceConflictDetail, WorkspaceEnforcementPolicy, WorkspaceId, WorkspacePatchOp,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::artifact::ArtifactStore;
use crate::error::StateError;

/// Parameters for idempotent CGST Rule 46 sequential invoice issuance.
#[derive(Debug, Clone)]
pub struct IssueInvoiceParams {
    pub invoice_id: String,
    pub tenant_id: TenantId,
    pub external_ref: String,
    pub provider: PaymentProvider,
    pub external_payment_id: String,
    pub currency: String,
    pub amount_minor_units: i64,
    pub credited_nano_usd: i64,
    pub line_description: String,
    pub now: OffsetDateTime,
}

/// Cluster-wide grouped running task counts for multi-replica fairness enforcement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningTaskCounts {
    pub total_running: usize,
    pub by_tenant: HashMap<TenantId, usize>,
    pub by_workflow: HashMap<WorkflowId, usize>,
    pub by_agent: HashMap<AgentId, usize>,
}

/// Parameters required to submit a task idempotently.
#[derive(Debug, Clone)]
pub struct SubmitTaskParams {
    pub task_id: TaskId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub agent_version: String,
    pub priority: String,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub input_json: serde_json::Value,
    pub requested_caps: CapabilitySet,
    pub budget_limits: BudgetLimits,
    pub deadline_at: Option<OffsetDateTime>,
    pub required_tags: Vec<String>,
    pub now: OffsetDateTime,
}

/// Parameters required to create a deterministic replay or hybrid-fork task.
#[derive(Debug, Clone)]
pub struct CreateReplayTaskParams {
    pub replay_task_id: TaskId,
    pub source_task_id: TaskId,
    pub mode: ExecutionMode,
    pub fork_after_step: Option<String>,
    pub input_override: Option<serde_json::Value>,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub now: OffsetDateTime,
}

/// Stored task view returned by `StateStore`.
#[derive(Debug, Clone)]
pub struct StoredTask {
    pub record: TaskRecord,
    pub agent_version: String,
    pub priority: String,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub input_json: serde_json::Value,
    pub output_json: Option<serde_json::Value>,
    pub budget_limits: BudgetLimits,
    pub budget_usage: BudgetDelta,
    pub execution_mode: ExecutionMode,
    pub source_task_id: Option<TaskId>,
    pub fork_after_step: Option<String>,
    pub taint_state: TaintState,
    pub traceparent: Option<String>,
    pub deadline_at: Option<OffsetDateTime>,
    pub required_tags: Vec<String>,
    pub auto_steer_topics: Vec<String>,
    pub parent_task_id: Option<TaskId>,
    pub dag_node_key: Option<String>,
    pub dag_failure_policy: DagFailurePolicy,
    pub supervision_restarts: u32,
}

/// Directed DAG edge (`depends_on_task_id -> task_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagEdge {
    pub task_id: TaskId,
    pub depends_on_task_id: TaskId,
}

/// Per-node parameters inside [`SubmitDagParams`].
#[derive(Debug, Clone)]
pub struct DagNodeInsertParams {
    pub task_id: TaskId,
    pub node_key: String,
    pub agent_id: AgentId,
    pub agent_version: String,
    pub priority: String,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub input_json: serde_json::Value,
    pub depends_on: Vec<String>,
    pub requested_caps: CapabilitySet,
    pub budget_limits: BudgetLimits,
    pub deadline_at: Option<OffsetDateTime>,
    pub required_tags: Vec<String>,
}

/// Atomic DAG submission parameters.
#[derive(Debug, Clone)]
pub struct SubmitDagParams {
    pub workflow_id: WorkflowId,
    pub failure_policy: DagFailurePolicy,
    pub nodes: Vec<DagNodeInsertParams>,
    pub traceparent: Option<String>,
    pub now: OffsetDateTime,
}

/// Atomic DAG submission result.
#[derive(Debug, Clone)]
pub struct SubmitDagResult {
    pub workflow_id: WorkflowId,
    pub task_ids_by_node: BTreeMap<String, TaskId>,
    pub root_task_ids: Vec<TaskId>,
    pub waiting_task_ids: Vec<TaskId>,
}

/// Dynamic child task spawn parameters with capability attenuation & taint inheritance (`INV-06`).
#[derive(Debug, Clone)]
pub struct SpawnChildParams {
    pub child_task_id: TaskId,
    pub parent_task_id: TaskId,
    pub parent_epoch: AttemptEpoch,
    pub agent_id: AgentId,
    pub agent_version: String,
    pub priority: String,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub input_json: serde_json::Value,
    pub requested_grant_specs: Vec<(GrantId, Capability, OffsetDateTime)>,
    pub budget_limits: BudgetLimits,
    pub deadline_at: Option<OffsetDateTime>,
    pub required_tags: Vec<String>,
    pub traceparent: Option<String>,
    pub now: OffsetDateTime,
}

/// Parameters for creating a fan-out / fan-in quorum barrier.
#[derive(Debug, Clone)]
pub struct CreateBarrierParams {
    pub barrier_id: BarrierId,
    pub owner_task_id: TaskId,
    pub owner_epoch: AttemptEpoch,
    pub barrier_key: Option<String>,
    pub watched_task_ids: Vec<TaskId>,
    pub quorum_count: u32,
    pub on_timeout: BarrierTimeoutPolicy,
    pub timeout_at: Option<OffsetDateTime>,
    pub now: OffsetDateTime,
}

/// Stored quorum barrier record.
#[derive(Debug, Clone)]
pub struct StoredBarrier {
    pub barrier_id: BarrierId,
    pub workflow_id: WorkflowId,
    pub owner_task_id: TaskId,
    pub barrier_key: Option<String>,
    pub watched_task_ids: Vec<TaskId>,
    pub quorum_count: u32,
    pub on_timeout: BarrierTimeoutPolicy,
    pub timeout_at: Option<OffsetDateTime>,
    pub status: BarrierStatus,
    pub result_json: Option<serde_json::Value>,
    pub created_at: OffsetDateTime,
    pub resolved_at: Option<OffsetDateTime>,
}

/// Complete workflow DAG & barrier view returned by `StateStore::get_workflow_summary`.
#[derive(Debug, Clone)]
pub struct WorkflowSummaryData {
    pub workflow_id: WorkflowId,
    pub failure_policy: DagFailurePolicy,
    pub supervision_policy: SupervisionPolicy,
    pub tasks: Vec<StoredTask>,
    pub dependencies: Vec<DagEdge>,
    pub barriers: Vec<StoredBarrier>,
}

/// Summary of DAG & barrier sync engine reconciliations performed.
#[derive(Debug, Clone, Default)]
pub struct SyncReconcileReport {
    pub barriers_resolved: usize,
    pub tasks_unblocked: usize,
    pub tasks_cancelled: usize,
}

/// Parameters for persisting a metered LLM or Tool usage record.
#[derive(Debug, Clone)]
pub struct UsageRecordParams {
    pub record_id: Uuid,
    pub workflow_id: WorkflowId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub operation_kind: String,
    pub provider: String,
    pub target_name: String,
    pub usage_source: UsageSource,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_nano_usd: NanoUsd,
    pub replayed: bool,
    pub kernel_overhead_us: u64,
    pub upstream_latency_ms: u64,
    pub cache_hit: bool,
    pub fallback_used: bool,
    pub created_at: OffsetDateTime,
}

/// Per-model aggregated metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelMetrics {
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

/// Per-tool aggregated metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolMetrics {
    pub tool_name: String,
    pub calls_total: u64,
    pub calls_replayed: u64,
    pub mean_latency_ms: f64,
}

/// Aggregated reliability, efficiency, and overhead snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricsSnapshot {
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
    pub by_model: Vec<ModelMetrics>,
    pub by_tool: Vec<ToolMetrics>,
    pub queue_depth: u64,
    pub active_workflows_running: u64,
    pub per_priority_queued: PriorityCounts,
    pub llm_cache_hits_total: u64,
    pub cache_avoided_cost_nano_usd: u64,
    pub model_fallbacks_total: u64,
    pub budget_tier_restrictions_total: u64,
}

/// Parameters for appending a causal event via [`StateStore::record_event`].
#[derive(Debug, Clone)]
pub struct RecordEventParams {
    pub ts: OffsetDateTime,
    pub workflow_id: WorkflowId,
    pub task_id: Option<TaskId>,
    pub attempt_epoch: Option<AttemptEpoch>,
    pub execution_mode: ExecutionMode,
    pub kind: EventKind,
    pub detail: serde_json::Value,
}

/// Parameters for atomic single-transaction post-LLM-call settlement (`INV-01`, `INV-04`).
#[derive(Debug, Clone)]
pub struct SettleLlmCallParams {
    pub workflow_id: WorkflowId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub execution_mode: ExecutionMode,
    pub reservation_id: ReservationId,
    pub actual_delta: BudgetDelta,
    pub refunded_nano_usd: u64,
    pub raw_usage: serde_json::Value,
    pub thresholds: Vec<ThresholdCrossed>,
    pub usage: UsageRecordParams,
    pub checkpoint: Option<CheckpointRecord>,
    pub ts: OffsetDateTime,
}

/// Summary of atomic startup crash-reconciliation actions (`orbitd` boot).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct StartupReconciliationReport {
    pub tasks_marked_recovering: usize,
    pub effects_marked_unknown: usize,
    pub tasks_paused_for_unknown_effect: usize,
    pub orphaned_reservations_released: usize,
    pub workers_marked_offline: usize,
}

/// Storage & artifact subsystem health diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StorageHealth {
    pub status: String,
    pub sqlite_version: String,
    pub journal_mode: String,
    pub reader_pool_ok: bool,
    pub writer_pool_ok: bool,
    pub integrity_ok: bool,
    pub artifact_store_ok: bool,
    pub synchronous_mode: Option<String>,
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_backend: Option<String>,
}

/// Stored worker summary returned by `StateStore`.
#[derive(Debug, Clone)]
pub struct StoredWorker {
    pub worker_id: Uuid,
    pub runtime: String,
    pub pid: u32,
    pub status: String,
    pub capabilities_tags: Vec<String>,
    pub last_heartbeat_at: OffsetDateTime,
    pub registered_at: OffsetDateTime,
    pub is_remote: bool,
    pub hostname: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub max_concurrency: u32,
    pub active_tasks: u32,
    pub cpu_load_pct: Option<f32>,
    pub memory_rss_bytes: Option<u64>,
    pub draining: bool,
}

/// Full worker registration payload including multi-node placement labels and capacity.
#[derive(Debug, Clone)]
pub struct WorkerRegistrationParams {
    pub worker_id: Uuid,
    pub runtime: String,
    pub pid: u32,
    pub status: String,
    pub capabilities_tags: Vec<String>,
    pub is_remote: bool,
    pub hostname: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub max_concurrency: u32,
    pub active_tasks: u32,
    pub cpu_load_pct: Option<f32>,
    pub memory_rss_bytes: Option<u64>,
    pub draining: bool,
    pub now: OffsetDateTime,
}

/// Heartbeat telemetry update payload for a connected worker.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerTelemetryUpdate {
    pub active_tasks: u32,
    pub cpu_load_pct: Option<f32>,
    pub memory_rss_bytes: Option<u64>,
}

/// Backend-agnostic persistence interface for the ORBIT execution kernel.
#[async_trait::async_trait]
pub trait StateStore: Send + Sync {
    fn set_mailbox_rate_limit(&self, _max_messages: usize, _window_secs: i64) {}

    async fn check_health(&self, artifacts: &dyn ArtifactStore) -> StorageHealth;

    async fn register_agent(&self, spec: &AgentSpec) -> Result<(), StateError>;

    async fn get_agent(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError>;

    async fn get_agents_by_id(&self, agent_id: AgentId) -> Result<Vec<AgentSpec>, StateError>;

    async fn list_agents(&self) -> Result<Vec<AgentSpec>, StateError>;

    async fn ensure_workflow(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    /// Atomically creates the workflow row owned by `tenant_id` if absent, or returns
    /// the existing owning tenant ID without modifying ownership.
    async fn ensure_workflow_for_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &TenantId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<TenantId, StateError>;

    async fn submit_task(&self, params: SubmitTaskParams) -> Result<StoredTask, StateError>;

    async fn create_replay_task(
        &self,
        params: CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError>;

    async fn get_task(&self, task_id: TaskId) -> Result<Option<StoredTask>, StateError>;

    async fn list_tasks_by_state(&self, state: TaskState) -> Result<Vec<StoredTask>, StateError>;

    async fn list_tasks(&self, state: Option<TaskState>) -> Result<Vec<StoredTask>, StateError>;

    async fn count_tasks_by_status(&self) -> Result<HashMap<TaskState, u64>, StateError> {
        let mut out = HashMap::new();
        for t in self.list_tasks(None).await? {
            *out.entry(t.record.state).or_insert(0) += 1;
        }
        Ok(out)
    }

    async fn count_running_tasks_grouped(&self) -> Result<RunningTaskCounts, StateError>;

    async fn get_queued_task_tenants(&self) -> Result<HashMap<TaskId, TenantId>, StateError>;

    async fn transition_task(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError>;

    async fn complete_task_fenced(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError>;

    async fn commit_checkpoint(
        &self,
        checkpoint: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn list_checkpoints(&self, task_id: TaskId) -> Result<Vec<CheckpointRecord>, StateError>;

    async fn begin_effect(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError>;

    async fn transition_effect(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError>;

    async fn get_effect(&self, effect_id: EffectId) -> Result<Option<EffectRecord>, StateError>;

    async fn list_effects_for_task(&self, task_id: TaskId)
        -> Result<Vec<EffectRecord>, StateError>;

    async fn list_events_for_task(&self, task_id: TaskId) -> Result<Vec<EventRecord>, StateError>;

    async fn upsert_worker(
        &self,
        worker_id: Uuid,
        runtime: &str,
        pid: u32,
        status: &str,
        capabilities_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn heartbeat_worker(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn list_workers(&self) -> Result<Vec<StoredWorker>, StateError>;

    async fn upsert_worker_full(&self, params: &WorkerRegistrationParams)
        -> Result<(), StateError>;

    async fn update_worker_heartbeat(
        &self,
        worker_id: Uuid,
        telemetry: &WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn set_worker_draining(
        &self,
        worker_id: Uuid,
        draining: bool,
        now: OffsetDateTime,
    ) -> Result<StoredWorker, StateError>;

    async fn task_has_inflight_effect(&self, task_id: TaskId) -> Result<bool, StateError>;

    async fn preempt_task(
        &self,
        task_id: TaskId,
        expected_epoch: AttemptEpoch,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError>;

    async fn list_capability_grants(&self, task_id: TaskId) -> Result<CapabilitySet, StateError>;

    async fn revoke_capability_grant(
        &self,
        task_id: TaskId,
        grant_id: GrantId,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn get_workflow_limits(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError>;

    async fn record_event(&self, params: RecordEventParams) -> Result<(), StateError>;

    async fn reconcile_on_startup(
        &self,
        now: OffsetDateTime,
    ) -> Result<StartupReconciliationReport, StateError>;

    async fn register_tool(&self, spec: &ToolSpec) -> Result<(), StateError>;

    async fn get_tool_by_name(&self, name: &str) -> Result<Option<ToolSpec>, StateError>;

    async fn get_tool_by_id(&self, tool_id: ToolId) -> Result<Option<ToolSpec>, StateError>;

    async fn list_tools(&self) -> Result<Vec<ToolSpec>, StateError>;

    async fn quarantine_tool(&self, tool_id: ToolId, now: OffsetDateTime)
        -> Result<(), StateError>;

    async fn approve_tool_pin(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError>;

    async fn update_task_taint(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn set_task_traceparent(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError>;

    async fn record_usage(&self, params: UsageRecordParams) -> Result<(), StateError>;

    async fn record_events_batch(&self, events: Vec<RecordEventParams>) -> Result<(), StateError>;

    async fn settle_llm_call_atomic(&self, params: SettleLlmCallParams) -> Result<(), StateError>;

    async fn compute_metrics_snapshot(&self) -> Result<MetricsSnapshot, StateError>;

    async fn submit_dag(&self, params: SubmitDagParams) -> Result<SubmitDagResult, StateError>;

    async fn spawn_child_task(&self, params: SpawnChildParams) -> Result<StoredTask, StateError>;

    async fn create_barrier(
        &self,
        params: CreateBarrierParams,
    ) -> Result<StoredBarrier, StateError>;

    async fn get_barrier(&self, barrier_id: BarrierId)
        -> Result<Option<StoredBarrier>, StateError>;

    async fn get_workflow_summary(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError>;

    async fn get_dependency_outputs(
        &self,
        task_id: TaskId,
    ) -> Result<serde_json::Value, StateError>;

    async fn get_barrier_results_for_task(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError>;

    async fn reconcile_dag_and_barriers(
        &self,
        now: OffsetDateTime,
    ) -> Result<SyncReconcileReport, StateError>;

    async fn read_shared_state(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError>;

    async fn list_shared_state(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError>;

    async fn list_shared_state_for_tenant(
        &self,
        tenant_id: &TenantId,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError>;

    async fn write_shared_state(
        &self,
        params: WriteStateParams,
    ) -> Result<StoredStateEntry, StateError>;

    async fn delete_shared_state(&self, params: DeleteStateParams) -> Result<(), StateError>;

    async fn commit_state_transaction(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError>;

    async fn list_state_conflicts(
        &self,
        workflow_id: Option<WorkflowId>,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError>;

    async fn search_shared_state(
        &self,
        params: SearchSharedStateParams,
    ) -> Result<SearchSharedStateResult, StateError>;

    async fn acquire_lease(&self, params: AcquireLeaseParams) -> Result<StoredLease, StateError>;

    async fn renew_lease(&self, params: RenewLeaseParams) -> Result<StoredLease, StateError>;

    async fn release_lease(&self, params: ReleaseLeaseParams) -> Result<(), StateError>;

    async fn list_leases(&self) -> Result<Vec<StoredLease>, StateError>;

    async fn reap_expired_and_dead_leases(&self, now: OffsetDateTime) -> Result<usize, StateError>;

    async fn send_mailbox_message(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError>;

    async fn subscribe_topic(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError>;

    async fn unsubscribe_topic(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError>;

    async fn list_topic_subscriptions(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError>;

    async fn publish_topic_message(
        &self,
        params: PublishTopicMessageParams,
    ) -> Result<Vec<MessageId>, StateError>;

    async fn receive_mailbox_messages(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError>;

    async fn ack_mailbox_message(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError>;

    async fn nack_mailbox_message(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError>;

    async fn list_dlq_messages(
        &self,
        workflow_id: Option<WorkflowId>,
        mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError>;

    async fn reap_expired_messages(&self, now: OffsetDateTime) -> Result<usize, StateError>;

    async fn set_workflow_supervision_policy(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn apply_task_failure_supervision(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError>;

    async fn register_model(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError>;

    async fn list_models(&self) -> Result<Vec<StoredModel>, StateError>;

    async fn get_model(&self, model_id: &str) -> Result<Option<StoredModel>, StateError>;

    async fn set_model_health(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError>;

    async fn get_cached_llm_response(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError>;

    async fn put_cached_llm_response(&self, params: PutCachedLlmParams) -> Result<(), StateError>;

    async fn save_execution_plan(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError>;

    async fn record_plan_revision(
        &self,
        params: RecordPlanRevisionParams,
    ) -> Result<StoredPlanRevision, StateError>;

    async fn get_execution_plan(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<StoredExecutionPlan>, StateError>;

    async fn list_execution_plans(&self) -> Result<Vec<StoredExecutionPlan>, StateError>;

    async fn list_execution_plans_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredExecutionPlan>, StateError>;

    async fn update_execution_plan(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError>;

    async fn list_plan_revisions(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError>;

    async fn workflow_outcome_unknown_effect(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError>;

    async fn save_context_bundle(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError>;

    async fn get_context_bundle(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError>;

    async fn list_context_bundles_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError>;

    async fn record_verification(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError>;

    async fn get_verification(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<StoredVerification>, StateError>;

    async fn list_verifications_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError>;

    // ── Phase 6 Step 6.1: Multi-Tenancy, Hashed API Keys & Audit Export ────────

    async fn create_tenant(&self, tenant: &TenantRecord) -> Result<TenantRecord, StateError>;

    async fn get_tenant(&self, tenant_id: &TenantId) -> Result<Option<TenantRecord>, StateError>;

    async fn list_tenants(&self) -> Result<Vec<TenantRecord>, StateError>;

    async fn update_tenant_status(
        &self,
        tenant_id: &TenantId,
        status: TenantStatus,
    ) -> Result<TenantRecord, StateError>;

    async fn create_api_key(&self, params: CreateApiKeyParams) -> Result<StoredApiKey, StateError>;
    async fn get_api_key(
        &self,
        tenant_id: &TenantId,
        key_id: Uuid,
    ) -> Result<Option<StoredApiKey>, StateError>;

    async fn lookup_api_key_by_hash(
        &self,
        key_hash_sha256: &str,
    ) -> Result<Option<StoredApiKey>, StateError>;

    async fn list_api_keys(&self, tenant_id: &TenantId) -> Result<Vec<StoredApiKey>, StateError>;

    async fn revoke_api_key(
        &self,
        tenant_id: &TenantId,
        key_id: Uuid,
        revoked_at: OffsetDateTime,
    ) -> Result<StoredApiKey, StateError>;

    async fn rename_api_key(
        &self,
        tenant_id: &TenantId,
        key_id: Uuid,
        name: &str,
    ) -> Result<StoredApiKey, StateError>;

    async fn set_agent_tenant(
        &self,
        agent_id: AgentId,
        version: &str,
        tenant_id: &TenantId,
    ) -> Result<(), StateError>;

    async fn get_agent_tenant(&self, agent_id: AgentId) -> Result<Option<TenantId>, StateError>;

    async fn list_agents_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<AgentSpec>, StateError>;

    async fn set_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &TenantId,
    ) -> Result<(), StateError>;

    async fn get_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<TenantId>, StateError>;

    async fn set_task_tenant(
        &self,
        task_id: TaskId,
        tenant_id: &TenantId,
    ) -> Result<(), StateError>;

    async fn get_task_tenant(&self, task_id: TaskId) -> Result<Option<TenantId>, StateError>;

    async fn list_tasks_for_tenant(
        &self,
        tenant_id: &TenantId,
        status: Option<TaskState>,
        limit: u32,
    ) -> Result<Vec<StoredTask>, StateError>;

    async fn set_plan_tenant(
        &self,
        plan_id: PlanId,
        tenant_id: &TenantId,
    ) -> Result<(), StateError>;

    async fn get_plan_tenant(&self, plan_id: PlanId) -> Result<Option<TenantId>, StateError>;

    async fn set_tool_tenant(
        &self,
        tool_id: ToolId,
        tenant_id: &TenantId,
    ) -> Result<(), StateError>;

    async fn get_tool_tenant(&self, tool_id: ToolId) -> Result<Option<TenantId>, StateError>;

    async fn list_tools_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<ToolSpec>, StateError>;

    async fn record_tenant_event(
        &self,
        tenant_id: &TenantId,
        params: RecordEventParams,
    ) -> Result<(), StateError>;

    async fn export_audit_events(
        &self,
        tenant_id: &TenantId,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError>;

    async fn list_recent_audit_events(
        &self,
        tenant_id: &TenantId,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError>;

    async fn list_events_after_seq(
        &self,
        tenant_id: &TenantId,
        after_seq_id: i64,
        workflow_id: Option<WorkflowId>,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError>;

    async fn list_pending_outcome_unknown_effects_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<EffectRecord>, StateError>;

    // ── Universal Multi-Provider LLM Gateway ──────────────────────────────────

    async fn upsert_provider(
        &self,
        tenant_id: &TenantId,
        spec: &ProviderSpec,
        now: OffsetDateTime,
    ) -> Result<StoredProvider, StateError>;

    async fn get_provider(&self, provider_id: &str) -> Result<Option<StoredProvider>, StateError>;

    async fn list_providers(
        &self,
        tenant_id: Option<&TenantId>,
    ) -> Result<Vec<StoredProvider>, StateError>;

    async fn delete_provider(&self, provider_id: &str) -> Result<bool, StateError>;

    // ── Real-Time Workflow Progress, ETA & Analytics Timeseries ───────────────

    async fn list_workflow_progress(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<WorkflowProgressRecord>, StateError>;

    async fn get_analytics_timeseries(
        &self,
        tenant_id: &TenantId,
        range: &str,
    ) -> Result<AnalyticsTimeseriesData, StateError>;

    async fn enqueue_steering_directive(
        &self,
        params: CreateSteeringDirectiveParams,
    ) -> Result<SteeringDirectiveRecord, StateError>;

    async fn consume_pending_steering_directives(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<Vec<SteeringDirectiveRecord>, StateError>;

    async fn list_steering_directives(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<SteeringDirectiveRecord>, StateError>;

    async fn clear_persistent_steering(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
        directive_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<bool, StateError>;

    async fn set_task_auto_steer_topics(
        &self,
        task_id: TaskId,
        topics: &[String],
    ) -> Result<(), StateError>;

    async fn list_running_tasks_subscribed_to_topic(
        &self,
        tenant_id: &TenantId,
        workflow_id: WorkflowId,
        topic: &str,
        exclude_task_id: Option<TaskId>,
    ) -> Result<Vec<StoredTask>, StateError>;

    // --- Phase O4.1: TTL, Retention, Safe Artifact GC & Multi-Replica Cooldown Sync ---

    async fn purge_expired_shared_state(&self, now: OffsetDateTime) -> Result<u64, StateError>;

    async fn purge_expired_llm_cache(&self, now: OffsetDateTime) -> Result<u64, StateError>;

    async fn purge_events_older_than(&self, cutoff: OffsetDateTime) -> Result<u64, StateError>;

    async fn list_referenced_artifact_digests(
        &self,
    ) -> Result<std::collections::HashSet<String>, StateError>;

    async fn wal_checkpoint_passive_if_sqlite(&self) -> Result<bool, StateError> {
        Ok(false)
    }

    async fn publish_provider_cooldown(&self, _payload_json: &str) -> Result<(), StateError> {
        Ok(())
    }

    async fn upsert_value_provenance(
        &self,
        _tenant_id: &TenantId,
        _task_id: TaskId,
        _record: &orbit_core::ValueProvenance,
    ) -> Result<(), StateError> {
        Ok(())
    }

    async fn list_value_provenance_for_task(
        &self,
        _tenant_id: &TenantId,
        _task_id: TaskId,
    ) -> Result<Vec<orbit_core::ValueProvenance>, StateError> {
        Ok(Vec::new())
    }

    async fn declassify_value_provenance(
        &self,
        _tenant_id: &TenantId,
        _task_id: TaskId,
        _value_ref: &str,
        _sink_tool_name: &str,
    ) -> Result<bool, StateError> {
        Ok(false)
    }

    async fn register_workspace(
        &self,
        params: RegisterWorkspaceParams,
    ) -> Result<StoredWorkspace, StateError>;

    async fn get_workspace(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
    ) -> Result<Option<StoredWorkspace>, StateError>;

    async fn list_workspaces_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredWorkspace>, StateError>;

    async fn list_workspace_files(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
    ) -> Result<Vec<StoredWorkspaceFile>, StateError>;

    async fn record_workspace_read(
        &self,
        params: RecordWorkspaceReadParams,
    ) -> Result<(), StateError>;

    async fn commit_workspace_patch_atomic(
        &self,
        params: CommitWorkspacePatchParams,
    ) -> Result<CommitWorkspacePatchOutcome, StateError>;

    async fn quarantine_task_atomic(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError>;

    async fn clear_task_quarantine_atomic(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError>;

    // ── F1.2 Signed Run Receipts, Signing Keys & Clean Outcome Evidence ──────

    async fn upsert_receipt_signing_key(
        &self,
        tenant_id: &TenantId,
        key: &orbit_core::SigningKeyRecord,
    ) -> Result<(), StateError>;

    async fn get_receipt_signing_key(
        &self,
        tenant_id: &TenantId,
        kid: &str,
    ) -> Result<Option<orbit_core::SigningKeyRecord>, StateError>;

    async fn list_receipt_signing_keys(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<orbit_core::SigningKeyRecord>, StateError>;

    async fn save_run_receipt_atomic(
        &self,
        params: SaveRunReceiptParams,
    ) -> Result<StoredRunReceipt, StateError>;

    async fn get_run_receipt(
        &self,
        tenant_id: &TenantId,
        receipt_id: orbit_core::ReceiptId,
    ) -> Result<Option<StoredRunReceipt>, StateError>;

    async fn list_run_receipts_for_task(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
    ) -> Result<Vec<StoredRunReceipt>, StateError>;

    async fn list_run_receipts_for_tenant(
        &self,
        tenant_id: &TenantId,
        task_id: Option<TaskId>,
        workspace_id: Option<WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<StoredRunReceipt>, StateError>;

    async fn list_action_outcome_evidence(
        &self,
        tenant_id: &TenantId,
        action_class: Option<&str>,
        limit: u32,
    ) -> Result<Vec<StoredActionOutcomeEvidence>, StateError>;

    // ── F1.3 Scoped CoW Recovery, Commit File Lineage & Saga Compensators ────

    async fn record_workspace_commit_files(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        deltas: &[orbit_core::WorkspaceCommitFileDelta],
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn list_workspace_commit_files_for_task(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        task_id: TaskId,
    ) -> Result<Vec<orbit_core::WorkspaceCommitFileDelta>, StateError>;

    async fn list_subsequent_workspace_commit_files(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        exclude_task_id: TaskId,
    ) -> Result<Vec<orbit_core::WorkspaceCommitFileDelta>, StateError>;

    async fn apply_workspace_revert_atomic(
        &self,
        params: ApplyWorkspaceRevertParams,
    ) -> Result<StoredRecoveryExecution, StateError>;

    async fn upsert_saga_compensator(
        &self,
        tenant_id: &TenantId,
        contract: &orbit_core::RegisteredCompensatorContract,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn get_saga_compensator(
        &self,
        tenant_id: &TenantId,
        tool_id: &str,
    ) -> Result<Option<orbit_core::RegisteredCompensatorContract>, StateError>;

    async fn list_saga_compensators(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<orbit_core::RegisteredCompensatorContract>, StateError>;

    async fn list_recovery_executions(
        &self,
        tenant_id: &TenantId,
        workspace_id: Option<WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<StoredRecoveryExecution>, StateError>;

    async fn register_worker_card_atomic(
        &self,
        params: RegisterWorkerCardParams,
    ) -> Result<(StoredWorkerCard, bool), StateError>;

    async fn get_worker_card_by_id(
        &self,
        tenant_id: &TenantId,
        card_id: orbit_core::WorkerCardId,
    ) -> Result<Option<StoredWorkerCard>, StateError>;

    async fn get_worker_card_by_digest(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
    ) -> Result<Option<StoredWorkerCard>, StateError>;

    async fn get_latest_worker_card_by_slug(
        &self,
        tenant_id: &TenantId,
        slug: &str,
    ) -> Result<Option<StoredWorkerCard>, StateError>;

    async fn list_worker_cards_for_tenant(
        &self,
        tenant_id: &TenantId,
        slug: Option<&str>,
        status: Option<orbit_core::WorkerCardStatus>,
        limit: u32,
    ) -> Result<Vec<StoredWorkerCard>, StateError>;

    async fn list_worker_card_trust_states(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
    ) -> Result<BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>, StateError>;

    async fn revoke_worker_card_atomic(
        &self,
        tenant_id: &TenantId,
        card_id: orbit_core::WorkerCardId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<StoredWorkerCard, StateError>;

    async fn record_verifier_attestation_atomic(
        &self,
        params: RecordVerifierAttestationParams,
    ) -> Result<StoredVerifierAttestation, StateError>;

    async fn list_verifier_attestations_for_task(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
        limit: u32,
    ) -> Result<Vec<StoredVerifierAttestation>, StateError>;

    async fn get_latest_verifier_attestation_for_task(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
    ) -> Result<Option<StoredVerifierAttestation>, StateError>;

    async fn issue_gatekeeper_release_token_atomic(
        &self,
        params: IssueGatekeeperTokenParams,
    ) -> Result<StoredGatekeeperToken, StateError>;

    async fn consume_gatekeeper_release_token_atomic(
        &self,
        params: ConsumeGatekeeperTokenParams,
    ) -> Result<StoredGatekeeperToken, StateError>;

    async fn list_gatekeeper_release_tokens(
        &self,
        tenant_id: &TenantId,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<StoredGatekeeperToken>, StateError>;

    async fn list_card_action_outcomes_since(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<StoredActionOutcomeEvidence>, StateError>;

    async fn get_worker_card_trust_window_reset(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        action_risk_class: orbit_core::ActionRiskClass,
    ) -> Result<Option<OffsetDateTime>, StateError>;

    async fn create_trust_promotion_request_atomic(
        &self,
        params: CreateTrustPromotionParams,
    ) -> Result<StoredTrustPromotionRequest, StateError>;

    async fn list_trust_promotion_requests(
        &self,
        tenant_id: &TenantId,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<StoredTrustPromotionRequest>, StateError>;

    async fn decide_trust_promotion_atomic(
        &self,
        tenant_id: &TenantId,
        request_id: orbit_core::PromotionRequestId,
        approve: bool,
        reviewed_by: &str,
        review_note: &str,
        now: OffsetDateTime,
    ) -> Result<StoredTrustPromotionRequest, StateError>;

    async fn apply_trust_demotion_atomic(
        &self,
        params: ApplyTrustDemotionParams,
    ) -> Result<StoredTrustTierAudit, StateError>;

    async fn list_trust_tier_audit_log(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        limit: u32,
    ) -> Result<Vec<StoredTrustTierAudit>, StateError>;

    async fn create_worker_card_schedule_atomic(
        &self,
        params: CreateCardScheduleParams,
    ) -> Result<StoredWorkerCardSchedule, StateError>;

    async fn get_worker_card_schedule(
        &self,
        tenant_id: &TenantId,
        schedule_id: orbit_core::ScheduleId,
    ) -> Result<Option<StoredWorkerCardSchedule>, StateError>;

    async fn list_worker_card_schedules(
        &self,
        tenant_id: &TenantId,
        limit: u32,
    ) -> Result<Vec<StoredWorkerCardSchedule>, StateError>;

    async fn set_worker_card_schedule_enabled(
        &self,
        tenant_id: &TenantId,
        schedule_id: orbit_core::ScheduleId,
        enabled: bool,
    ) -> Result<StoredWorkerCardSchedule, StateError>;

    async fn advance_worker_card_schedule_atomic(
        &self,
        tenant_id: &TenantId,
        schedule_id: orbit_core::ScheduleId,
        now: OffsetDateTime,
    ) -> Result<StoredWorkerCardSchedule, StateError>;

    /// Returns the maximum of `license_clock_watermark.high_water_unix_secs` and `MAX(ts)` from `events`.
    async fn get_clock_watermark(&self) -> Result<Option<OffsetDateTime>, StateError>;

    /// Atomically advances the monotonic license clock watermark (`MAX(high_water_unix_secs, now_unix)`).
    async fn advance_clock_watermark(
        &self,
        now: OffsetDateTime,
        license_id: &str,
    ) -> Result<OffsetDateTime, StateError>;

    #[allow(clippy::too_many_arguments)]
    async fn upsert_tenant_provider_key(
        &self,
        tenant_id: &TenantId,
        provider: &str,
        key_hint: &str,
        nonce_b64: &str,
        ciphertext_b64: &str,
        key_version: i32,
        now: OffsetDateTime,
    ) -> Result<StoredProviderKeyMeta, StateError>;

    async fn list_tenant_provider_keys(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredProviderKeyMeta>, StateError>;

    async fn get_tenant_provider_key_encrypted(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<Option<StoredProviderKeyEncrypted>, StateError>;

    async fn delete_tenant_provider_key(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<bool, StateError>;

    async fn create_tenant_provider_key(
        &self,
        params: CreateNamedProviderKeyParams,
    ) -> Result<StoredProviderKeyMeta, StateError>;

    async fn update_tenant_provider_key(
        &self,
        params: UpdateNamedProviderKeyParams,
    ) -> Result<StoredProviderKeyMeta, StateError>;

    async fn delete_tenant_provider_key_by_id(
        &self,
        tenant_id: &TenantId,
        key_id: &str,
    ) -> Result<bool, StateError>;

    async fn reorder_tenant_provider_keys(
        &self,
        tenant_id: &TenantId,
        ordered_key_ids: &[String],
        now: OffsetDateTime,
    ) -> Result<Vec<StoredProviderKeyMeta>, StateError>;

    async fn get_tenant_provider_key_encrypted_by_id(
        &self,
        tenant_id: &TenantId,
        key_id: &str,
    ) -> Result<Option<StoredProviderKeyEncrypted>, StateError>;

    async fn list_tenant_provider_keys_encrypted(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredProviderKeyEncrypted>, StateError>;

    async fn create_tenant_project(
        &self,
        params: CreateProjectParams,
    ) -> Result<ProjectRecord, StateError>;

    async fn list_tenant_projects(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<ProjectRecord>, StateError>;

    async fn touch_api_key_usage(
        &self,
        key_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn record_gateway_usage_event(
        &self,
        params: RecordGatewayUsageEventParams,
    ) -> Result<(), StateError>;

    async fn list_gateway_usage_events(
        &self,
        tenant_id: &TenantId,
        from_ts: OffsetDateTime,
        to_ts: OffsetDateTime,
        project_id: Option<&str>,
    ) -> Result<Vec<GatewayUsageEventRow>, StateError>;

    async fn get_tenant_project(
        &self,
        tenant_id: &TenantId,
        project_ref: &str,
    ) -> Result<Option<ProjectRecord>, StateError>;

    async fn update_tenant_project(
        &self,
        params: UpdateProjectParams,
    ) -> Result<ProjectRecord, StateError>;

    async fn delete_tenant_project(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        force: bool,
    ) -> Result<bool, StateError>;

    async fn reserve_project_daily_budget(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        required_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<i64, StateError>;

    async fn settle_project_daily_budget(
        &self,
        tenant_id: &TenantId,
        project_id: &str,
        reserved_nano_usd: i64,
        actual_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn save_gateway_run(
        &self,
        record: &orbit_core::GatewayRunHandoffRecord,
    ) -> Result<(), StateError>;

    async fn get_gateway_run(
        &self,
        tenant_id: &TenantId,
        run_id: &str,
    ) -> Result<Option<orbit_core::GatewayRunHandoffRecord>, StateError>;

    async fn list_gateway_runs_for_tenant(
        &self,
        tenant_id: &TenantId,
        project_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<orbit_core::GatewayRunHandoffRecord>, StateError>;

    async fn purge_expired_gateway_runs(&self, now: OffsetDateTime) -> Result<u64, StateError>;

    async fn set_agent_role_card(
        &self,
        agent_id: AgentId,
        version: &str,
        card: &orbit_core::AgentRoleCard,
    ) -> Result<(), StateError>;

    async fn get_agent_role_card(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<orbit_core::AgentRoleCard>, StateError>;

    async fn create_goal(&self, goal: &orbit_core::GoalRecord) -> Result<(), StateError>;

    async fn get_goal(
        &self,
        tenant_id: &TenantId,
        goal_id: orbit_core::GoalId,
    ) -> Result<Option<orbit_core::GoalRecord>, StateError>;

    async fn update_goal(&self, goal: &orbit_core::GoalRecord) -> Result<(), StateError>;

    async fn list_goals(
        &self,
        tenant_id: &TenantId,
        limit: u32,
    ) -> Result<Vec<orbit_core::GoalRecord>, StateError>;

    async fn inject_task_context_once(
        &self,
        task_id: TaskId,
        context_value: serde_json::Value,
        parent_taint: TaintState,
    ) -> Result<bool, StateError>;

    async fn get_or_create_credit_account(
        &self,
        tenant_id: &TenantId,
        default_enforced: bool,
        now: OffsetDateTime,
    ) -> Result<TenantCreditAccount, StateError>;

    #[allow(clippy::too_many_arguments)]
    async fn credit_tenant_balance_idempotent(
        &self,
        tenant_id: &TenantId,
        kind: CreditLedgerKind,
        amount_nano_usd: i64,
        external_ref: Option<&str>,
        description: &str,
        enforce_credits: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<CreditTopupResult, StateError>;

    async fn debit_tenant_credits_atomic(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        description: &str,
        now: OffsetDateTime,
    ) -> Result<CreditDebitResult, StateError>;

    #[allow(clippy::too_many_arguments)]
    async fn debit_tenant_credits_idempotent(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        external_ref: &str,
        description: &str,
        is_inflight: bool,
        now: OffsetDateTime,
    ) -> Result<CreditDebitIdempotentResult, StateError>;

    async fn list_credit_ledger(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<CreditLedgerEntry>, StateError>;

    async fn upsert_tenant_guardrails(
        &self,
        policy: &TenantGuardrailPolicy,
    ) -> Result<TenantGuardrailPolicy, StateError>;

    async fn get_tenant_guardrails(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<TenantGuardrailPolicy>, StateError>;

    async fn get_tenant_profile(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<TenantProfile>, StateError>;

    async fn upsert_tenant_profile(
        &self,
        profile: &TenantProfile,
    ) -> Result<TenantProfile, StateError>;

    async fn create_checkout_order(
        &self,
        order: &CheckoutOrderRecord,
    ) -> Result<CheckoutOrderRecord, StateError>;

    async fn get_checkout_order(
        &self,
        order_id: &str,
    ) -> Result<Option<CheckoutOrderRecord>, StateError>;

    async fn update_checkout_order_status(
        &self,
        order_id: &str,
        status: CheckoutOrderStatus,
        external_payment_id: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<CheckoutOrderRecord, StateError>;

    async fn issue_or_get_billing_invoice(
        &self,
        params: IssueInvoiceParams,
    ) -> Result<(BillingInvoiceRecord, bool), StateError>;

    async fn list_tenant_billing_invoices(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<BillingInvoiceRecord>, StateError>;

    async fn get_tenant_billing_invoice(
        &self,
        tenant_id: &TenantId,
        invoice_id: &str,
    ) -> Result<Option<BillingInvoiceRecord>, StateError>;

    async fn list_admin_billing_invoices(
        &self,
        fy_code: Option<&str>,
        tenant_id: Option<&TenantId>,
        limit: usize,
    ) -> Result<Vec<BillingInvoiceRecord>, StateError>;

    async fn delete_all_tenant_provider_keys(
        &self,
        tenant_id: &TenantId,
    ) -> Result<u64, StateError>;

    async fn revoke_all_api_keys_for_tenant(
        &self,
        tenant_id: &TenantId,
        now: OffsetDateTime,
    ) -> Result<u64, StateError>;

    async fn reset_tenant_alert_watermarks_on_credit(
        &self,
        tenant_id: &TenantId,
        new_balance_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError>;

    async fn claim_due_low_balance_alerts(
        &self,
        threshold_nano_usd: i64,
        limit: u32,
        now: OffsetDateTime,
    ) -> Result<Vec<LowBalanceAlertCandidate>, StateError>;

    async fn upsert_tenant_member(
        &self,
        member: &TenantMemberRecord,
    ) -> Result<TenantMemberRecord, StateError>;

    async fn list_tenant_members(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantMemberRecord>, StateError>;

    async fn remove_tenant_member(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
    ) -> Result<bool, StateError>;

    async fn list_memberships_for_email(
        &self,
        email: &str,
    ) -> Result<Vec<TenantMemberRecord>, StateError>;

    async fn create_tenant_invite(
        &self,
        invite: &TenantInviteRecord,
    ) -> Result<TenantInviteRecord, StateError>;

    async fn list_tenant_invites(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantInviteRecord>, StateError>;

    async fn revoke_tenant_invite(
        &self,
        tenant_id: &TenantId,
        invite_id: &str,
    ) -> Result<bool, StateError>;

    async fn accept_tenant_invite_by_token_hash(
        &self,
        token_sha256: &str,
        accepting_email: &str,
        now: OffsetDateTime,
    ) -> Result<TenantMemberRecord, StateError>;

    async fn get_tenant_activation_status(
        &self,
        tenant_id: &TenantId,
    ) -> Result<TenantActivationStatus, StateError>;

    async fn append_admin_audit_entry(
        &self,
        params: AppendAdminAuditParams,
    ) -> Result<AdminAuditEntry, StateError>;

    async fn list_admin_audit_entries(
        &self,
        filter: &AdminAuditFilter,
    ) -> Result<Vec<AdminAuditEntry>, StateError>;

    async fn count_admin_audit_entries(&self, filter: &AdminAuditFilter)
        -> Result<u64, StateError>;

    async fn verify_admin_audit_log(&self) -> Result<AdminAuditVerifyReport, StateError>;

    async fn get_platform_settings(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformSettings, StateError>;

    async fn upsert_platform_settings(
        &self,
        settings: &PlatformSettings,
    ) -> Result<PlatformSettings, StateError>;

    async fn get_admin_overview_stats(&self) -> Result<AdminOverviewStats, StateError>;

    async fn list_admin_tenant_summaries(
        &self,
        status_filter: Option<TenantStatus>,
        search: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<AdminTenantSummary>, StateError>;

    async fn count_admin_tenant_summaries(
        &self,
        status_filter: Option<TenantStatus>,
        search: Option<&str>,
    ) -> Result<u64, StateError>;

    async fn list_admin_members_paged(
        &self,
        filter: &AdminMembersFilter,
    ) -> Result<AdminMembersPage, StateError>;

    async fn update_admin_tenant_member_role(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
        new_role: Role,
        force: bool,
    ) -> Result<Option<(TenantMemberRecord, Role)>, StateError>;

    async fn remove_admin_tenant_member(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
        force: bool,
    ) -> Result<Option<TenantMemberRecord>, StateError>;

    async fn revoke_admin_tenant_invite(
        &self,
        tenant_id: &TenantId,
        invite_id: &str,
    ) -> Result<Option<TenantInviteRecord>, StateError>;

    async fn update_tenant_status_and_quotas(
        &self,
        tenant_id: &TenantId,
        status: Option<TenantStatus>,
        quota: Option<&TenantQuota>,
        now: OffsetDateTime,
    ) -> Result<TenantRecord, StateError>;

    async fn list_api_keys_for_tenant(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredApiKey>, StateError>;

    async fn get_platform_kill_switches(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformKillSwitches, StateError>;

    async fn upsert_platform_kill_switches(
        &self,
        switches: &PlatformKillSwitches,
    ) -> Result<PlatformKillSwitches, StateError>;

    async fn get_platform_rate_overrides(
        &self,
        now: OffsetDateTime,
    ) -> Result<PlatformRateOverrides, StateError>;

    async fn upsert_platform_rate_overrides(
        &self,
        overrides: &PlatformRateOverrides,
    ) -> Result<PlatformRateOverrides, StateError>;

    async fn list_admin_live_tasks(
        &self,
        filter: &AdminLiveTasksFilter,
    ) -> Result<Vec<AdminLiveTaskSummary>, StateError>;

    async fn count_admin_live_tasks(
        &self,
        filter: &AdminLiveTasksFilter,
    ) -> Result<u64, StateError>;

    async fn get_admin_f1_f2_vitals_counts(&self) -> Result<AdminF1F2VitalsCounts, StateError>;

    async fn list_admin_worker_cards(
        &self,
        filter: &AdminWorkerCardsFilter,
    ) -> Result<Vec<AdminWorkerCardSummary>, StateError>;

    async fn force_quarantine_worker_card(
        &self,
        card_id: orbit_core::WorkerCardId,
        actor: &str,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<Option<(AdminWorkerCardSummary, usize)>, StateError>;

    async fn cancel_all_active_tasks_for_tenant(
        &self,
        tenant_id: &TenantId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TenantKillAllResult, StateError>;

    async fn list_admin_security_shield_events(
        &self,
        filter: &AdminSecurityShieldFilter,
    ) -> Result<AdminSecurityShieldReport, StateError>;

    async fn record_payment_webhook_delivery(
        &self,
        record: &PaymentWebhookDelivery,
    ) -> Result<PaymentWebhookDelivery, StateError>;

    async fn get_payment_webhook_delivery(
        &self,
        delivery_id: &str,
    ) -> Result<Option<PaymentWebhookDelivery>, StateError>;

    async fn list_payment_webhook_deliveries(
        &self,
        filter: &AdminWebhookFilter,
    ) -> Result<Vec<PaymentWebhookDelivery>, StateError>;

    async fn count_payment_webhook_deliveries(
        &self,
        filter: &AdminWebhookFilter,
    ) -> Result<u64, StateError>;

    async fn update_payment_webhook_replay_result(
        &self,
        delivery_id: &str,
        status: WebhookDeliveryStatus,
        error_message: Option<&str>,
        replayed_at: OffsetDateTime,
    ) -> Result<PaymentWebhookDelivery, StateError>;

    async fn create_enterprise_lead(
        &self,
        lead: &EnterpriseLead,
    ) -> Result<EnterpriseLead, StateError>;

    async fn list_enterprise_leads(
        &self,
        filter: &AdminLeadFilter,
    ) -> Result<Vec<EnterpriseLead>, StateError>;

    async fn get_enterprise_lead(
        &self,
        lead_id: &str,
    ) -> Result<Option<EnterpriseLead>, StateError>;

    async fn update_enterprise_lead(
        &self,
        lead_id: &str,
        patch: &UpdateEnterpriseLeadParams,
    ) -> Result<EnterpriseLead, StateError>;

    async fn create_enterprise_license_record(
        &self,
        record: &EnterpriseLicenseRecord,
    ) -> Result<EnterpriseLicenseRecord, StateError>;

    async fn list_enterprise_license_records(
        &self,
        filter: &AdminLicenseFilter,
    ) -> Result<Vec<EnterpriseLicenseRecord>, StateError>;

    async fn get_enterprise_license_record(
        &self,
        registry_id: &str,
    ) -> Result<Option<EnterpriseLicenseRecord>, StateError>;

    async fn update_enterprise_license_record(
        &self,
        registry_id: &str,
        patch: &UpdateEnterpriseLicenseParams,
    ) -> Result<EnterpriseLicenseRecord, StateError>;

    // -- God-Mode v2: Support Tickets, Errors, Rate-Limits, Overrides, IP Rules,
    // -- Feature Flags, Targeted Notices, and Anomaly Radar
    async fn create_support_ticket(
        &self,
        ticket: &orbit_core::SupportTicketRecord,
    ) -> Result<orbit_core::SupportTicketRecord, StateError>;

    async fn get_support_ticket(
        &self,
        ticket_id: &str,
    ) -> Result<Option<orbit_core::SupportTicketRecord>, StateError>;

    async fn list_support_tickets(
        &self,
        filter: &SupportTicketFilter,
    ) -> Result<(Vec<orbit_core::SupportTicketRecord>, u64), StateError>;

    async fn update_support_ticket(
        &self,
        ticket_id: &str,
        patch: &UpdateSupportTicketParams,
    ) -> Result<Option<orbit_core::SupportTicketRecord>, StateError>;

    async fn record_error_occurrence(
        &self,
        params: &RecordErrorOccurrenceParams,
    ) -> Result<orbit_core::ErrorGroupRecord, StateError>;

    async fn list_error_groups(
        &self,
        filter: &ErrorGroupFilter,
    ) -> Result<(Vec<orbit_core::ErrorGroupRecord>, u64), StateError>;

    async fn get_error_group_with_samples(
        &self,
        fingerprint: &str,
        sample_limit: usize,
    ) -> Result<
        Option<(
            orbit_core::ErrorGroupRecord,
            Vec<orbit_core::ErrorSampleRecord>,
        )>,
        StateError,
    >;

    async fn list_error_samples_for_tenant(
        &self,
        tenant_id: &str,
        limit: usize,
    ) -> Result<Vec<orbit_core::ErrorSampleRecord>, StateError>;

    async fn update_error_group(
        &self,
        fingerprint: &str,
        status: Option<&str>,
        admin_notes: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::ErrorGroupRecord>, StateError>;

    async fn record_rate_limit_event(
        &self,
        event: &orbit_core::RateLimitEventRecord,
    ) -> Result<(), StateError>;

    async fn list_rate_limit_events(
        &self,
        filter: &RateLimitEventFilter,
    ) -> Result<(Vec<orbit_core::RateLimitEventRecord>, u64), StateError>;

    async fn get_tenant_rate_limit_override(
        &self,
        tenant_id: &str,
    ) -> Result<Option<orbit_core::TenantRateLimitOverrideRecord>, StateError>;

    async fn list_active_tenant_rate_limit_overrides(
        &self,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::TenantRateLimitOverrideRecord>, StateError>;

    async fn upsert_tenant_rate_limit_override(
        &self,
        record: &orbit_core::TenantRateLimitOverrideRecord,
    ) -> Result<orbit_core::TenantRateLimitOverrideRecord, StateError>;

    async fn list_ip_access_rules(&self)
        -> Result<Vec<orbit_core::IpAccessRuleRecord>, StateError>;

    async fn create_ip_access_rule(
        &self,
        rule: &orbit_core::IpAccessRuleRecord,
    ) -> Result<orbit_core::IpAccessRuleRecord, StateError>;

    async fn delete_ip_access_rule(
        &self,
        rule_id: &str,
    ) -> Result<Option<orbit_core::IpAccessRuleRecord>, StateError>;

    async fn list_tenant_feature_flags(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<orbit_core::TenantFeatureFlagRecord>, StateError>;

    async fn upsert_tenant_feature_flag(
        &self,
        flag: &orbit_core::TenantFeatureFlagRecord,
    ) -> Result<orbit_core::TenantFeatureFlagRecord, StateError>;

    async fn create_tenant_notice(
        &self,
        notice: &orbit_core::TenantNoticeRecord,
    ) -> Result<orbit_core::TenantNoticeRecord, StateError>;

    async fn list_all_tenant_notices(
        &self,
    ) -> Result<Vec<orbit_core::TenantNoticeRecord>, StateError>;

    async fn update_tenant_notice_active(
        &self,
        notice_id: &str,
        active: bool,
    ) -> Result<Option<orbit_core::TenantNoticeRecord>, StateError>;

    async fn list_effective_notices_for_tenant(
        &self,
        tenant_id: &str,
        is_suspended: bool,
        is_low_balance: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::TenantNoticeRecord>, StateError>;

    async fn dismiss_tenant_notice(
        &self,
        notice_id: &str,
        tenant_id: &str,
        now: OffsetDateTime,
    ) -> Result<bool, StateError>;

    async fn get_admin_anomalies(
        &self,
        window_hours: u64,
        now: OffsetDateTime,
    ) -> Result<AdminAnomaliesSnapshot, StateError>;

    // -- God-Mode v2 Part 1B: Coupons, Live CMS, Media, Status Incidents,
    // -- Changelog, and Server-Authoritative Credit Packs
    async fn list_coupons(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<orbit_core::CouponRecord>, u64), StateError>;

    async fn get_coupon_by_code(
        &self,
        code: &str,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError>;

    async fn create_coupon(
        &self,
        coupon: &orbit_core::CouponRecord,
    ) -> Result<orbit_core::CouponRecord, StateError>;

    async fn update_coupon(
        &self,
        coupon_id: &str,
        description: Option<&str>,
        active: Option<bool>,
        max_redemptions: Option<i64>,
        expires_at: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError>;

    async fn delete_coupon(
        &self,
        coupon_id: &str,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError>;

    async fn list_coupon_redemptions(
        &self,
        coupon_id: Option<&str>,
        tenant_id: Option<&str>,
    ) -> Result<Vec<orbit_core::CouponRedemptionRecord>, StateError>;

    async fn count_tenant_coupon_redemptions(
        &self,
        coupon_id: &str,
        tenant_id: &str,
    ) -> Result<i64, StateError>;

    async fn redeem_fixed_credit_coupon_atomic(
        &self,
        code: &str,
        tenant_id: &TenantId,
        redeemed_by: &str,
        now: OffsetDateTime,
    ) -> Result<(orbit_core::CouponRedemptionRecord, i64), StateError>;

    async fn list_cms_revisions(
        &self,
    ) -> Result<Vec<orbit_core::SiteCmsRevisionRecord>, StateError>;

    async fn upsert_cms_draft(
        &self,
        content_json: &serde_json::Value,
        change_note: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<orbit_core::SiteCmsRevisionRecord, StateError>;

    async fn publish_cms_draft(
        &self,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError>;

    async fn rollback_cms_revision(
        &self,
        revision_id: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError>;

    async fn get_published_cms(
        &self,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError>;

    async fn create_media_asset(
        &self,
        asset: &orbit_core::SiteMediaAssetRecord,
    ) -> Result<orbit_core::SiteMediaAssetRecord, StateError>;

    async fn list_media_assets(&self) -> Result<Vec<orbit_core::SiteMediaAssetRecord>, StateError>;

    async fn get_media_asset(
        &self,
        media_id: &str,
    ) -> Result<Option<orbit_core::SiteMediaAssetRecord>, StateError>;

    async fn delete_media_asset(
        &self,
        media_id: &str,
    ) -> Result<Option<orbit_core::SiteMediaAssetRecord>, StateError>;

    async fn list_status_incidents(
        &self,
        public_only: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::StatusIncidentRecord>, StateError>;

    async fn create_status_incident(
        &self,
        inc: &orbit_core::StatusIncidentRecord,
    ) -> Result<orbit_core::StatusIncidentRecord, StateError>;

    async fn update_status_incident(
        &self,
        incident_id: &str,
        status: Option<&str>,
        severity: Option<&str>,
        update_message: Option<&str>,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::StatusIncidentRecord>, StateError>;

    async fn delete_status_incident(
        &self,
        incident_id: &str,
    ) -> Result<Option<orbit_core::StatusIncidentRecord>, StateError>;

    async fn list_changelog_entries(
        &self,
        published_only: bool,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<orbit_core::ChangelogEntryRecord>, u64), StateError>;

    async fn create_changelog_entry(
        &self,
        entry: &orbit_core::ChangelogEntryRecord,
    ) -> Result<orbit_core::ChangelogEntryRecord, StateError>;

    async fn update_changelog_entry(
        &self,
        entry_id: &str,
        title: Option<&str>,
        summary_md: Option<&str>,
        category: Option<&str>,
        published: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::ChangelogEntryRecord>, StateError>;

    async fn delete_changelog_entry(
        &self,
        entry_id: &str,
    ) -> Result<Option<orbit_core::ChangelogEntryRecord>, StateError>;

    async fn list_credit_packs(
        &self,
        active_only: bool,
    ) -> Result<Vec<orbit_core::CreditPackRecord>, StateError>;

    async fn create_credit_pack(
        &self,
        pack: &orbit_core::CreditPackRecord,
    ) -> Result<orbit_core::CreditPackRecord, StateError>;

    #[allow(clippy::too_many_arguments)]
    async fn update_credit_pack(
        &self,
        pack_id: &str,
        label: Option<&str>,
        amount_minor: Option<i64>,
        credit_value_nano_usd: Option<i64>,
        bonus_bps: Option<i32>,
        badge_text: Option<&str>,
        sort_order: Option<i32>,
        active: Option<bool>,
        updated_by: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::CreditPackRecord>, StateError>;

    async fn delete_credit_pack(
        &self,
        pack_id: &str,
    ) -> Result<Option<orbit_core::CreditPackRecord>, StateError>;
}

/// Parameters to append an immutable hash-chained entry to `admin_audit_log`.
#[derive(Debug, Clone)]
pub struct AppendAdminAuditParams {
    pub entry_id: String,
    pub actor: String,
    pub actor_ip: Option<String>,
    pub action: String,
    pub target_tenant_id: Option<String>,
    pub target_resource: Option<String>,
    pub reason: String,
    pub before_json: Option<serde_json::Value>,
    pub after_json: Option<serde_json::Value>,
    pub now: OffsetDateTime,
}

/// Filter parameters for querying `admin_audit_log`.
#[derive(Debug, Clone, Default)]
pub struct AdminAuditFilter {
    pub limit: usize,
    pub offset: usize,
    pub action: Option<String>,
    pub target_tenant_id: Option<String>,
    pub ascending: bool,
}

/// Filter parameters for cross-tenant members & pending invites (`GET /v1/admin/members`).
#[derive(Debug, Clone, Default)]
pub struct AdminMembersFilter {
    pub tenant_id: Option<String>,
    pub search: Option<String>,
    pub role: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

/// Paginated cross-tenant members & pending invites result.
#[derive(Debug, Clone, Default)]
pub struct AdminMembersPage {
    pub members: Vec<TenantMemberRecord>,
    pub invites: Vec<TenantInviteRecord>,
    pub members_total: u64,
    pub invites_total: u64,
}

/// Verification report for `admin_audit_log` SHA-256 chain integrity.
#[derive(Debug, Clone)]
pub struct AdminAuditVerifyReport {
    pub verified: bool,
    pub total_entries: u64,
    pub latest_hash: String,
    pub first_broken_seq_id: Option<i64>,
}

/// Cross-tenant platform KPIs for `/v1/admin/overview`.
#[derive(Debug, Clone, Default)]
pub struct AdminOverviewStats {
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
}

/// Cross-tenant summary row for `/v1/admin/tenants`.
#[derive(Debug, Clone)]
pub struct AdminTenantSummary {
    pub tenant_id: TenantId,
    pub display_name: String,
    pub status: TenantStatus,
    pub balance_nano_usd: i64,
    pub enforced: bool,
    pub active_tasks: u64,
    pub active_api_keys: u64,
    pub byok_provider_count: u64,
    pub created_at: OffsetDateTime,
    pub account_type: Option<String>,
    pub workspace_name: Option<String>,
    pub organization_name: Option<String>,
    pub onboarding_completed: bool,
    pub country_code: Option<String>,
    pub has_gstin: bool,
    pub consent_withdrawn: bool,
    pub deletion_requested_at: Option<OffsetDateTime>,
    pub scheduled_purge_at: Option<OffsetDateTime>,
}

/// Claimed low-balance alert candidate for spam-proof email delivery.
#[derive(Debug, Clone)]
pub struct LowBalanceAlertCandidate {
    pub tenant_id: TenantId,
    pub alert_kind: LowBalanceAlertKind,
    pub balance_nano_usd: i64,
    pub threshold_nano_usd: i64,
    pub workspace_name: Option<String>,
    pub recipient_email: Option<String>,
}

/// Filter parameters for cross-tenant live task radar (`/v1/admin/fleet/tasks`).
#[derive(Debug, Clone, Default)]
pub struct AdminLiveTasksFilter {
    pub tenant_id: Option<String>,
    pub status: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

/// Cross-tenant F1/F2 health counters included in `/v1/admin/system/vitals`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminF1F2VitalsCounts {
    pub quarantined_tasks_count: u64,
    pub conflicted_tasks_count: u64,
    pub scheduled_worker_cards_count: u64,
}

/// Filter parameters for cross-tenant Worker Card overview (`/v1/admin/worker-cards`).
#[derive(Debug, Clone, Default)]
pub struct AdminWorkerCardsFilter {
    pub tenant_id: Option<String>,
    pub status: Option<String>,
    pub trust_tier: Option<String>,
    pub limit: usize,
}

/// Cross-tenant Worker Card summary row for `/v1/admin/worker-cards`.
#[derive(Debug, Clone)]
pub struct AdminWorkerCardSummary {
    pub card_id: orbit_core::WorkerCardId,
    pub tenant_id: TenantId,
    pub slug: String,
    pub version_seq: u64,
    pub card_digest: ContentDigest,
    pub model_pin: String,
    pub status: String,
    pub schedule_eligible: bool,
    pub trust_tiers: BTreeMap<String, String>,
    pub created_at: OffsetDateTime,
}

/// Cross-tenant task summary row for `/v1/admin/fleet/tasks`.
#[derive(Debug, Clone)]
pub struct AdminLiveTaskSummary {
    pub task_id: TaskId,
    pub tenant_id: TenantId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub status: String,
    pub attempt_epoch: AttemptEpoch,
    pub priority: String,
    pub error_code: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Result of `POST /v1/admin/tenants/{tenant_id}/kill-all`.
#[derive(Debug, Clone, Default)]
pub struct TenantKillAllResult {
    pub cancelled_tasks: u64,
    pub released_leases: u64,
}

/// Filter parameters for `/v1/admin/security/shield`.
#[derive(Debug, Clone, Default)]
pub struct AdminSecurityShieldFilter {
    pub tenant_id: Option<String>,
    pub kind: Option<String>,
    pub limit: usize,
}

/// Filter for listing payment webhook deliveries.
#[derive(Debug, Clone, Default)]
pub struct AdminWebhookFilter {
    pub provider: Option<String>,
    pub status: Option<String>,
    pub tenant_id: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

/// Filter for listing enterprise CRM leads.
#[derive(Debug, Clone, Default)]
pub struct AdminLeadFilter {
    pub status: Option<String>,
    pub search: Option<String>,
    pub limit: usize,
}

/// Patch parameters for updating an enterprise CRM lead.
#[derive(Debug, Clone)]
pub struct UpdateEnterpriseLeadParams {
    pub status: Option<EnterpriseLeadStatus>,
    pub assigned_tenant_id: Option<String>,
    pub notes: Option<String>,
    pub updated_at: OffsetDateTime,
}

/// Filter for listing enterprise license registry records.
#[derive(Debug, Clone)]
pub struct AdminLicenseFilter {
    pub status: Option<String>,
    pub expiring_within_days: Option<u32>,
    pub now: OffsetDateTime,
    pub limit: usize,
}

/// Patch parameters for updating an enterprise license registry record.
#[derive(Debug, Clone)]
pub struct UpdateEnterpriseLicenseParams {
    pub status: Option<EnterpriseLicenseStatus>,
    pub ghcr_pull_token_issued: Option<bool>,
    pub eula_accepted_at: Option<OffsetDateTime>,
    pub notes: Option<String>,
    pub updated_at: OffsetDateTime,
}

/// Cross-tenant security/abuse event row.
#[derive(Debug, Clone)]
pub struct AdminSecurityShieldEvent {
    pub seq_id: i64,
    pub tenant_id: String,
    pub workflow_id: String,
    pub task_id: Option<String>,
    pub event_kind: String,
    pub detail_json: String,
    pub ts: OffsetDateTime,
}

/// Aggregated count by security `event_kind`.
#[derive(Debug, Clone)]
pub struct AdminSecurityShieldKindCount {
    pub event_kind: String,
    pub count: u64,
}

/// Cross-tenant Security Shield feed + aggregated counts.
#[derive(Debug, Clone, Default)]
pub struct AdminSecurityShieldReport {
    pub events: Vec<AdminSecurityShieldEvent>,
    pub totals_by_kind: Vec<AdminSecurityShieldKindCount>,
}

/// Safe metadata-only view of a tenant's BYOK provider key (never contains ciphertext).
#[derive(Debug, Clone)]
pub struct StoredProviderKeyMeta {
    pub key_id: String,
    pub tenant_id: TenantId,
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub key_version: i32,
    pub priority_rank: i32,
    pub enabled: bool,
    pub role_tags: Vec<String>,
    pub starting_balance_nano_usd: Option<i64>,
    pub provider_reported_remaining_nano_usd: Option<i64>,
    pub last_health_status: Option<String>,
    pub last_health_http_status: Option<u16>,
    pub last_health_message: Option<String>,
    pub last_health_checked_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Internal encrypted BYOK provider key record for `LlmGateway` decryption.
#[derive(Debug, Clone)]
pub struct StoredProviderKeyEncrypted {
    pub key_id: String,
    pub tenant_id: TenantId,
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub key_version: i32,
    pub priority_rank: i32,
    pub enabled: bool,
    pub role_tags: Vec<String>,
    pub last_health_status: Option<String>,
    pub last_health_http_status: Option<u16>,
    pub last_health_message: Option<String>,
    pub last_health_checked_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Parameters for creating a named BYOK provider key (`1..N` per tenant).
#[derive(Debug, Clone)]
pub struct CreateNamedProviderKeyParams {
    pub key_id: String,
    pub tenant_id: TenantId,
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub key_version: i32,
    pub enabled: bool,
    pub role_tags: Vec<String>,
    pub starting_balance_nano_usd: Option<i64>,
    pub now: OffsetDateTime,
}

/// Parameters for updating a named BYOK provider key.
#[derive(Debug, Clone)]
pub struct UpdateNamedProviderKeyParams {
    pub tenant_id: TenantId,
    pub key_id: String,
    pub name: Option<String>,
    pub rotated_secret: Option<(String, String, String, i32)>,
    pub enabled: Option<bool>,
    pub role_tags: Option<Vec<String>>,
    pub priority_rank: Option<i32>,
    pub starting_balance_nano_usd: Option<Option<i64>>,
    pub provider_reported_remaining_nano_usd: Option<Option<i64>>,
    pub last_health_status: Option<String>,
    pub last_health_http_status: Option<Option<u16>>,
    pub last_health_message: Option<Option<String>>,
    pub last_health_checked_at: Option<OffsetDateTime>,
    pub now: OffsetDateTime,
}

/// Parameters for creating a tenant project.
#[derive(Debug, Clone)]
pub struct CreateProjectParams {
    pub project_id: String,
    pub tenant_id: TenantId,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub daily_budget_nano_usd: Option<i64>,
    pub protection_enabled: bool,
    pub pii_preset_override: Option<String>,
    pub routing_mode: ProjectRoutingMode,
    pub pinned_provider_key_ids: Option<Vec<String>>,
    pub default_model: Option<String>,
    pub routing_config_json: Option<String>,
    pub now: OffsetDateTime,
}

/// Parameters for updating a tenant project.
#[derive(Debug, Clone)]
pub struct UpdateProjectParams {
    pub tenant_id: TenantId,
    pub project_id: String,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub daily_budget_nano_usd: Option<Option<i64>>,
    pub protection_enabled: Option<bool>,
    pub pii_preset_override: Option<Option<String>>,
    pub routing_mode: Option<ProjectRoutingMode>,
    pub pinned_provider_key_ids: Option<Option<Vec<String>>>,
    pub default_model: Option<Option<String>>,
    pub routing_config_json: Option<Option<String>>,
    pub status: Option<ProjectStatus>,
    pub now: OffsetDateTime,
}

/// Immutable credit ledger entry.
#[derive(Debug, Clone)]
pub struct CreditLedgerEntry {
    pub entry_id: Uuid,
    pub tenant_id: TenantId,
    pub kind: CreditLedgerKind,
    pub amount_nano_usd: i64,
    pub balance_after_nano_usd: i64,
    pub external_ref: Option<String>,
    pub description: String,
    pub created_at: OffsetDateTime,
}

/// Result of an idempotent credit top-up.
#[derive(Debug, Clone)]
pub struct CreditTopupResult {
    pub account: TenantCreditAccount,
    pub entry: CreditLedgerEntry,
    pub idempotent_replay: bool,
}

/// Result of an atomic credit debit.
#[derive(Debug, Clone)]
pub struct CreditDebitResult {
    pub account: TenantCreditAccount,
    pub outcome: CreditAccessOutcome,
    pub entry: Option<CreditLedgerEntry>,
}

/// Result of an idempotent credit debit (e.g. daily storage metering).
#[derive(Debug, Clone)]
pub struct CreditDebitIdempotentResult {
    pub account: TenantCreditAccount,
    pub entry: Option<CreditLedgerEntry>,
    pub idempotent_replay: bool,
}

/// Caller identity & epoch context for shared blackboard / lease operations.
#[derive(Debug, Clone)]
pub struct StateCallerContext {
    pub task_id: Option<TaskId>,
    pub attempt_epoch: Option<AttemptEpoch>,
    pub principals: Vec<String>,
}

/// Parameters for [`StateStore::read_shared_state`].
#[derive(Debug, Clone)]
pub struct ReadStateParams {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub tenant_id: Option<TenantId>,
    pub caller: StateCallerContext,
    pub now: OffsetDateTime,
}

/// Parameters for writing a single blackboard key.
#[derive(Debug, Clone)]
pub struct WriteStateParams {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub value: serde_json::Value,
    pub expected_version: u64,
    pub conflict_policy: Option<ConflictPolicy>,
    pub acl: Option<StateAcl>,
    pub base_value: Option<serde_json::Value>,
    pub ttl_seconds: Option<u64>,
    pub summary: Option<String>,
    pub tags: Vec<String>,
    pub embedding: Option<Vec<f32>>,
    pub embedding_model: Option<String>,
    pub tenant_id: Option<TenantId>,
    pub caller: StateCallerContext,
    pub now: OffsetDateTime,
}

/// Parameters for deleting a blackboard key.
#[derive(Debug, Clone)]
pub struct DeleteStateParams {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub expected_version: Option<u64>,
    pub tenant_id: Option<TenantId>,
    pub caller: StateCallerContext,
    pub now: OffsetDateTime,
}

/// Single operation within an atomic multi-key state transaction.
#[derive(Debug, Clone)]
pub enum StateTxOperation {
    Put {
        scope: StateScope,
        scope_id: String,
        key: String,
        value: serde_json::Value,
        expected_version: u64,
        conflict_policy: Option<ConflictPolicy>,
        acl: Option<StateAcl>,
        base_value: Option<serde_json::Value>,
        ttl_seconds: Option<u64>,
        summary: Option<String>,
        tags: Vec<String>,
    },
    Delete {
        scope: StateScope,
        scope_id: String,
        key: String,
        expected_version: Option<u64>,
    },
}

/// Parameters for [`StateStore::commit_state_transaction`].
#[derive(Debug, Clone)]
pub struct StateTxParams {
    pub operations: Vec<StateTxOperation>,
    pub tenant_id: Option<TenantId>,
    pub caller: StateCallerContext,
    pub now: OffsetDateTime,
}

/// Result returned by [`StateStore::commit_state_transaction`].
#[derive(Debug, Clone)]
pub struct StateTxResult {
    pub results: Vec<StoredStateEntry>,
    pub deleted_keys: Vec<String>,
}

/// Materialized shared blackboard entry returned by [`StateStore`].
#[derive(Debug, Clone)]
pub struct StoredStateEntry {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub value: serde_json::Value,
    pub acl: StateAcl,
    pub conflict_policy: ConflictPolicy,
    pub taint_state: TaintState,
    pub offloaded: bool,
    pub payload_ref: Option<PayloadRef>,
    pub expires_at: Option<OffsetDateTime>,
    pub updated_by_task_id: Option<TaskId>,
    pub updated_at: OffsetDateTime,
    pub summary: Option<String>,
    pub tags: Vec<String>,
}

/// Metadata summary returned by [`StateStore::list_shared_state`].
#[derive(Debug, Clone)]
pub struct StoredStateSummary {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub conflict_policy: ConflictPolicy,
    pub offloaded: bool,
    pub expires_at: Option<OffsetDateTime>,
    pub updated_at: OffsetDateTime,
    pub summary: Option<String>,
    pub tags: Vec<String>,
}

/// Parameters for [`StateStore::search_shared_state`].
#[derive(Debug, Clone)]
pub struct SearchSharedStateParams {
    pub tenant_id: TenantId,
    pub query: String,
    pub scope_kind: Option<StateScope>,
    pub scope_id: Option<String>,
    pub tags: Vec<String>,
    pub limit: usize,
    pub include_snippet: bool,
    pub include_expired: bool,
    pub hydrate_top_k: Option<usize>,
    pub max_hydrated_bytes: Option<usize>,
    pub query_embedding: Option<Vec<f32>>,
    pub rrf_k: Option<f64>,
    pub caller: StateCallerContext,
    pub now: OffsetDateTime,
}

/// Single progressive-disclosure search hit returned by [`StateStore::search_shared_state`].
#[derive(Debug, Clone)]
pub struct StoredStateSearchHit {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub summary: String,
    pub tags: Vec<String>,
    pub snippet: Option<String>,
    pub score: f64,
    pub byte_len: usize,
    pub artifact_ref: Option<String>,
    pub taint_state: TaintState,
    pub updated_at: OffsetDateTime,
    pub hydrated_value: Option<serde_json::Value>,
    pub hydrated_truncated: bool,
    pub vector_score: Option<f64>,
    pub match_mode: Option<String>,
}

/// Result returned by [`StateStore::search_shared_state`].
#[derive(Debug, Clone)]
pub struct SearchSharedStateResult {
    pub query: String,
    pub total_hits: usize,
    pub task_taint: Option<TaintState>,
    pub hits: Vec<StoredStateSearchHit>,
}

/// Validates and derives progressive-disclosure + full-text-search columns for a shared-state write.
pub(crate) fn prepare_state_search_fields(
    key: &str,
    value: &serde_json::Value,
    summary: Option<&str>,
    tags: &[String],
) -> Result<(String, Vec<String>, String, String, String), StateError> {
    let validated_summary = orbit_core::validate_state_summary(summary)?;
    let validated_tags = orbit_core::validate_state_tags(tags)?;
    let value_json = serde_json::to_string(value)?;
    let effective_summary = validated_summary.unwrap_or_else(|| {
        orbit_core::derive_auto_summary(&value_json, orbit_core::MAX_STATE_SUMMARY_CHARS)
    });
    let tags_json = serde_json::to_string(&validated_tags)?;
    let tags_text = validated_tags.join(" ");
    let searchable_text = orbit_core::build_state_searchable_text(
        key,
        &effective_summary,
        &validated_tags,
        &value_json,
        orbit_core::MAX_STATE_SEARCHABLE_BYTES,
    );
    Ok((
        effective_summary,
        validated_tags,
        tags_json,
        tags_text,
        searchable_text,
    ))
}

pub(crate) type EncodedEmbeddingCols = (Option<Vec<u8>>, Option<i64>, Option<String>);
pub(crate) type RankedHybridHit = (HybridCandidateRow, f64, Option<f64>, String);

/// Validates and encodes optional dense vector embedding columns for `shared_state`.
pub(crate) fn prepare_embedding_columns(
    embedding: Option<&[f32]>,
    embedding_model: Option<&str>,
) -> Result<EncodedEmbeddingCols, StateError> {
    let Some(vec) = embedding else {
        return Ok((None, None, None));
    };
    if !orbit_core::validate_embedding(vec) {
        return Err(StateError::InvalidState(format!(
            "embedding must have 1..={} finite f32 values",
            orbit_core::MAX_EMBEDDING_DIM
        )));
    }
    let blob = orbit_core::encode_embedding_f32_le(vec);
    let dim = vec.len() as i64;
    let model = embedding_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((Some(blob), Some(dim), model))
}

/// Authorized, ACL-verified candidate row used for lexical or hybrid RRF ranking.
#[derive(Debug, Clone)]
pub(crate) struct HybridCandidateRow {
    pub scope: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub summary: String,
    pub tags: Vec<String>,
    pub snippet: Option<String>,
    pub lexical_score: Option<f64>,
    pub payload_ref: PayloadRef,
    pub byte_len: usize,
    pub artifact_ref: Option<String>,
    pub taint_state: TaintState,
    pub updated_at: OffsetDateTime,
    pub embedding_blob: Option<Vec<u8>>,
}

impl HybridCandidateRow {
    #[must_use]
    pub fn canonical_id(&self) -> String {
        format!("{}:{}:{}", self.scope.as_str(), self.scope_id, self.key)
    }
}

/// Ranks authorized `HybridCandidateRow` entries using either pure lexical ordering
/// (when `query_embedding` is `None`) or Reciprocal Rank Fusion (`k = 60` default)
/// with 1-bit sign binary quantization pre-filtering (`> 256` vector candidates).
pub(crate) fn rank_hybrid_candidates(
    candidates: Vec<HybridCandidateRow>,
    query_embedding: Option<&[f32]>,
    rrf_k: Option<f64>,
    limit: usize,
) -> Result<Vec<RankedHybridHit>, StateError> {
    let Some(qvec) = query_embedding else {
        let mut out: Vec<RankedHybridHit> = candidates
            .into_iter()
            .map(|c| {
                let s = c.lexical_score.unwrap_or(1.0);
                (c, s, None, "lexical".to_string())
            })
            .collect();
        out.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                .then_with(|| a.0.canonical_id().cmp(&b.0.canonical_id()))
        });
        out.truncate(limit);
        return Ok(out);
    };

    if !orbit_core::validate_embedding(qvec) {
        return Err(StateError::InvalidState(format!(
            "query_embedding must have 1..={} finite f32 values",
            orbit_core::MAX_EMBEDDING_DIM
        )));
    }

    let mut by_id: BTreeMap<String, HybridCandidateRow> = BTreeMap::new();
    let mut lex_items: Vec<(String, f64, OffsetDateTime)> = Vec::new();
    let mut vec_raw: Vec<(String, Vec<f32>, OffsetDateTime)> = Vec::new();

    for row in candidates {
        let cid = row.canonical_id();
        if let Some(ls) = row.lexical_score {
            lex_items.push((cid.clone(), ls, row.updated_at));
        }
        if let Some(ref blob) = row.embedding_blob {
            if let Some(emb) = orbit_core::decode_embedding_f32_le(blob) {
                if emb.len() == qvec.len() {
                    vec_raw.push((cid.clone(), emb, row.updated_at));
                }
            }
        }
        by_id.insert(cid, row);
    }

    lex_items.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    let lex_ranks: Vec<(String, usize)> = lex_items
        .iter()
        .enumerate()
        .map(|(i, (cid, _, _))| (cid.clone(), i + 1))
        .collect();

    // 1-bit sign binary quantization pre-filter when > 256 vector candidates.
    if vec_raw.len() > 256 {
        let q_bits = orbit_core::binary_quantize_sign(qvec);
        let mut with_hamming: Vec<(u32, usize)> = vec_raw
            .iter()
            .enumerate()
            .map(|(idx, (_, emb, _))| {
                let b = orbit_core::binary_quantize_sign(emb);
                (orbit_core::hamming_distance(&q_bits, &b), idx)
            })
            .collect();
        with_hamming.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        with_hamming.truncate(256);
        let mut filtered = Vec::with_capacity(256);
        for (_, idx) in with_hamming {
            filtered.push(vec_raw[idx].clone());
        }
        vec_raw = filtered;
    }

    let mut vec_scored: Vec<(String, f64, OffsetDateTime)> = vec_raw
        .into_iter()
        .map(|(cid, emb, ts)| {
            let cos = orbit_core::cosine_similarity(qvec, &emb);
            (cid, cos, ts)
        })
        .collect();
    vec_scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut cos_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut vec_ranks: Vec<(String, usize)> = Vec::with_capacity(vec_scored.len());
    for (i, (cid, cos, _)) in vec_scored.iter().enumerate() {
        cos_map.insert(cid.clone(), *cos);
        vec_ranks.push((cid.clone(), i + 1));
    }

    let k = rrf_k.unwrap_or(orbit_core::DEFAULT_RRF_K);
    let fused = orbit_core::fuse_rrf(&lex_ranks, &vec_ranks, k);

    let lex_set: std::collections::BTreeSet<String> =
        lex_ranks.into_iter().map(|(id, _)| id).collect();
    let mut out = Vec::with_capacity(limit.min(fused.len()));
    for (cid, rrf_score) in fused.into_iter().take(limit) {
        if let Some(row) = by_id.remove(&cid) {
            let cos_opt = cos_map.get(&cid).copied();
            let in_lex = lex_set.contains(&cid);
            let in_vec = cos_opt.is_some();
            let mode = match (in_lex, in_vec) {
                (true, true) => "hybrid_rrf",
                (false, true) => "vector",
                _ => "lexical",
            }
            .to_string();
            out.push((row, rrf_score, cos_opt, mode));
        }
    }
    Ok(out)
}

/// Stored state conflict audit record.
#[derive(Debug, Clone)]
pub struct StoredStateConflict {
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
    pub created_at: OffsetDateTime,
}

/// Parameters for acquiring a TTL resource lease.
#[derive(Debug, Clone)]
pub struct AcquireLeaseParams {
    pub resource_key: String,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub ttl_seconds: u64,
    pub now: OffsetDateTime,
}

/// Parameters for persisting a new execution plan (`CAP-012` Step 4.2).
#[derive(Debug, Clone)]
pub struct SaveExecutionPlanParams {
    pub plan: ExecutionPlan,
    pub planner_config: PlannerConfig,
    pub capability_ceiling: Vec<CapabilityGrant>,
    pub now: OffsetDateTime,
}

/// Parameters for appending an immutable plan revision audit record.
#[derive(Debug, Clone)]
pub struct RecordPlanRevisionParams {
    pub revision_id: Uuid,
    pub plan_id: PlanId,
    pub plan_version: u32,
    pub planner_model_id: String,
    pub status: PlanStatus,
    pub plan: ExecutionPlan,
    pub reason: Option<String>,
    pub now: OffsetDateTime,
}

/// Parameters for updating an execution plan's status/version/tasks after validation, approval, or replanning.
#[derive(Debug, Clone)]
pub struct UpdateExecutionPlanParams {
    pub plan: ExecutionPlan,
    pub now: OffsetDateTime,
}

/// Stored execution plan record.
#[derive(Debug, Clone)]
pub struct StoredExecutionPlan {
    pub plan: ExecutionPlan,
    pub planner_config: PlannerConfig,
    pub capability_ceiling: Vec<CapabilityGrant>,
    pub updated_at: OffsetDateTime,
}

/// Stored append-only plan revision record.
#[derive(Debug, Clone)]
pub struct StoredPlanRevision {
    pub revision_id: Uuid,
    pub plan_id: PlanId,
    pub plan_version: u32,
    pub planner_model_id: String,
    pub status: PlanStatus,
    pub plan: ExecutionPlan,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
}

/// Parameters for renewing an active TTL resource lease.
#[derive(Debug, Clone)]
pub struct RenewLeaseParams {
    pub resource_key: String,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub ttl_seconds: u64,
    pub now: OffsetDateTime,
}

/// Parameters for releasing an active TTL resource lease.
#[derive(Debug, Clone)]
pub struct ReleaseLeaseParams {
    pub resource_key: String,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub now: OffsetDateTime,
}

/// Stored TTL resource lease record.
#[derive(Debug, Clone)]
pub struct StoredLease {
    pub resource_key: String,
    pub workflow_id: WorkflowId,
    pub holder_task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub fencing_token: u64,
    pub acquired_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

/// Parameters for sending a direct typed mailbox message.
#[derive(Debug, Clone)]
pub struct SendMailboxMessageParams {
    pub sender_task_id: TaskId,
    pub sender_epoch: AttemptEpoch,
    pub recipient_mailbox: String,
    pub message_type: String,
    pub schema_version: u32,
    pub payload: serde_json::Value,
    pub payload_schema: Option<serde_json::Value>,
    pub idempotency_key: Option<IdempotencyKey>,
    pub max_deliveries: u32,
    pub ttl_seconds: Option<u64>,
    pub now: OffsetDateTime,
}

/// Parameters for subscribing a mailbox to a pub-sub topic within a workflow.
#[derive(Debug, Clone)]
pub struct SubscribeTopicParams {
    pub workflow_id: Option<WorkflowId>,
    pub task_id: Option<TaskId>,
    pub attempt_epoch: Option<AttemptEpoch>,
    pub topic: String,
    pub mailbox_id: String,
    pub now: OffsetDateTime,
}

/// Parameters for publishing a message to all mailboxes subscribed to a topic in the sender's workflow.
#[derive(Debug, Clone)]
pub struct PublishTopicMessageParams {
    pub sender_task_id: TaskId,
    pub sender_epoch: AttemptEpoch,
    pub topic: String,
    pub message_type: String,
    pub schema_version: u32,
    pub payload: serde_json::Value,
    pub payload_schema: Option<serde_json::Value>,
    pub max_deliveries: u32,
    pub ttl_seconds: Option<u64>,
    pub now: OffsetDateTime,
}

/// Parameters for claiming and receiving pending mailbox messages.
#[derive(Debug, Clone)]
pub struct ReceiveMailboxParams {
    pub reader_task_id: TaskId,
    pub reader_epoch: AttemptEpoch,
    pub workflow_id: Option<WorkflowId>,
    pub mailbox_id: String,
    pub limit: u32,
    pub now: OffsetDateTime,
}

/// Stored topic subscription record.
#[derive(Debug, Clone)]
pub struct StoredTopicSubscription {
    pub workflow_id: WorkflowId,
    pub topic: String,
    pub mailbox_id: String,
    pub created_at: OffsetDateTime,
}

/// Stored mailbox, pub-sub, or DLQ message record with resolved payload.
#[derive(Debug, Clone)]
pub struct StoredMailboxMessage {
    pub message_id: MessageId,
    pub workflow_id: WorkflowId,
    pub sender_task_id: TaskId,
    pub recipient_mailbox: String,
    pub topic: Option<String>,
    pub message_type: String,
    pub schema_version: u32,
    pub payload: serde_json::Value,
    pub taint_state: TaintState,
    pub offloaded: bool,
    pub delivery_attempts: u32,
    pub max_deliveries: u32,
    pub status: MessageStatus,
    pub dlq_reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub expires_at: Option<OffsetDateTime>,
    pub acked_at: Option<OffsetDateTime>,
}

/// Outcome returned by [`StateStore::apply_task_failure_supervision`].
#[derive(Debug, Clone)]
pub struct SupervisionOutcome {
    pub decision: SupervisionDecision,
    pub workflow_id: WorkflowId,
    pub task_final_state: TaskState,
}

/// Stored registered LLM model record.
#[derive(Debug, Clone)]
pub struct StoredModel {
    pub spec: ModelSpec,
    pub updated_at: OffsetDateTime,
}

/// Cached exact-key LLM response record.
#[derive(Debug, Clone)]
pub struct CachedLlmResponse {
    pub cache_key: ContentDigest,
    pub model_id: String,
    pub provider: String,
    pub response_json: serde_json::Value,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub saved_cost_nano_usd: u64,
    pub hit_count: u64,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

/// Parameters for storing an exact-key cached LLM response.
#[derive(Debug, Clone)]
pub struct PutCachedLlmParams {
    pub cache_key: ContentDigest,
    pub model_id: String,
    pub provider: String,
    pub response_json: serde_json::Value,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub saved_cost_nano_usd: u64,
    pub ttl_seconds: u64,
    pub now: OffsetDateTime,
}

/// Parameters for persisting a cross-model context bundle (`CAP-012` Step 4.3).
#[derive(Debug, Clone)]
pub struct SaveContextBundleParams {
    pub bundle: ContextBundle,
}

/// Parameters for recording a verification engine evaluation (`CAP-012` Step 4.3).
#[derive(Debug, Clone)]
pub struct RecordVerificationParams {
    pub verification_id: VerificationId,
    pub workflow_id: WorkflowId,
    pub plan_id: Option<PlanId>,
    pub task_id: Option<TaskId>,
    pub verdict: VerificationVerdict,
    pub policy: VerificationPolicy,
    pub outcomes: Vec<VerificationCheckOutcome>,
    pub remediation_count: u32,
    pub verifier_model_id: Option<String>,
    pub detail: String,
    pub created_at: OffsetDateTime,
}

/// Stored verification record.
#[derive(Debug, Clone)]
pub struct StoredVerification {
    pub verification_id: VerificationId,
    pub workflow_id: WorkflowId,
    pub plan_id: Option<PlanId>,
    pub task_id: Option<TaskId>,
    pub verdict: VerificationVerdict,
    pub policy: VerificationPolicy,
    pub outcomes: Vec<VerificationCheckOutcome>,
    pub remediation_count: u32,
    pub verifier_model_id: Option<String>,
    pub detail: String,
    pub created_at: OffsetDateTime,
}

/// Parameters for creating a hashed API key (never stores the raw secret).
#[derive(Debug, Clone)]
pub struct CreateApiKeyParams {
    pub key_id: Uuid,
    pub tenant_id: TenantId,
    pub name: String,
    pub project_id: Option<String>,
    pub key_prefix: String,
    pub key_suffix: Option<String>,
    pub key_hash_sha256: String,
    pub encrypted_secret_blob: Option<Vec<u8>>,
    pub roles: Vec<Role>,
    pub expires_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

/// Persisted hashed API key metadata.
#[derive(Debug, Clone)]
pub struct StoredApiKey {
    pub key_id: Uuid,
    pub tenant_id: TenantId,
    pub name: String,
    pub project_id: Option<String>,
    pub key_prefix: String,
    pub key_suffix: Option<String>,
    pub key_hash_sha256: String,
    pub encrypted_secret_blob: Option<Vec<u8>>,
    pub roles: Vec<Role>,
    pub expires_at: Option<OffsetDateTime>,
    pub revoked_at: Option<OffsetDateTime>,
    pub last_used_at: Option<OffsetDateTime>,
    pub total_requests: i64,
    pub created_at: OffsetDateTime,
}

/// Parameters for recording a gateway usage & incident metering event.
#[derive(Debug, Clone)]
pub struct RecordGatewayUsageEventParams {
    pub id: String,
    pub tenant_id: TenantId,
    pub project_id: Option<String>,
    pub api_key_id: Option<String>,
    pub provider_key_id: Option<String>,
    pub provider_key_name: Option<String>,
    pub provider: String,
    pub model: String,
    pub status_code: i32,
    pub outcome: String,
    pub failover_attempts: i32,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub tokens_exact: bool,
    pub estimated_provider_cost_nano_usd: i64,
    pub orbit_fee_nano_usd: i64,
    pub saved_nano_usd: i64,
    pub latency_ms: i64,
    pub task_id: Option<String>,
    pub attempt_epoch: Option<i64>,
    pub error_code: Option<String>,
    pub created_at: OffsetDateTime,
}

/// Persisted gateway usage & incident metering event.
#[derive(Debug, Clone)]
pub struct GatewayUsageEventRow {
    pub id: String,
    pub tenant_id: TenantId,
    pub project_id: Option<String>,
    pub api_key_id: Option<String>,
    pub provider_key_id: Option<String>,
    pub provider_key_name: Option<String>,
    pub provider: String,
    pub model: String,
    pub status_code: i32,
    pub outcome: String,
    pub failover_attempts: i32,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub tokens_exact: bool,
    pub estimated_provider_cost_nano_usd: i64,
    pub orbit_fee_nano_usd: i64,
    pub saved_nano_usd: i64,
    pub latency_ms: i64,
    pub task_id: Option<String>,
    pub attempt_epoch: Option<i64>,
    pub error_code: Option<String>,
    pub created_at: OffsetDateTime,
}

/// Persisted LLM provider specification (never stores raw API keys).
#[derive(Debug, Clone)]
pub struct StoredProvider {
    pub spec: ProviderSpec,
    pub tenant_id: TenantId,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct ActiveAgentRunRecord {
    pub task_id: TaskId,
    pub agent_id: AgentId,
    pub worker_id: Option<Uuid>,
    pub attempt_epoch: AttemptEpoch,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub current_step: Option<String>,
    pub state: TaskState,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct WorkflowProgressRecord {
    pub workflow_id: WorkflowId,
    pub status: String,
    pub total_tasks: u64,
    pub completed_tasks: u64,
    pub running_tasks: u64,
    pub paused_tasks: u64,
    pub failed_tasks: u64,
    pub progress_pct: f64,
    pub started_at: OffsetDateTime,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
    pub active_agents: Vec<ActiveAgentRunRecord>,
    pub spent_nano_usd: u64,
    pub saved_nano_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub replayed_calls: u64,
    pub cache_hits: u64,
}

#[derive(Debug, Clone)]
pub struct AnalyticsTotalsData {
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
    pub compactions_triggered: u64,
    pub compaction_tokens_saved: u64,
    pub tool_batches_executed: u64,
    pub tool_batch_items_executed: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SafetyShieldData {
    pub crashes_recovered: u64,
    pub outcome_unknown_paused: u64,
    pub watchdog_loops_stopped: u64,
    pub taint_blocks: u64,
    pub mcp_rugpulls_quarantined: u64,
    pub capability_denials: u64,
    pub provider_failovers: u64,
    pub loops_healed: u64,
    pub steering_interventions: u64,
}

#[derive(Debug, Clone)]
pub struct CreateSteeringDirectiveParams {
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub source: String,
    pub actor: String,
    pub message: String,
    pub persistent: bool,
    pub now: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct SteeringDirectiveRecord {
    pub directive_id: Uuid,
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub source: String,
    pub actor: String,
    pub message: String,
    pub status: String,
    pub persistent: bool,
    pub created_at: OffsetDateTime,
    pub consumed_at: Option<OffsetDateTime>,
    pub consumed_attempt_epoch: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct AnalyticsBucketData {
    pub bucket_start: OffsetDateTime,
    pub spent_nano_usd: u64,
    pub saved_nano_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tasks_completed: u64,
    pub tasks_failed: u64,
}

#[derive(Debug, Clone)]
pub struct ProviderUsageData {
    pub provider: String,
    pub calls: u64,
    pub fallbacks: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub spent_nano_usd: u64,
    pub avg_latency_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ModelUsageData {
    pub model: String,
    pub provider: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub spent_nano_usd: u64,
    pub cache_hits: u64,
    pub replayed_calls: u64,
}

#[derive(Debug, Clone)]
pub struct AnalyticsTimeseriesData {
    pub range: String,
    pub totals: AnalyticsTotalsData,
    pub safety_shield: SafetyShieldData,
    pub buckets: Vec<AnalyticsBucketData>,
    pub by_provider: Vec<ProviderUsageData>,
    pub by_model: Vec<ModelUsageData>,
}

/// Persisted coordinated workspace record (`workspaces` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWorkspace {
    pub workspace_id: WorkspaceId,
    pub tenant_id: TenantId,
    pub project_id: Option<String>,
    pub name: String,
    pub root_path: String,
    pub enforcement_policy: WorkspaceEnforcementPolicy,
    pub created_at: OffsetDateTime,
}

/// Persisted authoritative version metadata for a tracked workspace file (`workspace_files` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWorkspaceFile {
    pub workspace_id: WorkspaceId,
    pub tenant_id: TenantId,
    pub rel_path: String,
    pub file_version: u64,
    pub content_sha256: ContentDigest,
    pub byte_len: u64,
    pub updated_by_task_id: Option<TaskId>,
    pub updated_by_epoch: Option<AttemptEpoch>,
    pub updated_at: OffsetDateTime,
}

/// Persisted optimistic workspace commit ledger row (`workspace_commits` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWorkspaceCommit {
    pub commit_id: Uuid,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub base_tree_sha: Option<String>,
    pub post_tree_sha: Option<String>,
    pub diff_artifact_ref: Option<String>,
    pub sandbox_enforcement_tier: SandboxEnforcementTier,
    pub status: String,
    pub conflict_details: Vec<WorkspaceConflictDetail>,
    pub created_at: OffsetDateTime,
}

/// Parameters for [`StateStore::register_workspace`].
#[derive(Debug, Clone)]
pub struct RegisterWorkspaceParams {
    pub workspace_id: WorkspaceId,
    pub tenant_id: TenantId,
    pub project_id: Option<String>,
    pub name: String,
    pub root_path: String,
    pub enforcement_policy: WorkspaceEnforcementPolicy,
    pub now: OffsetDateTime,
}

/// Parameters for [`StateStore::record_workspace_read`].
#[derive(Debug, Clone)]
pub struct RecordWorkspaceReadParams {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub rel_path: String,
    pub observed_version: u64,
    pub observed_sha256: Option<ContentDigest>,
    pub now: OffsetDateTime,
}

/// Parameters for [`StateStore::commit_workspace_patch_atomic`].
#[derive(Debug, Clone)]
pub struct CommitWorkspacePatchParams {
    pub commit_id: Uuid,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub sandbox_enforcement_tier: SandboxEnforcementTier,
    pub ops: Vec<WorkspacePatchOp>,
    pub base_tree_sha: Option<String>,
    pub post_tree_sha: Option<String>,
    pub diff_artifact_ref: Option<String>,
    pub reservation_ttl_secs: u64,
    pub now: OffsetDateTime,
}

/// Parameters for [`StateStore::apply_workspace_revert_atomic`].
#[derive(Debug, Clone)]
pub struct ApplyWorkspaceRevertParams {
    pub recovery_id: orbit_core::RecoveryId,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub target_task_id: TaskId,
    pub workflow_id: WorkflowId,
    pub recovery_scope: orbit_core::RecoveryScope,
    pub status: orbit_core::RecoveryPlanStatus,
    pub file_actions: Vec<orbit_core::FileRevertAction>,
    pub skipped_conflicts: Vec<orbit_core::FileRevertAction>,
    pub compensated_sagas: Vec<orbit_core::SagaCompensationPlanStep>,
    pub untouched_irreversible: Vec<orbit_core::IrreversibleEffectNotice>,
    pub actor: String,
    pub now: OffsetDateTime,
}

/// Persisted audited recovery execution (`recovery_executions` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRecoveryExecution {
    pub recovery_id: orbit_core::RecoveryId,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub target_task_id: TaskId,
    pub recovery_scope: orbit_core::RecoveryScope,
    pub status: String,
    pub reverted_files: Vec<orbit_core::FileRevertAction>,
    pub skipped_conflicts: Vec<orbit_core::FileRevertAction>,
    pub compensated_sagas: Vec<orbit_core::SagaCompensationPlanStep>,
    pub untouched_irreversible: Vec<orbit_core::IrreversibleEffectNotice>,
    pub actor: String,
    pub created_at: OffsetDateTime,
}

/// Parameters for [`StateStore::save_run_receipt_atomic`].
#[derive(Debug, Clone)]
pub struct SaveRunReceiptParams {
    pub tenant_id: TenantId,
    pub workflow_id: WorkflowId,
    pub execution_mode: ExecutionMode,
    pub envelope: orbit_core::SignedRunReceipt,
    pub payload: orbit_core::RunReceiptPayload,
    pub now: OffsetDateTime,
}

/// Persisted immutable Run Receipt (`run_receipts` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRunReceipt {
    pub receipt_id: orbit_core::ReceiptId,
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub workspace_id: Option<WorkspaceId>,
    pub commit_id: Option<String>,
    pub worker_id: String,
    pub schema_version: String,
    pub signer_kid: String,
    pub signer_trust_tier: orbit_core::SignerTrustTier,
    pub signer_seq: u64,
    pub pre_redaction_payload_sha256: ContentDigest,
    pub redacted: bool,
    pub envelope: orbit_core::SignedRunReceipt,
    pub payload_json: String,
    pub signed_at: OffsetDateTime,
    pub created_at: OffsetDateTime,
}

/// Persisted append-only clean action outcome evidence (`action_outcome_evidence` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredActionOutcomeEvidence {
    pub evidence_id: Uuid,
    pub tenant_id: TenantId,
    pub receipt_id: orbit_core::ReceiptId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub action_class: String,
    pub reversibility_class: orbit_core::EffectReversibilityClass,
    pub verification_status: String,
    pub conflict_status: String,
    pub human_override: Option<String>,
    pub recorded_at: OffsetDateTime,
}

/// Result of [`StateStore::commit_workspace_patch_atomic`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitWorkspacePatchOutcome {
    Applied {
        commit: StoredWorkspaceCommit,
        updated_files: Vec<StoredWorkspaceFile>,
    },
    Conflicted {
        commit: StoredWorkspaceCommit,
        conflicts: Vec<WorkspaceConflictDetail>,
        current_files: Vec<StoredWorkspaceFile>,
        granted_reservation_keys: Vec<String>,
        reservation_expires_at: Option<OffsetDateTime>,
    },
}

/// Configuration for [`run_gc_pass`].
#[derive(Debug, Clone)]
pub struct GcConfig {
    pub event_retention_days: u64,
    pub artifact_gc_enabled: bool,
    pub min_artifact_age_secs: u64,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            event_retention_days: 0,
            artifact_gc_enabled: true,
            min_artifact_age_secs: 3600,
        }
    }
}

/// Summary report returned by [`run_gc_pass`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GcReport {
    pub expired_state_deleted: u64,
    pub expired_cache_deleted: u64,
    pub old_events_deleted: u64,
    pub artifacts_deleted: u64,
    pub wal_checkpointed: bool,
}

/// Runs one safe garbage-collection & retention pass across state, cache, optional old events,
/// and unreferenced artifacts older than `cfg.min_artifact_age_secs`.
pub async fn run_gc_pass(
    store: &dyn StateStore,
    artifacts: &dyn ArtifactStore,
    cfg: &GcConfig,
    now: OffsetDateTime,
) -> Result<GcReport, StateError> {
    let expired_state_deleted = store.purge_expired_shared_state(now).await?;
    let expired_cache_deleted = store.purge_expired_llm_cache(now).await?;
    let _expired_gateway_runs_deleted = store.purge_expired_gateway_runs(now).await?;
    let old_events_deleted = if cfg.event_retention_days > 0 {
        let cutoff = now - time::Duration::days(cfg.event_retention_days as i64);
        store.purge_events_older_than(cutoff).await?
    } else {
        0
    };

    let mut artifacts_deleted = 0u64;
    if cfg.artifact_gc_enabled {
        let referenced = store.list_referenced_artifact_digests().await?;
        let min_age = time::Duration::seconds(cfg.min_artifact_age_secs as i64);
        let age_cutoff = now - min_age;
        let all_meta = artifacts.list_artifact_metadata().await?;
        for meta in all_meta {
            if referenced.contains(meta.digest.as_str()) {
                continue;
            }
            if meta.modified_at <= age_cutoff && artifacts.delete_artifact(&meta.digest).await? {
                artifacts_deleted = artifacts_deleted.saturating_add(1);
            }
        }
    }

    let wal_checkpointed = store.wal_checkpoint_passive_if_sqlite().await?;

    Ok(GcReport {
        expired_state_deleted,
        expired_cache_deleted,
        old_events_deleted,
        artifacts_deleted,
        wal_checkpointed,
    })
}

pub(crate) fn extract_sha256_digests_into(text: &str, out: &mut std::collections::HashSet<String>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 64 <= bytes.len() {
        let is_hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if is_hex(bytes[i]) {
            let mut j = i;
            while j < bytes.len() && is_hex(bytes[j]) {
                j += 1;
            }
            if j - i == 64 {
                out.insert(text[i..j].to_string());
            }
            i = j;
        } else {
            i += 1;
        }
    }
}

/// Parameters for atomically registering a compiled, content-addressed Worker Card (`F2.1`).
#[derive(Debug, Clone)]
pub struct RegisterWorkerCardParams {
    pub card_id: orbit_core::WorkerCardId,
    pub tenant_id: TenantId,
    pub manifest: orbit_core::WorkerCardManifest,
    pub compiled_policy: orbit_core::CompiledWorkerPolicy,
    pub created_by: String,
    pub now: OffsetDateTime,
}

/// Persisted compiled Worker Card version (`F2.1`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredWorkerCard {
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
    pub compiled_policy: orbit_core::CompiledWorkerPolicy,
    pub trust_states: BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>,
    pub created_by: String,
    pub created_at: OffsetDateTime,
    pub revoked_at: Option<OffsetDateTime>,
    pub revocation_reason: Option<String>,
}

/// Parameters for persisting an evidence-only Plane 2 verifier attestation (`F2.2`).
#[derive(Debug, Clone)]
pub struct RecordVerifierAttestationParams {
    pub attestation: orbit_core::VerifierAttestation,
    pub evidence_summary: serde_json::Value,
    pub created_by: String,
}

/// Persisted Plane 2 verifier attestation (`F2.2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredVerifierAttestation {
    pub attestation: orbit_core::VerifierAttestation,
    pub evidence_summary: serde_json::Value,
    pub created_by: String,
}

/// Parameters for issuing a one-shot Gatekeeper capability release token (`F2.2`).
#[derive(Debug, Clone)]
pub struct IssueGatekeeperTokenParams {
    pub release_token_id: orbit_core::ReleaseTokenId,
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub card_digest: ContentDigest,
    pub tool_id: String,
    pub action_class: String,
    pub target_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub token_hmac_sha256: String,
    pub approved_via: String,
    pub approved_by: Option<String>,
    pub receipt_id: Option<orbit_core::ReceiptId>,
    pub attestation_id: Option<orbit_core::AttestationId>,
    pub issued_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

/// Parameters for atomically consuming a one-shot Gatekeeper release token (`F2.2`).
#[derive(Debug, Clone)]
pub struct ConsumeGatekeeperTokenParams {
    pub tenant_id: TenantId,
    pub token_hmac_sha256: String,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub card_digest: ContentDigest,
    pub tool_id: String,
    pub target_digest: ContentDigest,
    pub effect_id: Option<EffectId>,
    pub now: OffsetDateTime,
}

/// Audit metadata for a Gatekeeper release token (never includes raw token secret).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredGatekeeperToken {
    pub release_token_id: orbit_core::ReleaseTokenId,
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub card_digest: ContentDigest,
    pub tool_id: String,
    pub action_class: String,
    pub target_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub approved_via: String,
    pub approved_by: Option<String>,
    pub receipt_id: Option<orbit_core::ReceiptId>,
    pub attestation_id: Option<orbit_core::AttestationId>,
    pub issued_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub consumed_at: Option<OffsetDateTime>,
    pub consumed_by_effect_id: Option<EffectId>,
}

/// Parameters for creating a human-gated trust promotion request (`F2.3`).
#[derive(Debug, Clone)]
pub struct CreateTrustPromotionParams {
    pub request_id: orbit_core::PromotionRequestId,
    pub tenant_id: TenantId,
    pub card_id: orbit_core::WorkerCardId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub stage: String,
    pub eligibility_snapshot: serde_json::Value,
    pub requested_by: String,
    pub now: OffsetDateTime,
}

/// Persisted trust promotion request (`F2.3`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredTrustPromotionRequest {
    pub request_id: orbit_core::PromotionRequestId,
    pub tenant_id: TenantId,
    pub card_id: orbit_core::WorkerCardId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub stage: String,
    pub eligibility_snapshot: serde_json::Value,
    pub status: String,
    pub requested_by: String,
    pub reviewed_by: Option<String>,
    pub review_note: Option<String>,
    pub created_at: OffsetDateTime,
    pub reviewed_at: Option<OffsetDateTime>,
}

/// Parameters for auto-demoting/quarantining a Worker Card digest and resetting its evidence window (`F2.3`).
#[derive(Debug, Clone)]
pub struct ApplyTrustDemotionParams {
    pub tenant_id: TenantId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub trigger_kind: String,
    pub actor: String,
    pub reason: String,
    pub now: OffsetDateTime,
}

/// Append-only trust-tier change audit row (`F2.3`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredTrustTierAudit {
    pub audit_id: Uuid,
    pub tenant_id: TenantId,
    pub card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub from_tier: orbit_core::TrustTier,
    pub to_tier: orbit_core::TrustTier,
    pub trigger_kind: String,
    pub actor: String,
    pub reason: String,
    pub evidence_window_reset_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

/// Parameters for creating a policy-guarded Worker Card schedule (`F2.3`).
#[derive(Debug, Clone)]
pub struct CreateCardScheduleParams {
    pub schedule_id: orbit_core::ScheduleId,
    pub tenant_id: TenantId,
    pub card_id: orbit_core::WorkerCardId,
    pub pinned_card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub interval_seconds: u64,
    pub input_json: serde_json::Value,
    pub audit_probe_bps: u32,
    pub created_by: String,
    pub now: OffsetDateTime,
}

/// Persisted policy-guarded Worker Card schedule (`F2.3`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredWorkerCardSchedule {
    pub schedule_id: orbit_core::ScheduleId,
    pub tenant_id: TenantId,
    pub card_id: orbit_core::WorkerCardId,
    pub pinned_card_digest: ContentDigest,
    pub action_risk_class: orbit_core::ActionRiskClass,
    pub interval_seconds: u64,
    pub input_json: serde_json::Value,
    pub enabled: bool,
    pub audit_probe_bps: u32,
    pub run_seq: u64,
    pub last_run_at: Option<OffsetDateTime>,
    pub next_run_at: OffsetDateTime,
    pub created_by: String,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Default)]
pub struct SupportTicketFilter {
    pub status: Option<String>,
    pub category: Option<String>,
    pub severity: Option<String>,
    pub tenant_id: Option<String>,
    pub search: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct UpdateSupportTicketParams {
    pub status: Option<String>,
    pub severity: Option<String>,
    pub admin_notes: Option<String>,
    pub resolution_note: Option<String>,
    pub resolved_by: Option<String>,
    pub now: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct RecordErrorOccurrenceParams {
    pub sample_id: String,
    pub fingerprint: String,
    pub source: String,
    pub error_code: String,
    pub http_status: Option<i32>,
    pub route: Option<String>,
    pub title: String,
    pub message: String,
    pub redacted_stack: Option<String>,
    pub tenant_id: Option<String>,
    pub request_id: Option<String>,
    pub task_id: Option<String>,
    pub context_json: serde_json::Value,
    pub occurred_at: OffsetDateTime,
}

#[derive(Debug, Clone, Default)]
pub struct ErrorGroupFilter {
    pub status: Option<String>,
    pub source: Option<String>,
    pub tenant_id: Option<String>,
    pub search: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RateLimitEventFilter {
    pub tenant_id: Option<String>,
    pub limit_kind: Option<String>,
    pub client_ip: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Default)]
pub struct AdminAnomaliesSnapshot {
    pub top_spending_tenants: Vec<(String, i64)>,
    pub top_erroring_tenants: Vec<(String, i64)>,
    pub top_rate_limited_tenants: Vec<(String, i64)>,
    pub stuck_tasks_count: u64,
    pub conflicted_tasks_count: u64,
    pub quarantined_tasks_count: u64,
    pub open_regression_errors_count: u64,
    pub open_support_tickets_count: u64,
}
