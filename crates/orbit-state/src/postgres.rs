//! Production PostgreSQL `StateStore` (`ORBIT Cloud`) with row-level locking
//! (`SELECT ... FOR UPDATE` / `SKIP LOCKED`), atomic fencing, CAS transactions,
//! and `LISTEN / NOTIFY` low-latency scheduler wakeups.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    authorize_state_read_any, authorize_state_write_any, can_acquire_lease,
    check_mailbox_rate_limit, evaluate_barrier, evaluate_dag_readiness, evaluate_state_write,
    evaluate_supervision, exclusive_state_lease_key, validate_dag, validate_lease_owner,
    validate_mailbox_or_topic_name, validate_payload_against_schema, validate_registration,
    validate_state_key_and_namespace, validate_task_admission, verify_idempotent_lookup, AgentId,
    AgentSpec, AttemptEpoch, BarrierDecision, BarrierId, BarrierSpec, BarrierStatus,
    BarrierTimeoutPolicy, BudgetDelta, BudgetLimits, CapabilityGrant, CapabilitySet,
    CheckpointKind, CheckpointRecord, ConflictPolicy, ContentDigest, ContextBundle,
    ContextBundleId, CoreError, DagFailurePolicy, DagNodeSnapshot, EffectId, EffectRecord,
    EffectResolutionSource, EffectStatus, EffectTransition, EventKind, EventRecord, EventSeq,
    ExecutionMode, ExecutionPlan, GrantId, IdempotencyKey, LeaseRecord, MessageId, MessageStatus,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, NanoUsd, PayloadRef, PlanId,
    PlannerConfig, PriorityCounts, ReservationId, StateAcl, StateConflictDecision, StateScope,
    StateWriteEvaluationInput, StepKey, SupervisionDecision, SupervisionPolicy, TaintState, TaskId,
    TaskRecord, TaskState, TaskTransitionTrigger, ToolId, ToolKind, ToolReplayPolicy,
    ToolSideEffectClass, ToolSpec, ToolTrustLevel, VerificationId, WorkflowId,
};
use serde_json::json;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgListener, PgPoolOptions, PgRow};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use crate::config::PostgresConfig;
use crate::error::StateError;
use crate::store::{
    AcquireLeaseParams, CachedLlmResponse, CreateBarrierParams, CreateReplayTaskParams, DagEdge,
    DeleteStateParams, MetricsSnapshot, ModelMetrics, PublishTopicMessageParams,
    PutCachedLlmParams, ReadStateParams, ReceiveMailboxParams, RecordEventParams,
    RecordPlanRevisionParams, RecordVerificationParams, ReleaseLeaseParams, RenewLeaseParams,
    SaveContextBundleParams, SaveExecutionPlanParams, SendMailboxMessageParams,
    SettleLlmCallParams, SpawnChildParams, StartupReconciliationReport, StateCallerContext,
    StateStore, StateTxOperation, StateTxParams, StateTxResult, StorageHealth, StoredBarrier,
    StoredExecutionPlan, StoredLease, StoredMailboxMessage, StoredModel, StoredPlanRevision,
    StoredStateConflict, StoredStateEntry, StoredStateSummary, StoredTask, StoredTopicSubscription,
    StoredVerification, StoredWorker, SubmitDagParams, SubmitDagResult, SubmitTaskParams,
    SubscribeTopicParams, SupervisionOutcome, SyncReconcileReport, ToolMetrics,
    UpdateExecutionPlanParams, UsageRecordParams, WorkflowSummaryData, WriteStateParams,
};

/// Embedded PostgreSQL schema migrations (`crates/orbit-state/migrations_pg`).
pub static MIGRATOR_PG: Migrator = sqlx::migrate!("./migrations_pg");

/// PostgreSQL `LISTEN/NOTIFY` channel name used for low-latency scheduler wakeups.
pub const ORBIT_WAKEUP_CHANNEL: &str = "orbit_wakeup";

/// Thin async wrapper around `sqlx::postgres::PgListener` for wakeup hints.
pub struct PgWakeupStream {
    listener: PgListener,
}

impl PgWakeupStream {
    /// Awaits the next JSON wakeup hint published on `orbit_wakeup`.
    pub async fn next_notification(&mut self) -> Result<String, StateError> {
        let notif = self.listener.recv().await?;
        Ok(notif.payload().to_string())
    }
}

/// Production PostgreSQL implementation of [`StateStore`].
#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
    config: Arc<PostgresConfig>,
}

impl PostgresStore {
    /// Connects to PostgreSQL using [`PostgresConfig`], applying PgBouncer settings and
    /// embedded migrations when `config.run_migrations` is enabled.
    pub async fn connect(config: PostgresConfig) -> Result<Self, StateError> {
        let opts = config.connect_options()?;
        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .min_connections(config.min_connections)
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
            .idle_timeout(Duration::from_secs(config.idle_timeout_secs))
            .connect_with(opts)
            .await?;

        if config.run_migrations {
            MIGRATOR_PG.run(&pool).await?;
        }

        Ok(Self {
            pool,
            config: Arc::new(config),
        })
    }

    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Subscribes to low-latency `LISTEN orbit_wakeup` notifications.
    pub async fn subscribe_wakeups(&self) -> Result<PgWakeupStream, StateError> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(ORBIT_WAKEUP_CHANNEL).await?;
        Ok(PgWakeupStream { listener })
    }

    /// Sends a lightweight wakeup hint via `pg_notify('orbit_wakeup', $1)`.
    pub async fn notify_wakeup(&self, kind: &str, workflow_id: Option<WorkflowId>) {
        let payload = json!({
            "kind": kind,
            "workflow_id": workflow_id.map(|w| w.as_uuid().to_string()),
        })
        .to_string();
        let _ = sqlx::query("SELECT pg_notify($1, $2)")
            .bind(ORBIT_WAKEUP_CHANNEL)
            .bind(payload)
            .execute(&self.pool)
            .await;
    }

    async fn notify_wakeup_tx(
        tx: &mut Transaction<'_, Postgres>,
        kind: &str,
        workflow_id: Option<WorkflowId>,
    ) {
        let payload = json!({
            "kind": kind,
            "workflow_id": workflow_id.map(|w| w.as_uuid().to_string()),
        })
        .to_string();
        let _ = sqlx::query("SELECT pg_notify($1, $2)")
            .bind(ORBIT_WAKEUP_CHANNEL)
            .bind(payload)
            .execute(&mut **tx)
            .await;
    }

    /// Probes PostgreSQL connectivity, server version, and pool health.
    pub async fn check_health(&self, artifact_store_ok: bool) -> StorageHealth {
        let ping_ok = sqlx::query("SELECT 1").execute(&self.pool).await.is_ok();
        let server_version = sqlx::query("SHOW server_version")
            .fetch_one(&self.pool)
            .await
            .ok()
            .and_then(|r| r.try_get::<String, _>(0).ok());
        let ok = ping_ok && artifact_store_ok;
        let idle = self.pool.num_idle();
        let size = self.pool.size();
        StorageHealth {
            status: if ok { "ok" } else { "degraded" }.to_string(),
            sqlite_version: server_version
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            journal_mode: "mvcc".to_string(),
            reader_pool_ok: ping_ok,
            writer_pool_ok: ping_ok,
            integrity_ok: ping_ok,
            artifact_store_ok,
            synchronous_mode: Some("postgres".to_string()),
            detail: Some(format!("pool_size={size}, pool_idle={idle}")),
            backend: Some("postgres".to_string()),
            server_version,
            artifact_backend: None,
        }
    }

    /// Atomically claims the next eligible queued task using `FOR UPDATE SKIP LOCKED`
    /// so multiple `orbitd` dispatchers never double-claim the same task.
    pub async fn claim_next_queued_task(
        &self,
        worker_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<Option<StoredTask>, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT * FROM tasks WHERE status = 'queued' \
             ORDER BY CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'normal' THEN 2 ELSE 3 END ASC, \
                      created_at ASC \
             LIMIT 16 \
             FOR UPDATE SKIP LOCKED",
        )
        .fetch_all(&mut *tx)
        .await?;

        let worker_set: HashSet<&str> = worker_tags.iter().map(String::as_str).collect();
        let mut chosen = None;
        for row in rows {
            let stored = row_to_stored_task(&row)?;
            if stored
                .required_tags
                .iter()
                .all(|tag| worker_set.contains(tag.as_str()))
            {
                chosen = Some(stored);
                break;
            }
        }

        let Some(mut task) = chosen else {
            tx.rollback().await?;
            return Ok(None);
        };

        let next_epoch = task.record.attempt_epoch.as_u64() + 1;
        let updated = sqlx::query(
            "UPDATE tasks SET status = 'running', attempt_epoch = $1, started_at = $2, updated_at = $2 \
             WHERE task_id = $3 AND status = 'queued' \
             RETURNING task_id",
        )
        .bind(next_epoch as i64)
        .bind(&now_str)
        .bind(task.record.id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
        if updated.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task.record.id),
                attempt_epoch: Some(AttemptEpoch::new(next_epoch)),
                execution_mode: task.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: json!({
                    "from": "queued",
                    "to": "running",
                    "claimed_by": "skip_locked_dispatcher",
                }),
            },
        )
        .await?;
        tx.commit().await?;

        task.record.state = TaskState::Running;
        task.record.attempt_epoch = AttemptEpoch::new(next_epoch);
        task.record.updated_at = now;
        Ok(Some(task))
    }

    /// Atomic zero-overshoot budget pre-reservation (`INV-04`) locking `workflows` then
    /// `tasks` in canonical order using `SELECT ... FOR UPDATE`.
    pub async fn reserve_budget_atomic(
        &self,
        workflow_id: WorkflowId,
        task_id: TaskId,
        reservation_id: ReservationId,
        estimated: &BudgetDelta,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.pool.begin().await?;

        let wf_row = sqlx::query(
            "SELECT budget_limits_json, budget_usage_json FROM workflows \
             WHERE workflow_id = $1 FOR UPDATE",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("workflow '{workflow_id}' not found")))?;

        let task_row = sqlx::query(
            "SELECT budget_limits_json, budget_usage_json FROM tasks \
             WHERE task_id = $1 FOR UPDATE",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task '{task_id}' not found")))?;

        let wf_limits: BudgetLimits =
            serde_json::from_str(&wf_row.try_get::<String, _>("budget_limits_json")?)?;
        let wf_usage: BudgetDelta =
            serde_json::from_str(&wf_row.try_get::<String, _>("budget_usage_json")?)?;
        let task_limits: BudgetLimits =
            serde_json::from_str(&task_row.try_get::<String, _>("budget_limits_json")?)?;
        let task_usage: BudgetDelta =
            serde_json::from_str(&task_row.try_get::<String, _>("budget_usage_json")?)?;

        let active_rows = sqlx::query(
            "SELECT task_id, estimated_json FROM budget_reservations WHERE workflow_id = $1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;

        let mut wf_reserved = 0u64;
        let mut task_reserved = 0u64;
        let task_id_str = task_id.as_uuid().to_string();
        for r in active_rows {
            let tid: String = r.try_get("task_id")?;
            let est: BudgetDelta =
                serde_json::from_str(&r.try_get::<String, _>("estimated_json")?)?;
            wf_reserved = wf_reserved.saturating_add(est.cost_nano_usd.as_u64());
            if tid == task_id_str {
                task_reserved = task_reserved.saturating_add(est.cost_nano_usd.as_u64());
            }
        }

        let est_cost = estimated.cost_nano_usd.as_u64();
        if let Some(cap) = task_limits.cost_nano_usd {
            let avail = cap.as_u64().saturating_sub(
                task_usage
                    .cost_nano_usd
                    .as_u64()
                    .saturating_add(task_reserved),
            );
            if est_cost > avail {
                tx.rollback().await?;
                return Err(StateError::Core(CoreError::BudgetExceeded {
                    scope: orbit_core::BudgetScope::Task,
                    dimension: orbit_core::BudgetDimension::CostNanoUsd,
                    requested: est_cost,
                    available: avail,
                }));
            }
        }
        if let Some(cap) = wf_limits.cost_nano_usd {
            let avail = cap
                .as_u64()
                .saturating_sub(wf_usage.cost_nano_usd.as_u64().saturating_add(wf_reserved));
            if est_cost > avail {
                tx.rollback().await?;
                return Err(StateError::Core(CoreError::BudgetExceeded {
                    scope: orbit_core::BudgetScope::Workflow,
                    dimension: orbit_core::BudgetDimension::CostNanoUsd,
                    requested: est_cost,
                    available: avail,
                }));
            }
        }

        let est_json = serde_json::to_string(estimated)?;
        sqlx::query(
            "INSERT INTO budget_reservations (reservation_id, workflow_id, task_id, estimated_json, created_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(reservation_id.as_uuid().to_string())
        .bind(workflow_id.as_uuid().to_string())
        .bind(task_id_str)
        .bind(est_json)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub async fn release_budget_reservation(
        &self,
        reservation_id: ReservationId,
    ) -> Result<(), StateError> {
        sqlx::query("DELETE FROM budget_reservations WHERE reservation_id = $1")
            .bind(reservation_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn format_ts(ts: OffsetDateTime) -> Result<String, StateError> {
    ts.format(&Rfc3339)
        .map_err(|e| StateError::Timestamp(format!("timestamp format failed: {e}")))
}

fn parse_ts(s: &str) -> Result<OffsetDateTime, StateError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map_err(|e| StateError::Timestamp(format!("invalid RFC3339 timestamp '{s}': {e}")))
}

fn parse_uuid_str(s: &str) -> Result<Uuid, StateError> {
    Uuid::from_str(s).map_err(|e| StateError::InvalidState(format!("invalid UUID '{s}': {e}")))
}

fn state_to_str(state: TaskState) -> &'static str {
    match state {
        TaskState::Created => "created",
        TaskState::Queued => "queued",
        TaskState::Running => "running",
        TaskState::WaitingSync => "waiting_sync",
        TaskState::Paused => "paused",
        TaskState::Recovering => "recovering",
        TaskState::Completed => "completed",
        TaskState::Failed => "failed",
        TaskState::Cancelled => "cancelled",
    }
}

fn str_to_state(s: &str) -> Result<TaskState, StateError> {
    match s {
        "created" => Ok(TaskState::Created),
        "queued" => Ok(TaskState::Queued),
        "running" => Ok(TaskState::Running),
        "waiting_sync" => Ok(TaskState::WaitingSync),
        "paused" => Ok(TaskState::Paused),
        "recovering" => Ok(TaskState::Recovering),
        "completed" => Ok(TaskState::Completed),
        "failed" => Ok(TaskState::Failed),
        "cancelled" => Ok(TaskState::Cancelled),
        other => Err(StateError::InvalidState(format!(
            "unknown task state '{other}'"
        ))),
    }
}

fn scope_to_str(scope: StateScope) -> &'static str {
    match scope {
        StateScope::PrivateAgent => "private_agent",
        StateScope::Task => "task",
        StateScope::Workflow => "workflow",
        StateScope::SharedProject => "shared_project",
    }
}

fn str_to_scope(s: &str) -> Result<StateScope, StateError> {
    match s {
        "private_agent" => Ok(StateScope::PrivateAgent),
        "task" => Ok(StateScope::Task),
        "workflow" => Ok(StateScope::Workflow),
        "shared_project" => Ok(StateScope::SharedProject),
        other => Err(StateError::InvalidState(format!(
            "unknown state scope '{other}'"
        ))),
    }
}

fn str_to_message_status(s: &str) -> Result<MessageStatus, StateError> {
    match s {
        "pending" => Ok(MessageStatus::Pending),
        "delivered" => Ok(MessageStatus::Delivered),
        "acked" => Ok(MessageStatus::Acked),
        "dead_lettered" => Ok(MessageStatus::DeadLettered),
        "expired" => Ok(MessageStatus::Expired),
        other => Err(StateError::InvalidState(format!(
            "unknown message status '{other}'"
        ))),
    }
}

fn effect_status_to_str(s: EffectStatus) -> &'static str {
    match s {
        EffectStatus::Pending => "pending",
        EffectStatus::InFlight => "in_flight",
        EffectStatus::Succeeded => "succeeded",
        EffectStatus::FailedSafe => "failed_safe",
        EffectStatus::OutcomeUnknown => "outcome_unknown",
    }
}

fn str_to_effect_status(s: &str) -> Result<EffectStatus, StateError> {
    match s {
        "pending" => Ok(EffectStatus::Pending),
        "in_flight" => Ok(EffectStatus::InFlight),
        "succeeded" => Ok(EffectStatus::Succeeded),
        "failed_safe" => Ok(EffectStatus::FailedSafe),
        "outcome_unknown" => Ok(EffectStatus::OutcomeUnknown),
        other => Err(StateError::InvalidState(format!(
            "unknown effect status '{other}'"
        ))),
    }
}

fn execution_mode_to_str(m: ExecutionMode) -> &'static str {
    match m {
        ExecutionMode::Live => "live",
        ExecutionMode::RecordedReplay => "recorded_replay",
        ExecutionMode::HybridFork => "hybrid_fork",
    }
}

fn str_to_execution_mode(s: &str) -> ExecutionMode {
    match s {
        "recorded_replay" => ExecutionMode::RecordedReplay,
        "hybrid_fork" => ExecutionMode::HybridFork,
        _ => ExecutionMode::Live,
    }
}

fn agent_status_to_str(s: orbit_core::AgentStatus) -> &'static str {
    match s {
        orbit_core::AgentStatus::Active => "active",
        orbit_core::AgentStatus::Paused => "paused",
        orbit_core::AgentStatus::Deprecated => "deprecated",
        orbit_core::AgentStatus::Deregistered => "deregistered",
    }
}

fn str_to_agent_status(s: &str) -> Result<orbit_core::AgentStatus, StateError> {
    match s {
        "active" => Ok(orbit_core::AgentStatus::Active),
        "paused" => Ok(orbit_core::AgentStatus::Paused),
        "deprecated" => Ok(orbit_core::AgentStatus::Deprecated),
        "deregistered" => Ok(orbit_core::AgentStatus::Deregistered),
        other => Err(StateError::InvalidState(format!(
            "unknown agent status '{other}'"
        ))),
    }
}

fn dag_failure_to_str(p: DagFailurePolicy) -> &'static str {
    match p {
        DagFailurePolicy::FailFast => "fail_fast",
        DagFailurePolicy::CancelDownstream => "cancel_downstream",
        DagFailurePolicy::ContinueWithError => "continue_with_error",
    }
}

fn str_to_dag_failure(s: &str) -> DagFailurePolicy {
    match s {
        "cancel_downstream" => DagFailurePolicy::CancelDownstream,
        "continue_with_error" => DagFailurePolicy::ContinueWithError,
        _ => DagFailurePolicy::FailFast,
    }
}

fn str_to_barrier_status(s: &str) -> BarrierStatus {
    match s {
        "satisfied" => BarrierStatus::Satisfied,
        "failed" => BarrierStatus::Failed,
        "timed_out" => BarrierStatus::TimedOut,
        _ => BarrierStatus::Waiting,
    }
}

fn barrier_timeout_to_str(p: BarrierTimeoutPolicy) -> &'static str {
    match p {
        BarrierTimeoutPolicy::Fail => "fail",
        BarrierTimeoutPolicy::ProceedWithCompleted => "proceed_with_completed",
    }
}

fn str_to_barrier_timeout(s: &str) -> BarrierTimeoutPolicy {
    match s {
        "proceed_with_completed" => BarrierTimeoutPolicy::ProceedWithCompleted,
        _ => BarrierTimeoutPolicy::Fail,
    }
}

fn plan_status_to_str(s: orbit_core::PlanStatus) -> &'static str {
    match s {
        orbit_core::PlanStatus::Draft => "draft",
        orbit_core::PlanStatus::Validated => "validated",
        orbit_core::PlanStatus::Rejected => "rejected",
        orbit_core::PlanStatus::PausedForApproval => "paused_for_approval",
        orbit_core::PlanStatus::Executing => "executing",
        orbit_core::PlanStatus::Replanning => "replanning",
        orbit_core::PlanStatus::Completed => "completed",
        orbit_core::PlanStatus::Failed => "failed",
    }
}

fn tool_kind_to_str(k: ToolKind) -> &'static str {
    match k {
        ToolKind::Mcp => "mcp",
        ToolKind::Http => "http",
        ToolKind::Filesystem => "filesystem",
        ToolKind::Wasm => "wasm",
    }
}

fn str_to_tool_kind(s: &str) -> Result<ToolKind, StateError> {
    match s {
        "mcp" => Ok(ToolKind::Mcp),
        "http" => Ok(ToolKind::Http),
        "filesystem" => Ok(ToolKind::Filesystem),
        "wasm" => Ok(ToolKind::Wasm),
        other => Err(StateError::InvalidState(format!(
            "unknown tool kind '{other}'"
        ))),
    }
}

fn trust_to_str(t: ToolTrustLevel) -> &'static str {
    match t {
        ToolTrustLevel::Trusted => "trusted",
        ToolTrustLevel::ConfidentialInternal => "confidential_internal",
        ToolTrustLevel::UntrustedExternal => "untrusted_external",
    }
}

fn str_to_trust(s: &str) -> Result<ToolTrustLevel, StateError> {
    match s {
        "trusted" => Ok(ToolTrustLevel::Trusted),
        "confidential_internal" => Ok(ToolTrustLevel::ConfidentialInternal),
        "untrusted_external" => Ok(ToolTrustLevel::UntrustedExternal),
        other => Err(StateError::InvalidState(format!(
            "unknown trust level '{other}'"
        ))),
    }
}

fn side_effect_to_str(c: ToolSideEffectClass) -> &'static str {
    match c {
        ToolSideEffectClass::ReadOnly => "read_only",
        ToolSideEffectClass::Mutating => "mutating",
    }
}

fn str_to_side_effect(s: &str) -> Result<ToolSideEffectClass, StateError> {
    match s {
        "read_only" => Ok(ToolSideEffectClass::ReadOnly),
        "mutating" => Ok(ToolSideEffectClass::Mutating),
        other => Err(StateError::InvalidState(format!(
            "unknown side effect class '{other}'"
        ))),
    }
}

fn replay_policy_to_str(p: ToolReplayPolicy) -> &'static str {
    match p {
        ToolReplayPolicy::Replay => "replay",
        ToolReplayPolicy::Block => "block",
        ToolReplayPolicy::Live => "live",
    }
}

fn str_to_replay_policy(s: &str) -> Result<ToolReplayPolicy, StateError> {
    match s {
        "replay" => Ok(ToolReplayPolicy::Replay),
        "block" => Ok(ToolReplayPolicy::Block),
        "live" => Ok(ToolReplayPolicy::Live),
        other => Err(StateError::InvalidState(format!(
            "unknown replay policy '{other}'"
        ))),
    }
}

fn conflict_policy_to_str(p: ConflictPolicy) -> &'static str {
    match p {
        ConflictPolicy::RejectStale => "reject_stale",
        ConflictPolicy::SerializeQueue => "serialize_queue",
        ConflictPolicy::ExclusiveLock => "exclusive_lock",
        ConflictPolicy::StructuredMerge => "structured_merge",
        ConflictPolicy::Escalate => "escalate",
    }
}

fn str_to_conflict_policy(s: &str) -> ConflictPolicy {
    match s {
        "serialize_queue" => ConflictPolicy::SerializeQueue,
        "exclusive_lock" => ConflictPolicy::ExclusiveLock,
        "structured_merge" => ConflictPolicy::StructuredMerge,
        "escalate" => ConflictPolicy::Escalate,
        _ => ConflictPolicy::RejectStale,
    }
}

fn model_tier_to_str(t: ModelCostTier) -> &'static str {
    match t {
        ModelCostTier::Economy => "economy",
        ModelCostTier::Standard => "standard",
        ModelCostTier::Premium => "premium",
    }
}

fn str_to_model_tier(s: &str) -> Result<ModelCostTier, StateError> {
    match s {
        "economy" => Ok(ModelCostTier::Economy),
        "standard" => Ok(ModelCostTier::Standard),
        "premium" => Ok(ModelCostTier::Premium),
        other => Err(StateError::InvalidState(format!(
            "unknown model tier '{other}'"
        ))),
    }
}

fn model_health_to_str(h: ModelHealthStatus) -> &'static str {
    match h {
        ModelHealthStatus::Healthy => "healthy",
        ModelHealthStatus::Degraded => "degraded",
        ModelHealthStatus::Unavailable => "unavailable",
    }
}

fn str_to_model_health(s: &str) -> Result<ModelHealthStatus, StateError> {
    match s {
        "healthy" => Ok(ModelHealthStatus::Healthy),
        "degraded" => Ok(ModelHealthStatus::Degraded),
        "unavailable" => Ok(ModelHealthStatus::Unavailable),
        other => Err(StateError::InvalidState(format!(
            "unknown model health '{other}'"
        ))),
    }
}

fn row_to_agent(row: &PgRow) -> Result<AgentSpec, StateError> {
    let agent_id = AgentId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("agent_id")?)?);
    let grants: Vec<CapabilityGrant> =
        serde_json::from_str(&row.try_get::<String, _>("capability_ceiling_json")?)?;
    let mut ceiling = CapabilitySet::new();
    for g in grants {
        ceiling.insert(g)?;
    }
    let default_budget: BudgetLimits =
        serde_json::from_str(&row.try_get::<String, _>("default_budget_json")?)?;
    Ok(AgentSpec {
        agent_id,
        version: row.try_get("version")?,
        name: row.try_get("name")?,
        runtime: row.try_get("runtime")?,
        entrypoint: row.try_get("entrypoint")?,
        capability_ceiling: ceiling,
        default_budget,
        checkpoint_schema_version: row.try_get::<i32, _>("checkpoint_schema_version")? as u32,
        status: str_to_agent_status(&row.try_get::<String, _>("status")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_stored_task(row: &PgRow) -> Result<StoredTask, StateError> {
    let id = TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?);
    let workflow_id =
        WorkflowId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("workflow_id")?)?);
    let agent_id = AgentId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("agent_id")?)?);
    let status = str_to_state(&row.try_get::<String, _>("status")?)?;
    let epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
    let created_at = parse_ts(&row.try_get::<String, _>("created_at")?)?;
    let updated_at = parse_ts(&row.try_get::<String, _>("updated_at")?)?;
    let input_json: serde_json::Value =
        serde_json::from_str(&row.try_get::<String, _>("input_json")?)?;
    let output_json: Option<serde_json::Value> = row
        .try_get::<Option<String>, _>("output_json")?
        .map(|s| serde_json::from_str(&s))
        .transpose()?;
    let budget_limits: BudgetLimits =
        serde_json::from_str(&row.try_get::<String, _>("budget_limits_json")?)?;
    let budget_usage: BudgetDelta =
        serde_json::from_str(&row.try_get::<String, _>("budget_usage_json")?)?;
    let taint_state: TaintState =
        serde_json::from_str(&row.try_get::<String, _>("taint_state_json")?)?;
    let required_tags: Vec<String> =
        serde_json::from_str(&row.try_get::<String, _>("required_tags_json")?)?;
    let source_task_id = row
        .try_get::<Option<String>, _>("source_task_id")?
        .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
        .transpose()?;
    let parent_task_id = row
        .try_get::<Option<String>, _>("parent_task_id")?
        .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
        .transpose()?;
    let deadline_at = row
        .try_get::<Option<String>, _>("deadline_at")?
        .map(|s| parse_ts(&s))
        .transpose()?;
    Ok(StoredTask {
        record: TaskRecord {
            id,
            workflow_id,
            agent_id,
            state: status,
            attempt_epoch: epoch,
            created_at,
            updated_at,
            last_transition_reason: None,
        },
        agent_version: row.try_get("agent_version")?,
        priority: row.try_get("priority")?,
        idempotency_key: IdempotencyKey::new(row.try_get::<String, _>("idempotency_key")?)?,
        request_digest: ContentDigest::new(row.try_get::<String, _>("request_digest")?)?,
        input_json,
        output_json,
        budget_limits,
        budget_usage,
        execution_mode: str_to_execution_mode(&row.try_get::<String, _>("execution_mode")?),
        source_task_id,
        fork_after_step: row.try_get("fork_after_step")?,
        taint_state,
        traceparent: row.try_get("traceparent")?,
        deadline_at,
        required_tags,
        parent_task_id,
        dag_node_key: row.try_get("dag_node_key")?,
        dag_failure_policy: str_to_dag_failure(&row.try_get::<String, _>("dag_failure_policy")?),
        supervision_restarts: row.try_get::<i32, _>("supervision_restarts")? as u32,
    })
}

fn row_to_effect(row: &PgRow) -> Result<EffectRecord, StateError> {
    let resolution_source = row
        .try_get::<Option<String>, _>("resolution_json")?
        .map(|s| serde_json::from_str::<EffectResolutionSource>(&s))
        .transpose()?;
    let receipt_ref = row
        .try_get::<Option<String>, _>("receipt_ref_json")?
        .map(|s| serde_json::from_str::<PayloadRef>(&s))
        .transpose()?;
    Ok(EffectRecord {
        effect_id: EffectId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("effect_id")?)?),
        task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
        attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
        capability: serde_json::from_str(&row.try_get::<String, _>("capability_json")?)?,
        idempotency_key: IdempotencyKey::new(row.try_get::<String, _>("idempotency_key")?)?,
        request_digest: ContentDigest::new(row.try_get::<String, _>("request_digest")?)?,
        status: str_to_effect_status(&row.try_get::<String, _>("status")?)?,
        receipt_ref,
        resolution_source,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_event(row: &PgRow) -> Result<EventRecord, StateError> {
    let kind: EventKind = serde_json::from_value(json!(row.try_get::<String, _>("event_kind")?))?;
    Ok(EventRecord {
        seq_id: EventSeq::new(row.try_get::<i64, _>("seq_id")? as u64),
        ts: parse_ts(&row.try_get::<String, _>("ts")?)?,
        workflow_id: WorkflowId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workflow_id")?,
        )?),
        task_id: row
            .try_get::<Option<String>, _>("task_id")?
            .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
            .transpose()?,
        attempt_epoch: row
            .try_get::<Option<i64>, _>("attempt_epoch")?
            .map(|v| AttemptEpoch::new(v as u64)),
        execution_mode: str_to_execution_mode(&row.try_get::<String, _>("execution_mode")?),
        kind,
        detail_json: row.try_get("detail_json")?,
    })
}

fn row_to_checkpoint(row: &PgRow) -> Result<CheckpointRecord, StateError> {
    let kind: CheckpointKind = serde_json::from_value(json!(row.try_get::<String, _>("kind")?))?;
    let request_digest = row
        .try_get::<Option<String>, _>("request_digest")?
        .map(ContentDigest::new)
        .transpose()?;
    Ok(CheckpointRecord {
        task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
        step_key: StepKey::new(row.try_get::<String, _>("step_key")?)?,
        attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
        schema_version: row.try_get::<i32, _>("schema_version")? as u32,
        kind,
        payload_ref: serde_json::from_str(&row.try_get::<String, _>("payload_ref_json")?)?,
        payload_digest: ContentDigest::new(row.try_get::<String, _>("payload_digest")?)?,
        request_digest,
        cost_nano_usd: NanoUsd::try_from_u64(row.try_get::<i64, _>("cost_nano_usd")? as u64)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_tool(row: &PgRow) -> Result<ToolSpec, StateError> {
    Ok(ToolSpec {
        tool_id: ToolId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("tool_id")?)?),
        name: row.try_get("name")?,
        kind: str_to_tool_kind(&row.try_get::<String, _>("kind")?)?,
        description: row.try_get("description")?,
        input_schema_json: serde_json::from_str(&row.try_get::<String, _>("input_schema_json")?)?,
        pinned_definition_digest: ContentDigest::new(
            row.try_get::<String, _>("pinned_definition_digest")?,
        )?,
        trust_level: str_to_trust(&row.try_get::<String, _>("trust_level")?)?,
        side_effect_class: str_to_side_effect(&row.try_get::<String, _>("side_effect_class")?)?,
        default_replay_policy: str_to_replay_policy(
            &row.try_get::<String, _>("default_replay_policy")?,
        )?,
        endpoint_url: row.try_get("endpoint_url")?,
        root_dir: row.try_get("root_dir")?,
        quarantined: row.try_get::<i32, _>("quarantined")? != 0,
        timeout_ms: row.try_get::<i64, _>("timeout_ms")? as u64,
        sandbox_policy: row
            .try_get::<Option<String>, _>("sandbox_policy_json")
            .ok()
            .flatten()
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        wasm_artifact_ref: row
            .try_get::<Option<String>, _>("wasm_artifact_ref_json")
            .ok()
            .flatten()
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_model(row: &PgRow) -> Result<StoredModel, StateError> {
    let caps: Vec<ModelCapability> =
        serde_json::from_str(&row.try_get::<String, _>("capabilities_json")?)?;
    Ok(StoredModel {
        spec: ModelSpec {
            model_id: row.try_get("model_id")?,
            provider: row.try_get("provider")?,
            display_name: row.try_get("display_name")?,
            capabilities: caps,
            context_window_tokens: row.try_get::<i32, _>("context_window_tokens")? as u32,
            cost_tier: str_to_model_tier(&row.try_get::<String, _>("cost_tier")?)?,
            input_nano_usd_per_token: row.try_get::<i64, _>("input_nano_usd_per_token")? as u64,
            output_nano_usd_per_token: row.try_get::<i64, _>("output_nano_usd_per_token")? as u64,
            expected_latency_ms: row.try_get::<i32, _>("expected_latency_ms")? as u32,
            health: str_to_model_health(&row.try_get::<String, _>("health")?)?,
            enabled: row.try_get::<i32, _>("enabled")? != 0,
            upstream_model_id: row
                .try_get::<Option<String>, _>("upstream_model_id")
                .ok()
                .flatten(),
        },
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_barrier(row: &PgRow) -> Result<StoredBarrier, StateError> {
    let watched_strs: Vec<String> =
        serde_json::from_str(&row.try_get::<String, _>("watched_task_ids_json")?)?;
    let mut watched_task_ids = Vec::with_capacity(watched_strs.len());
    for s in watched_strs {
        watched_task_ids.push(TaskId::from_uuid(parse_uuid_str(&s)?));
    }
    Ok(StoredBarrier {
        barrier_id: BarrierId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("barrier_id")?)?),
        workflow_id: WorkflowId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workflow_id")?,
        )?),
        owner_task_id: TaskId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("owner_task_id")?,
        )?),
        barrier_key: row.try_get("barrier_key")?,
        watched_task_ids,
        quorum_count: row.try_get::<i32, _>("quorum_count")? as u32,
        on_timeout: str_to_barrier_timeout(&row.try_get::<String, _>("on_timeout")?),
        timeout_at: row
            .try_get::<Option<String>, _>("timeout_at")?
            .map(|s| parse_ts(&s))
            .transpose()?,
        status: str_to_barrier_status(&row.try_get::<String, _>("status")?),
        result_json: row
            .try_get::<Option<String>, _>("result_json")?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        resolved_at: row
            .try_get::<Option<String>, _>("resolved_at")?
            .map(|s| parse_ts(&s))
            .transpose()?,
    })
}

fn row_to_lease(row: &PgRow) -> Result<StoredLease, StateError> {
    Ok(StoredLease {
        resource_key: row.try_get("resource_key")?,
        workflow_id: WorkflowId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workflow_id")?,
        )?),
        holder_task_id: TaskId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("holder_task_id")?,
        )?),
        attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
        fencing_token: row.try_get::<i64, _>("fencing_token")? as u64,
        acquired_at: parse_ts(&row.try_get::<String, _>("acquired_at")?)?,
        expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
    })
}

fn row_to_mailbox_message(row: &PgRow) -> Result<StoredMailboxMessage, StateError> {
    let payload_ref: PayloadRef =
        serde_json::from_str(&row.try_get::<String, _>("payload_ref_json")?)?;
    let payload = match &payload_ref {
        PayloadRef::Inline { body, .. } => {
            serde_json::from_str(body).unwrap_or_else(|_| json!({ "text": body }))
        }
        PayloadRef::Blob {
            digest, byte_len, ..
        } => json!({
            "_offloaded": true,
            "artifact_uri": format!("orbit://artifact/{}", digest.as_str()),
            "byte_len": byte_len,
        }),
    };
    let expires_at = row
        .try_get::<Option<String>, _>("expires_at")?
        .map(|s| parse_ts(&s))
        .transpose()?;
    let acked_at = row
        .try_get::<Option<String>, _>("acked_at")?
        .map(|s| parse_ts(&s))
        .transpose()?;
    let offloaded = matches!(payload_ref, PayloadRef::Blob { .. });
    Ok(StoredMailboxMessage {
        message_id: MessageId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("message_id")?)?),
        workflow_id: WorkflowId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workflow_id")?,
        )?),
        sender_task_id: TaskId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("sender_task_id")?,
        )?),
        recipient_mailbox: row.try_get("recipient_mailbox")?,
        topic: row.try_get("topic")?,
        message_type: row.try_get("message_type")?,
        schema_version: row.try_get::<i32, _>("schema_version")? as u32,
        payload,
        taint_state: serde_json::from_str(&row.try_get::<String, _>("taint_state_json")?)?,
        offloaded,
        delivery_attempts: row.try_get::<i32, _>("delivery_attempts")? as u32,
        max_deliveries: row.try_get::<i32, _>("max_deliveries")? as u32,
        status: str_to_message_status(&row.try_get::<String, _>("status")?)?,
        dlq_reason: row.try_get("dlq_reason")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        expires_at,
        acked_at,
    })
}

async fn insert_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    params: RecordEventParams,
) -> Result<(), StateError> {
    let kind_str = serde_json::to_value(params.kind)?
        .as_str()
        .unwrap_or("task_state_changed")
        .to_string();
    sqlx::query(
        "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(format_ts(params.ts)?)
    .bind(params.workflow_id.as_uuid().to_string())
    .bind(params.task_id.map(|t| t.as_uuid().to_string()))
    .bind(params.attempt_epoch.map(|e| e.as_u64() as i64))
    .bind(execution_mode_to_str(params.execution_mode))
    .bind(kind_str)
    .bind(serde_json::to_string(&params.detail)?)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_shared_state_write_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope: StateScope,
    scope_id: &str,
    key: &str,
    value: serde_json::Value,
    expected_version: u64,
    conflict_policy: Option<ConflictPolicy>,
    acl: Option<StateAcl>,
    base_value: Option<serde_json::Value>,
    ttl_seconds: Option<u64>,
    caller: &StateCallerContext,
    now: OffsetDateTime,
) -> Result<StoredStateEntry, StateError> {
    validate_state_key_and_namespace(scope, key, scope_id)?;
    let scope_str = scope_to_str(scope);
    let now_str = format_ts(now)?;

    let existing_row = sqlx::query(
        "SELECT * FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 FOR UPDATE",
    )
    .bind(scope_str)
    .bind(scope_id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;

    let (current_version, current_value, stored_acl, stored_policy, stored_taint) =
        if let Some(ref r) = existing_row {
            let ver = r.try_get::<i64, _>("version")? as u64;
            let pref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            let val = match pref {
                PayloadRef::Inline { body, .. } => {
                    serde_json::from_str(&body).unwrap_or(serde_json::Value::Null)
                }
                PayloadRef::Blob { .. } => serde_json::Value::Null,
            };
            let existing_acl: StateAcl =
                serde_json::from_str(&r.try_get::<String, _>("acl_json")?)?;
            let pol = str_to_conflict_policy(&r.try_get::<String, _>("conflict_policy")?);
            let taint: TaintState =
                serde_json::from_str(&r.try_get::<String, _>("taint_state_json")?)?;
            (ver, Some(val), existing_acl, pol, taint)
        } else {
            let default_acl = acl.clone().unwrap_or_else(|| StateAcl {
                owner: caller
                    .principals
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "system".to_string()),
                readers: vec!["*".to_string()],
                writers: vec!["*".to_string()],
            });
            (
                0,
                None,
                default_acl,
                conflict_policy.unwrap_or(ConflictPolicy::RejectStale),
                TaintState::Clean,
            )
        };

    let principal_refs: Vec<&str> = caller.principals.iter().map(String::as_str).collect();
    authorize_state_write_any(&stored_acl, &principal_refs)?;

    let eff_policy = conflict_policy.unwrap_or(stored_policy);
    let lease_holder_matches = if eff_policy == ConflictPolicy::ExclusiveLock {
        let lkey = exclusive_state_lease_key(scope, scope_id, key);
        if let Some(tid) = caller.task_id {
            let lr = sqlx::query(
                "SELECT holder_task_id, expires_at FROM leases WHERE resource_key = $1",
            )
            .bind(lkey)
            .fetch_optional(&mut **tx)
            .await?;
            match lr {
                Some(row) => {
                    let h: String = row.try_get("holder_task_id")?;
                    let exp: String = row.try_get("expires_at")?;
                    h == tid.as_uuid().to_string() && parse_ts(&exp)? > now
                }
                None => false,
            }
        } else {
            false
        }
    } else {
        true
    };

    let decision = evaluate_state_write(StateWriteEvaluationInput {
        scope,
        scope_id,
        key,
        policy: eff_policy,
        expected_version,
        current_version,
        current_value: current_value.as_ref(),
        base_value: base_value.as_ref(),
        incoming_value: &value,
        caller_has_active_lease: lease_holder_matches,
    });

    let (new_version, final_value) = match decision {
        StateConflictDecision::Apply {
            new_version,
            merged_value,
        } => (new_version, merged_value),
        StateConflictDecision::RejectStale {
            expected_version,
            current_version,
        } => {
            return Err(StateError::Core(CoreError::ConflictStaleVersion {
                expected: expected_version,
                actual: current_version,
            }));
        }
        StateConflictDecision::RequireLease { resource_key } => {
            return Err(StateError::Core(CoreError::LeaseNotHeld {
                resource_key,
                reason: "exclusive_lock policy requires an active lease".to_string(),
            }));
        }
        StateConflictDecision::Escalate {
            expected_version,
            current_version,
            reason,
        } => {
            return Err(StateError::Core(CoreError::StateAccessDenied {
                reason: format!(
                    "escalated conflict on {scope_str}:{scope_id}:{key} (expected {expected_version}, actual {current_version}): {reason}"
                ),
            }));
        }
    };

    let serialized = serde_json::to_string(&final_value)?;
    let pref = PayloadRef::Inline {
        media_type: "application/json".to_string(),
        body: serialized,
    };
    let pref_json = serde_json::to_string(&pref)?;
    let final_acl = acl.unwrap_or(stored_acl);
    let acl_json = serde_json::to_string(&final_acl)?;
    let taint_json = serde_json::to_string(&stored_taint)?;
    let expires_at = ttl_seconds.map(|s| now + TimeDuration::seconds(s as i64));
    let expires_str = expires_at.map(format_ts).transpose()?;
    let updated_by = caller.task_id.map(|t| t.as_uuid().to_string());

    if existing_row.is_none() {
        let inserted = sqlx::query(
            "INSERT INTO shared_state \
             (scope_kind, scope_id, state_key, version, owner_principal, acl_json, conflict_policy, \
              payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             ON CONFLICT (scope_kind, scope_id, state_key) DO NOTHING \
             RETURNING version",
        )
        .bind(scope_str)
        .bind(scope_id)
        .bind(key)
        .bind(new_version as i64)
        .bind(&final_acl.owner)
        .bind(&acl_json)
        .bind(conflict_policy_to_str(eff_policy))
        .bind(&pref_json)
        .bind(&taint_json)
        .bind(&expires_str)
        .bind(&updated_by)
        .bind(&now_str)
        .fetch_optional(&mut **tx)
        .await?;
        if inserted.is_none() {
            return Err(StateError::Core(CoreError::ConflictStaleVersion {
                expected: expected_version,
                actual: 1,
            }));
        }
    } else {
        let updated = sqlx::query(
            "UPDATE shared_state \
             SET version = $1, acl_json = $2, conflict_policy = $3, payload_ref_json = $4, \
                 expires_at = $5, updated_by_task_id = $6, updated_at = $7 \
             WHERE scope_kind = $8 AND scope_id = $9 AND state_key = $10 AND version = $11 \
             RETURNING version",
        )
        .bind(new_version as i64)
        .bind(&acl_json)
        .bind(conflict_policy_to_str(eff_policy))
        .bind(&pref_json)
        .bind(&expires_str)
        .bind(&updated_by)
        .bind(&now_str)
        .bind(scope_str)
        .bind(scope_id)
        .bind(key)
        .bind(current_version as i64)
        .fetch_optional(&mut **tx)
        .await?;
        if updated.is_none() {
            return Err(StateError::Core(CoreError::ConflictStaleVersion {
                expected: expected_version,
                actual: current_version + 1,
            }));
        }
    }

    Ok(StoredStateEntry {
        scope,
        scope_id: scope_id.to_string(),
        key: key.to_string(),
        version: new_version,
        value: final_value,
        acl: final_acl,
        conflict_policy: eff_policy,
        taint_state: stored_taint,
        offloaded: false,
        payload_ref: Some(pref),
        expires_at,
        updated_by_task_id: caller.task_id,
        updated_at: now,
    })
}

#[async_trait::async_trait]
impl StateStore for PostgresStore {
    async fn check_health(&self, artifacts: &dyn crate::artifact::ArtifactStore) -> StorageHealth {
        let mut details = Vec::new();
        let artifact_store_ok = match artifacts.health_check().await {
            Ok(h) if h.healthy => true,
            Ok(h) => {
                details.push(format!("artifact_store unhealthy: {}", h.detail));
                false
            }
            Err(e) => {
                details.push(format!("artifact_store error: {e}"));
                false
            }
        };
        let mut health = PostgresStore::check_health(self, artifact_store_ok).await;
        health.artifact_backend = Some(artifacts.backend_name().to_string());
        if !details.is_empty() {
            let suffix = details.join("; ");
            health.detail = Some(match health.detail {
                Some(existing) => format!("{existing}; {suffix}"),
                None => suffix,
            });
        }
        health
    }

    async fn register_agent(&self, spec: &AgentSpec) -> Result<(), StateError> {
        let existing = self.get_agent(spec.agent_id, &spec.version).await?;
        validate_registration(existing.as_ref(), spec)?;
        if existing.is_some() {
            return Ok(());
        }
        let grants_vec: Vec<&CapabilityGrant> = spec.capability_ceiling.grants().collect();
        let grants_json = serde_json::to_string(&grants_vec)?;
        let budget_json = serde_json::to_string(&spec.default_budget)?;
        sqlx::query(
            "INSERT INTO agents \
             (agent_id, version, name, runtime, entrypoint, capability_ceiling_json, \
              default_budget_json, checkpoint_schema_version, status, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .bind(&spec.name)
        .bind(&spec.runtime)
        .bind(&spec.entrypoint)
        .bind(grants_json)
        .bind(budget_json)
        .bind(spec.checkpoint_schema_version as i32)
        .bind(agent_status_to_str(spec.status))
        .bind(format_ts(spec.created_at)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_agent(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError> {
        let row = sqlx::query("SELECT * FROM agents WHERE agent_id = $1 AND version = $2")
            .bind(agent_id.as_uuid().to_string())
            .bind(version)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_agent).transpose()
    }

    async fn get_agents_by_id(&self, agent_id: AgentId) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query("SELECT * FROM agents WHERE agent_id = $1 ORDER BY version ASC")
            .bind(agent_id.as_uuid().to_string())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_agent).collect()
    }

    async fn list_agents(&self) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query("SELECT * FROM agents ORDER BY agent_id ASC, version ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_agent).collect()
    }

    async fn ensure_workflow(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) \
             ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn submit_task(&self, params: SubmitTaskParams) -> Result<StoredTask, StateError> {
        let agent = self
            .get_agent(params.agent_id, &params.agent_version)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!(
                    "agent '{}@{}' not registered",
                    params.agent_id, params.agent_version
                ))
            })?;
        validate_task_admission(&agent, &params.requested_caps, params.now)?;

        let mut tx = self.pool.begin().await?;
        let wf_str = params.workflow_id.as_uuid().to_string();
        let now_str = format_ts(params.now)?;

        if let Some(existing_row) =
            sqlx::query("SELECT * FROM tasks WHERE workflow_id = $1 AND idempotency_key = $2")
                .bind(&wf_str)
                .bind(params.idempotency_key.as_str())
                .fetch_optional(&mut *tx)
                .await?
        {
            let existing = row_to_stored_task(&existing_row)?;
            if existing.request_digest != params.request_digest {
                tx.commit().await?;
                return Err(StateError::Core(CoreError::IdempotencyConflict {
                    key: params.idempotency_key.clone(),
                }));
            }
            tx.commit().await?;
            return Ok(existing);
        }

        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(serde_json::to_string(&BudgetLimits::default())?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let tid_str = params.task_id.as_uuid().to_string();
        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, taint_state_json, deadline_at, required_tags_json, queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'created', 0, $5, $6, $7, $8, $9, $10, 'live', '{\"level\":\"clean\"}', $11, $12, $13, $13, $13)",
        )
        .bind(&tid_str)
        .bind(&wf_str)
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(params.deadline_at.map(format_ts).transpose()?)
        .bind(serde_json::to_string(&params.required_tags)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        for g in params.requested_caps.grants() {
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, expires_at, created_at) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(g.id.as_uuid().to_string())
            .bind(&tid_str)
            .bind(serde_json::to_string(&g.capability)?)
            .bind(format_ts(g.expires_at)?)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(AttemptEpoch::new(0)),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: json!({ "from": "created", "to": "queued" }),
            },
        )
        .await?;

        Self::notify_wakeup_tx(&mut tx, "task_queued", Some(params.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("submitted task missing".to_string()))
    }

    async fn create_replay_task(
        &self,
        params: CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        let source = self.get_task(params.source_task_id).await?.ok_or_else(|| {
            StateError::NotFound(format!("source task '{}' not found", params.source_task_id))
        })?;
        let now_str = format_ts(params.now)?;
        let mut tx = self.pool.begin().await?;
        let tid_str = params.replay_task_id.as_uuid().to_string();
        let input_json = params.input_override.unwrap_or(source.input_json);

        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, source_task_id, fork_after_step, taint_state_json, required_tags_json, \
              queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'queued', 0, $5, $6, $7, $8, $9, $10, $11, $12, $13, '{\"level\":\"clean\"}', $14, $15, $15, $15)",
        )
        .bind(&tid_str)
        .bind(source.record.workflow_id.as_uuid().to_string())
        .bind(source.record.agent_id.as_uuid().to_string())
        .bind(&source.agent_version)
        .bind(&source.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&input_json)?)
        .bind(serde_json::to_string(&source.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(execution_mode_to_str(params.mode))
        .bind(params.source_task_id.as_uuid().to_string())
        .bind(&params.fork_after_step)
        .bind(serde_json::to_string(&source.required_tags)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: source.record.workflow_id,
                task_id: Some(params.replay_task_id),
                attempt_epoch: Some(AttemptEpoch::new(0)),
                execution_mode: params.mode,
                kind: EventKind::ReplayStarted,
                detail: json!({
                    "source_task_id": params.source_task_id,
                    "fork_after_step": params.fork_after_step,
                }),
            },
        )
        .await?;
        Self::notify_wakeup_tx(&mut tx, "task_queued", Some(source.record.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.replay_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("replay task missing".to_string()))
    }

    async fn get_task(&self, task_id: TaskId) -> Result<Option<StoredTask>, StateError> {
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_stored_task).transpose()
    }

    async fn list_tasks_by_state(&self, state: TaskState) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks(Some(state)).await
    }

    async fn list_tasks(&self, state: Option<TaskState>) -> Result<Vec<StoredTask>, StateError> {
        let rows = match state {
            Some(s) => {
                sqlx::query("SELECT * FROM tasks WHERE status = $1 ORDER BY created_at ASC")
                    .bind(state_to_str(s))
                    .fetch_all(&self.pool)
                    .await?
            }
            None => {
                sqlx::query("SELECT * FROM tasks ORDER BY created_at ASC")
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        rows.iter().map(row_to_stored_task).collect()
    }

    async fn transition_task(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task '{task_id}' not found")))?;
        let mut stored = row_to_stored_task(&row)?;

        if let Some(presented) = presented_epoch {
            if let Err(err) = stored.record.attempt_epoch.verify(presented) {
                insert_event_tx(
                    &mut tx,
                    RecordEventParams {
                        ts: now,
                        workflow_id: stored.record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(stored.record.attempt_epoch),
                        execution_mode: stored.execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: json!({
                            "expected": stored.record.attempt_epoch.as_u64(),
                            "presented": presented.as_u64(),
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                return Err(err.into());
            }
        }

        let from_state = stored.record.state;
        stored.record.transition(trigger, now)?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "UPDATE tasks SET status = $1, attempt_epoch = $2, updated_at = $3 WHERE task_id = $4",
        )
        .bind(state_to_str(stored.record.state))
        .bind(stored.record.attempt_epoch.as_u64() as i64)
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(stored.record.attempt_epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: json!({
                    "from": state_to_str(from_state),
                    "to": state_to_str(stored.record.state),
                }),
            },
        )
        .await?;

        if stored.record.state == TaskState::Queued {
            Self::notify_wakeup_tx(&mut tx, "task_queued", Some(stored.record.workflow_id)).await;
        }
        tx.commit().await?;
        Ok(stored.record)
    }

    async fn complete_task_fenced(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task '{task_id}' not found")))?;
        let mut stored = row_to_stored_task(&row)?;

        if let Err(err) = stored.record.attempt_epoch.verify(presented_epoch) {
            tx.rollback().await?;
            return Err(err.into());
        }
        stored
            .record
            .transition(TaskTransitionTrigger::Completed, now)?;
        let now_str = format_ts(now)?;

        let updated = sqlx::query(
            "UPDATE tasks SET status = 'completed', output_json = $1, completed_at = $2, updated_at = $2 \
             WHERE task_id = $3 AND attempt_epoch = $4 RETURNING task_id",
        )
        .bind(serde_json::to_string(&output_json)?)
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(presented_epoch.as_u64() as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if updated.is_none() {
            tx.rollback().await?;
            return Err(StateError::Core(CoreError::StaleEpoch {
                expected: stored.record.attempt_epoch,
                presented: presented_epoch,
            }));
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(presented_epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: json!({ "from": "running", "to": "completed" }),
            },
        )
        .await?;
        Self::notify_wakeup_tx(&mut tx, "task_completed", Some(stored.record.workflow_id)).await;
        tx.commit().await?;
        Ok(stored.record)
    }

    async fn commit_checkpoint(
        &self,
        cp: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(cp.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task '{}' not found", cp.task_id)))?;
        let current_epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(cp.attempt_epoch)?;
        let wf_id =
            WorkflowId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("workflow_id")?)?);
        let mode = str_to_execution_mode(&row.try_get::<String, _>("execution_mode")?);

        let kind_str = serde_json::to_value(cp.kind)?
            .as_str()
            .unwrap_or("step")
            .to_string();
        sqlx::query(
            "INSERT INTO checkpoints \
             (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, \
              payload_digest, request_digest, cost_nano_usd, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT (task_id, step_key) DO UPDATE SET \
               attempt_epoch = EXCLUDED.attempt_epoch, \
               schema_version = EXCLUDED.schema_version, \
               kind = EXCLUDED.kind, \
               payload_ref_json = EXCLUDED.payload_ref_json, \
               payload_digest = EXCLUDED.payload_digest, \
               request_digest = EXCLUDED.request_digest, \
               cost_nano_usd = EXCLUDED.cost_nano_usd, \
               created_at = EXCLUDED.created_at",
        )
        .bind(cp.task_id.as_uuid().to_string())
        .bind(cp.step_key.as_str())
        .bind(cp.attempt_epoch.as_u64() as i64)
        .bind(cp.schema_version as i32)
        .bind(kind_str)
        .bind(serde_json::to_string(&cp.payload_ref)?)
        .bind(cp.payload_digest.as_str())
        .bind(cp.request_digest.as_ref().map(ContentDigest::as_str))
        .bind(cp.cost_nano_usd.as_u64() as i64)
        .bind(format_ts(cp.created_at)?)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(cp.task_id),
                attempt_epoch: Some(cp.attempt_epoch),
                execution_mode: mode,
                kind: EventKind::CheckpointCommitted,
                detail: json!({
                    "step_key": cp.step_key.as_str(),
                    "digest": cp.payload_digest.as_str(),
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn list_checkpoints(&self, task_id: TaskId) -> Result<Vec<CheckpointRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT * FROM checkpoints WHERE task_id = $1 ORDER BY created_at ASC, step_key ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_checkpoint).collect()
    }

    async fn begin_effect(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        if let Some(existing) = sqlx::query("SELECT * FROM effects WHERE idempotency_key = $1")
            .bind(effect.idempotency_key.as_str())
            .fetch_optional(&mut *tx)
            .await?
        {
            let rec = row_to_effect(&existing)?;
            if rec.status == EffectStatus::OutcomeUnknown {
                tx.commit().await?;
                return Err(StateError::Core(CoreError::BlindRetryForbidden {
                    effect_id: rec.effect_id,
                }));
            }
            verify_idempotent_lookup(&rec, &effect.request_digest)?;
            tx.commit().await?;
            return Ok(rec);
        }

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(effect.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task '{}' not found", effect.task_id)))?;
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(effect.attempt_epoch)?;
        let wf_id = WorkflowId::from_uuid(parse_uuid_str(
            &task_row.try_get::<String, _>("workflow_id")?,
        )?);
        let mode = str_to_execution_mode(&task_row.try_get::<String, _>("execution_mode")?);

        let mut rec = effect.clone();
        if rec.status == EffectStatus::Pending {
            rec.transition(EffectTransition::MarkInFlight, now)?;
        }

        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO effects \
             (effect_id, task_id, attempt_epoch, capability_json, idempotency_key, \
              request_digest, status, receipt_ref_json, resolution_json, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(rec.effect_id.as_uuid().to_string())
        .bind(rec.task_id.as_uuid().to_string())
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(serde_json::to_string(&rec.capability)?)
        .bind(rec.idempotency_key.as_str())
        .bind(rec.request_digest.as_str())
        .bind(effect_status_to_str(rec.status))
        .bind(
            rec.receipt_ref
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            rec.resolution_source
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(rec.task_id),
                attempt_epoch: Some(rec.attempt_epoch),
                execution_mode: mode,
                kind: EventKind::EffectStateChanged,
                detail: json!({
                    "effect_id": rec.effect_id,
                    "status": effect_status_to_str(rec.status),
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(rec)
    }

    async fn transition_effect(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM effects WHERE effect_id = $1 FOR UPDATE")
            .bind(effect_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("effect '{effect_id}' not found")))?;
        let mut rec = row_to_effect(&row)?;

        if let Some(presented) = presented_epoch {
            rec.attempt_epoch.verify(presented)?;
        }
        let is_human_resolve = matches!(trigger, EffectTransition::MarkOutcomeUnknown);
        rec.transition(trigger, now)?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "UPDATE effects SET status = $1, receipt_ref_json = $2, resolution_json = $3, updated_at = $4 \
             WHERE effect_id = $5",
        )
        .bind(effect_status_to_str(rec.status))
        .bind(
            rec.receipt_ref
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            rec.resolution_source
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(&now_str)
        .bind(effect_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if is_human_resolve {
            Self::notify_wakeup_tx(&mut tx, "effect_approved", None).await;
        }
        tx.commit().await?;
        Ok(rec)
    }

    async fn get_effect(&self, effect_id: EffectId) -> Result<Option<EffectRecord>, StateError> {
        let row = sqlx::query("SELECT * FROM effects WHERE effect_id = $1")
            .bind(effect_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_effect).transpose()
    }

    async fn list_effects_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let rows = sqlx::query("SELECT * FROM effects WHERE task_id = $1 ORDER BY updated_at ASC")
            .bind(task_id.as_uuid().to_string())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_effect).collect()
    }

    async fn list_events_for_task(&self, task_id: TaskId) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query("SELECT * FROM events WHERE task_id = $1 ORDER BY seq_id ASC")
            .bind(task_id.as_uuid().to_string())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_event).collect()
    }

    async fn upsert_worker(
        &self,
        worker_id: Uuid,
        runtime: &str,
        pid: u32,
        status: &str,
        capabilities_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO workers (worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6) \
             ON CONFLICT (worker_id) DO UPDATE SET \
               runtime = EXCLUDED.runtime, \
               pid = EXCLUDED.pid, \
               status = EXCLUDED.status, \
               capabilities_tags_json = EXCLUDED.capabilities_tags_json, \
               last_heartbeat_at = EXCLUDED.last_heartbeat_at",
        )
        .bind(worker_id.to_string())
        .bind(runtime)
        .bind(pid as i64)
        .bind(status)
        .bind(serde_json::to_string(capabilities_tags)?)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn heartbeat_worker(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE workers SET last_heartbeat_at = $1 WHERE worker_id = $2")
            .bind(format_ts(now)?)
            .bind(worker_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_workers(&self) -> Result<Vec<StoredWorker>, StateError> {
        let rows = sqlx::query("SELECT * FROM workers ORDER BY registered_at ASC")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let labels_str: String = r
                .try_get("labels_json")
                .unwrap_or_else(|_| "{}".to_string());
            let cpu_f32: Option<f32> = r
                .try_get::<Option<f32>, _>("cpu_load_pct")
                .ok()
                .flatten()
                .or_else(|| {
                    r.try_get::<Option<f64>, _>("cpu_load_pct")
                        .ok()
                        .flatten()
                        .map(|v| v as f32)
                });
            let mem_i64: Option<i64> = r.try_get("memory_rss_bytes").unwrap_or(None);
            out.push(StoredWorker {
                worker_id: parse_uuid_str(&r.try_get::<String, _>("worker_id")?)?,
                runtime: r.try_get("runtime")?,
                pid: r.try_get::<i64, _>("pid")? as u32,
                status: r.try_get("status")?,
                capabilities_tags: serde_json::from_str(
                    &r.try_get::<String, _>("capabilities_tags_json")?,
                )?,
                last_heartbeat_at: parse_ts(&r.try_get::<String, _>("last_heartbeat_at")?)?,
                registered_at: parse_ts(&r.try_get::<String, _>("registered_at")?)?,
                is_remote: r.try_get::<bool, _>("is_remote").unwrap_or(false),
                hostname: r.try_get("hostname").unwrap_or(None),
                labels: serde_json::from_str(&labels_str).unwrap_or_default(),
                max_concurrency: r.try_get::<i32, _>("max_concurrency").unwrap_or(1).max(1) as u32,
                active_tasks: r.try_get::<i32, _>("active_tasks").unwrap_or(0).max(0) as u32,
                cpu_load_pct: cpu_f32,
                memory_rss_bytes: mem_i64.and_then(|v| u64::try_from(v).ok()),
                draining: r.try_get::<bool, _>("draining").unwrap_or(false),
            });
        }
        Ok(out)
    }

    async fn upsert_worker_full(
        &self,
        params: &crate::store::WorkerRegistrationParams,
    ) -> Result<(), StateError> {
        let now_str = format_ts(params.now)?;
        let tags_json = serde_json::to_string(&params.capabilities_tags)?;
        let labels_json = serde_json::to_string(&params.labels)?;
        let mem_i64: Option<i64> = params.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "INSERT INTO workers (
                worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             ) VALUES ($1, $2, $3, $4, $5, $6, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             ON CONFLICT (worker_id) DO UPDATE SET
                runtime = EXCLUDED.runtime,
                pid = EXCLUDED.pid,
                status = EXCLUDED.status,
                capabilities_tags_json = EXCLUDED.capabilities_tags_json,
                last_heartbeat_at = EXCLUDED.last_heartbeat_at,
                is_remote = EXCLUDED.is_remote,
                hostname = EXCLUDED.hostname,
                labels_json = EXCLUDED.labels_json,
                max_concurrency = EXCLUDED.max_concurrency,
                active_tasks = EXCLUDED.active_tasks,
                cpu_load_pct = EXCLUDED.cpu_load_pct,
                memory_rss_bytes = EXCLUDED.memory_rss_bytes,
                draining = EXCLUDED.draining",
        )
        .bind(params.worker_id.to_string())
        .bind(&params.runtime)
        .bind(params.pid as i64)
        .bind(&params.status)
        .bind(tags_json)
        .bind(&now_str)
        .bind(params.is_remote)
        .bind(&params.hostname)
        .bind(labels_json)
        .bind(params.max_concurrency.max(1) as i32)
        .bind(params.active_tasks as i32)
        .bind(params.cpu_load_pct)
        .bind(mem_i64)
        .bind(params.draining)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn update_worker_heartbeat(
        &self,
        worker_id: Uuid,
        telemetry: &crate::store::WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mem_i64: Option<i64> = telemetry.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "UPDATE workers
             SET last_heartbeat_at = $1, active_tasks = $2, cpu_load_pct = $3, memory_rss_bytes = $4
             WHERE worker_id = $5",
        )
        .bind(format_ts(now)?)
        .bind(telemetry.active_tasks as i32)
        .bind(telemetry.cpu_load_pct)
        .bind(mem_i64)
        .bind(worker_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_worker_draining(
        &self,
        worker_id: Uuid,
        draining: bool,
        now: OffsetDateTime,
    ) -> Result<StoredWorker, StateError> {
        let wid_str = worker_id.to_string();
        let res = sqlx::query("UPDATE workers SET draining = $1 WHERE worker_id = $2")
            .bind(draining)
            .bind(&wid_str)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "worker {worker_id} not found"
            )));
        }
        let detail = serde_json::json!({ "worker_id": wid_str, "draining": draining });
        let mut tx = self.pool.begin().await?;
        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkerDraining,
                detail,
            },
        )
        .await?;
        tx.commit().await?;

        self.list_workers()
            .await?
            .into_iter()
            .find(|w| w.worker_id == worker_id)
            .ok_or_else(|| StateError::NotFound(format!("worker {worker_id} not found")))
    }

    async fn task_has_inflight_effect(&self, task_id: TaskId) -> Result<bool, StateError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = $1 AND status = 'in_flight'",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(count > 0)
    }

    async fn preempt_task(
        &self,
        task_id: TaskId,
        expected_epoch: AttemptEpoch,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let tid_str = task_id.as_uuid().to_string();

        let inflight: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = $1 AND status = 'in_flight'",
        )
        .bind(&tid_str)
        .fetch_one(&mut *tx)
        .await?;
        if inflight > 0 {
            return Err(StateError::Core(CoreError::InvalidTransition {
                from: TaskState::Running,
                to: TaskState::Queued,
                reason: "cannot preempt task with an in_flight side effect (INV-05)".to_string(),
            }));
        }

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, status, attempt_epoch, created_at, updated_at
             FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(&tid_str)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let mut rec = TaskRecord {
            id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
            workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                &row.try_get::<String, _>("workflow_id")?,
            )?),
            agent_id: AgentId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("agent_id")?)?),
            state: serde_json::from_str(&serde_json::to_string(
                &row.try_get::<String, _>("status")?,
            )?)?,
            attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
            last_transition_reason: None,
        };
        rec.transition_fenced(
            TaskTransitionTrigger::Preempt {
                reason: reason.to_string(),
            },
            expected_epoch,
            now,
        )?;

        sqlx::query(
            "UPDATE tasks SET status = $1, attempt_epoch = $2, updated_at = $3
             WHERE task_id = $4",
        )
        .bind(state_to_str(rec.state))
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(format_ts(now)?)
        .bind(&tid_str)
        .execute(&mut *tx)
        .await?;

        let detail = serde_json::json!({
            "from": "running",
            "to": "queued",
            "attempt_epoch": rec.attempt_epoch.as_u64(),
            "reason": reason,
        });
        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: rec.workflow_id,
                task_id: Some(rec.id),
                attempt_epoch: Some(rec.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskPreempted,
                detail,
            },
        )
        .await?;

        tx.commit().await?;
        Ok(rec)
    }

    async fn list_capability_grants(&self, task_id: TaskId) -> Result<CapabilitySet, StateError> {
        let rows = sqlx::query("SELECT * FROM capability_grants WHERE task_id = $1")
            .bind(task_id.as_uuid().to_string())
            .fetch_all(&self.pool)
            .await?;
        let mut set = CapabilitySet::new();
        for r in rows {
            let revoked = r.try_get::<Option<String>, _>("revoked_at")?.is_some();
            set.insert(CapabilityGrant {
                id: GrantId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("grant_id")?)?),
                capability: serde_json::from_str(&r.try_get::<String, _>("capability_json")?)?,
                expires_at: parse_ts(&r.try_get::<String, _>("expires_at")?)?,
                revoked,
            })?;
        }
        Ok(set)
    }

    async fn revoke_capability_grant(
        &self,
        task_id: TaskId,
        grant_id: GrantId,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        sqlx::query(
            "UPDATE capability_grants SET revoked_at = $1 WHERE task_id = $2 AND grant_id = $3",
        )
        .bind(format_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(grant_id.as_uuid().to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_workflow_limits(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError> {
        let row = sqlx::query("SELECT budget_limits_json FROM workflows WHERE workflow_id = $1")
            .bind(workflow_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            serde_json::from_str(&r.try_get::<String, _>("budget_limits_json")?)
                .map_err(StateError::Serialization)
        })
        .transpose()
    }

    async fn record_event(&self, params: RecordEventParams) -> Result<(), StateError> {
        let mut tx = self.pool.begin().await?;
        insert_event_tx(&mut tx, params).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn reconcile_on_startup(
        &self,
        now: OffsetDateTime,
    ) -> Result<StartupReconciliationReport, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.pool.begin().await?;
        let mut report = StartupReconciliationReport::default();

        let eff_rows = sqlx::query(
            "SELECT effect_id, task_id FROM effects WHERE status = 'in_flight' FOR UPDATE",
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut paused_tasks = HashSet::new();
        for er in eff_rows {
            let eid: String = er.try_get("effect_id")?;
            let tid: String = er.try_get("task_id")?;
            sqlx::query(
                "UPDATE effects SET status = 'outcome_unknown', updated_at = $1 WHERE effect_id = $2",
            )
            .bind(&now_str)
            .bind(&eid)
            .execute(&mut *tx)
            .await?;
            report.effects_marked_unknown += 1;
            if paused_tasks.insert(tid.clone()) {
                let res = sqlx::query(
                    "UPDATE tasks SET status = 'paused', updated_at = $1 \
                     WHERE task_id = $2 AND status IN ('running', 'recovering')",
                )
                .bind(&now_str)
                .bind(&tid)
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    report.tasks_paused_for_unknown_effect += 1;
                }
            }
        }

        let rec_res = sqlx::query(
            "UPDATE tasks SET status = 'recovering', last_recovery_started_at = $1, updated_at = $1 \
             WHERE status = 'running'",
        )
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        report.tasks_marked_recovering = rec_res.rows_affected() as usize;

        let del_res = sqlx::query("DELETE FROM budget_reservations")
            .execute(&mut *tx)
            .await?;
        report.orphaned_reservations_released = del_res.rows_affected() as usize;

        let wk_res = sqlx::query("UPDATE workers SET status = 'offline' WHERE status = 'online'")
            .execute(&mut *tx)
            .await?;
        report.workers_marked_offline = wk_res.rows_affected() as usize;

        tx.commit().await?;
        Ok(report)
    }

    async fn register_tool(&self, spec: &ToolSpec) -> Result<(), StateError> {
        let policy_json = spec
            .sandbox_policy
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let wasm_ref_json = spec
            .wasm_artifact_ref
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        sqlx::query(
            "INSERT INTO tools \
             (tool_id, name, kind, description, input_schema_json, pinned_definition_digest, \
              trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir, \
              quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        )
        .bind(spec.tool_id.as_uuid().to_string())
        .bind(&spec.name)
        .bind(tool_kind_to_str(spec.kind))
        .bind(&spec.description)
        .bind(serde_json::to_string(&spec.input_schema_json)?)
        .bind(spec.pinned_definition_digest.as_str())
        .bind(trust_to_str(spec.trust_level))
        .bind(side_effect_to_str(spec.side_effect_class))
        .bind(replay_policy_to_str(spec.default_replay_policy))
        .bind(&spec.endpoint_url)
        .bind(&spec.root_dir)
        .bind(i32::from(spec.quarantined))
        .bind(spec.timeout_ms as i64)
        .bind(policy_json)
        .bind(wasm_ref_json)
        .bind(format_ts(spec.created_at)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_tool_by_name(&self, name: &str) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query("SELECT * FROM tools WHERE name = $1")
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    async fn get_tool_by_id(&self, tool_id: ToolId) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query("SELECT * FROM tools WHERE tool_id = $1")
            .bind(tool_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    async fn list_tools(&self) -> Result<Vec<ToolSpec>, StateError> {
        let rows = sqlx::query("SELECT * FROM tools ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_tool).collect()
    }

    async fn quarantine_tool(
        &self,
        tool_id: ToolId,
        _now: OffsetDateTime,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE tools SET quarantined = 1 WHERE tool_id = $1")
            .bind(tool_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn approve_tool_pin(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        _now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError> {
        sqlx::query(
            "UPDATE tools SET pinned_definition_digest = $1, quarantined = 0 WHERE tool_id = $2",
        )
        .bind(new_digest.as_str())
        .bind(tool_id.as_uuid().to_string())
        .execute(&self.pool)
        .await?;
        self.get_tool_by_id(tool_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("tool '{tool_id}' not found")))
    }

    async fn update_task_taint(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE tasks SET taint_state_json = $1, updated_at = $2 WHERE task_id = $3")
            .bind(serde_json::to_string(taint)?)
            .bind(format_ts(now)?)
            .bind(task_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_task_traceparent(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE tasks SET traceparent = $1 WHERE task_id = $2")
            .bind(traceparent)
            .bind(task_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn record_usage(&self, params: UsageRecordParams) -> Result<(), StateError> {
        let src_str = serde_json::to_value(params.usage_source)?
            .as_str()
            .unwrap_or("measured")
            .to_string();
        sqlx::query(
            "INSERT INTO usage_records \
             (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider, target_name, \
              usage_source, input_tokens, output_tokens, cost_nano_usd, replayed, kernel_overhead_us, \
              upstream_latency_ms, cache_hit, fallback_used, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(params.record_id.to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(&params.operation_kind)
        .bind(&params.provider)
        .bind(&params.target_name)
        .bind(src_str)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.cost_nano_usd.as_u64() as i64)
        .bind(i32::from(params.replayed))
        .bind(params.kernel_overhead_us as i64)
        .bind(params.upstream_latency_ms as i64)
        .bind(i32::from(params.cache_hit))
        .bind(i32::from(params.fallback_used))
        .bind(format_ts(params.created_at)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn record_events_batch(&self, events: Vec<RecordEventParams>) -> Result<(), StateError> {
        let mut tx = self.pool.begin().await?;
        for ev in events {
            insert_event_tx(&mut tx, ev).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn settle_llm_call_atomic(&self, params: SettleLlmCallParams) -> Result<(), StateError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM budget_reservations WHERE reservation_id = $1")
            .bind(params.reservation_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

        let u = params.usage;
        let src_str = serde_json::to_value(u.usage_source)?
            .as_str()
            .unwrap_or("measured")
            .to_string();
        sqlx::query(
            "INSERT INTO usage_records \
             (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider, target_name, \
              usage_source, input_tokens, output_tokens, cost_nano_usd, replayed, kernel_overhead_us, \
              upstream_latency_ms, cache_hit, fallback_used, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(u.record_id.to_string())
        .bind(u.workflow_id.as_uuid().to_string())
        .bind(u.task_id.as_uuid().to_string())
        .bind(u.attempt_epoch.as_u64() as i64)
        .bind(&u.operation_kind)
        .bind(&u.provider)
        .bind(&u.target_name)
        .bind(src_str)
        .bind(u.input_tokens as i64)
        .bind(u.output_tokens as i64)
        .bind(u.cost_nano_usd.as_u64() as i64)
        .bind(i32::from(u.replayed))
        .bind(u.kernel_overhead_us as i64)
        .bind(u.upstream_latency_ms as i64)
        .bind(i32::from(u.cache_hit))
        .bind(i32::from(u.fallback_used))
        .bind(format_ts(u.created_at)?)
        .execute(&mut *tx)
        .await?;

        if let Some(cp) = params.checkpoint {
            let kind_str = serde_json::to_value(cp.kind)?
                .as_str()
                .unwrap_or("llm_response")
                .to_string();
            sqlx::query(
                "INSERT INTO checkpoints \
                 (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, \
                  payload_digest, request_digest, cost_nano_usd, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (task_id, step_key) DO UPDATE SET \
                   attempt_epoch = EXCLUDED.attempt_epoch, \
                   payload_ref_json = EXCLUDED.payload_ref_json, \
                   payload_digest = EXCLUDED.payload_digest, \
                   request_digest = EXCLUDED.request_digest, \
                   cost_nano_usd = EXCLUDED.cost_nano_usd, \
                   created_at = EXCLUDED.created_at",
            )
            .bind(cp.task_id.as_uuid().to_string())
            .bind(cp.step_key.as_str())
            .bind(cp.attempt_epoch.as_u64() as i64)
            .bind(cp.schema_version as i32)
            .bind(kind_str)
            .bind(serde_json::to_string(&cp.payload_ref)?)
            .bind(cp.payload_digest.as_str())
            .bind(cp.request_digest.as_ref().map(ContentDigest::as_str))
            .bind(cp.cost_nano_usd.as_u64() as i64)
            .bind(format_ts(cp.created_at)?)
            .execute(&mut *tx)
            .await?;
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: params.execution_mode,
                kind: EventKind::BudgetSettled,
                detail: json!({
                    "reservation_id": params.reservation_id,
                    "refunded_nano_usd": params.refunded_nano_usd,
                    "actual_cost_nano_usd": params.actual_delta.cost_nano_usd.as_u64(),
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn compute_metrics_snapshot(&self) -> Result<MetricsSnapshot, StateError> {
        let task_rows = sqlx::query("SELECT status, priority FROM tasks")
            .fetch_all(&self.pool)
            .await?;
        let mut tasks_total = 0u64;
        let mut tasks_completed = 0u64;
        let mut tasks_failed = 0u64;
        let mut tasks_paused = 0u64;
        let mut queue_depth = 0u64;
        let mut per_priority = PriorityCounts::default();
        for r in task_rows {
            tasks_total += 1;
            let st: String = r.try_get("status")?;
            let pr: String = r.try_get("priority")?;
            match st.as_str() {
                "completed" => tasks_completed += 1,
                "failed" => tasks_failed += 1,
                "paused" => tasks_paused += 1,
                "queued" => {
                    queue_depth += 1;
                    match pr.as_str() {
                        "critical" => per_priority.critical += 1,
                        "high" => per_priority.high += 1,
                        "normal" => per_priority.normal += 1,
                        _ => per_priority.low += 1,
                    }
                }
                _ => {}
            }
        }

        let usage_rows = sqlx::query("SELECT * FROM usage_records")
            .fetch_all(&self.pool)
            .await?;
        let mut measured_in = 0u64;
        let mut measured_out = 0u64;
        let mut measured_cost = 0u64;
        let mut estimated_in = 0u64;
        let mut estimated_out = 0u64;
        let mut estimated_cost = 0u64;
        let mut llm_calls_total = 0u64;
        let mut llm_calls_replayed = 0u64;
        let mut tool_calls_total = 0u64;
        let mut tool_calls_replayed = 0u64;
        let mut cache_hits = 0u64;
        let mut fallbacks = 0u64;
        let mut by_model_map: BTreeMap<String, ModelMetrics> = BTreeMap::new();
        let mut by_tool_map: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();

        for r in usage_rows {
            let op: String = r.try_get("operation_kind")?;
            let target: String = r.try_get("target_name")?;
            let src: String = r.try_get("usage_source")?;
            let in_tok = r.try_get::<i64, _>("input_tokens")? as u64;
            let out_tok = r.try_get::<i64, _>("output_tokens")? as u64;
            let cost = r.try_get::<i64, _>("cost_nano_usd")? as u64;
            let replayed = r.try_get::<i32, _>("replayed")? != 0;
            let lat = r.try_get::<i64, _>("upstream_latency_ms")? as u64;
            if r.try_get::<i32, _>("cache_hit")? != 0 {
                cache_hits += 1;
            }
            if r.try_get::<i32, _>("fallback_used")? != 0 {
                fallbacks += 1;
            }
            if op == "llm" {
                llm_calls_total += 1;
                if replayed {
                    llm_calls_replayed += 1;
                }
                let m = by_model_map.entry(target.clone()).or_insert(ModelMetrics {
                    model: target,
                    calls_total: 0,
                    calls_replayed: 0,
                    measured_input_tokens: 0,
                    measured_output_tokens: 0,
                    measured_cost_nano_usd: 0,
                    estimated_input_tokens: 0,
                    estimated_output_tokens: 0,
                    estimated_cost_nano_usd: 0,
                });
                m.calls_total += 1;
                if replayed {
                    m.calls_replayed += 1;
                }
                if src == "measured" {
                    measured_in += in_tok;
                    measured_out += out_tok;
                    measured_cost += cost;
                    m.measured_input_tokens += in_tok;
                    m.measured_output_tokens += out_tok;
                    m.measured_cost_nano_usd += cost;
                } else {
                    estimated_in += in_tok;
                    estimated_out += out_tok;
                    estimated_cost += cost;
                    m.estimated_input_tokens += in_tok;
                    m.estimated_output_tokens += out_tok;
                    m.estimated_cost_nano_usd += cost;
                }
            } else {
                tool_calls_total += 1;
                if replayed {
                    tool_calls_replayed += 1;
                }
                let e = by_tool_map.entry(target).or_insert((0, 0, 0));
                e.0 += 1;
                if replayed {
                    e.1 += 1;
                }
                e.2 += lat;
            }
        }

        let cache_avoided: i64 = sqlx::query(
            "SELECT COALESCE(SUM(hit_count * saved_cost_nano_usd), 0) AS s FROM llm_response_cache",
        )
        .fetch_one(&self.pool)
        .await?
        .try_get("s")?;

        let by_tool = by_tool_map
            .into_iter()
            .map(|(tool_name, (calls, replayed, total_lat))| ToolMetrics {
                tool_name,
                calls_total: calls,
                calls_replayed: replayed,
                mean_latency_ms: if calls > 0 {
                    total_lat as f64 / calls as f64
                } else {
                    0.0
                },
            })
            .collect();

        Ok(MetricsSnapshot {
            tasks_total,
            tasks_completed,
            tasks_failed,
            tasks_paused,
            task_success_rate: if tasks_total > 0 {
                tasks_completed as f64 / tasks_total as f64
            } else {
                0.0
            },
            recoveries_total: 0,
            recovery_success_rate: 0.0,
            mean_recovery_time_ms: 0.0,
            mean_queue_wait_ms: 0.0,
            measured_input_tokens: measured_in,
            measured_output_tokens: measured_out,
            measured_cost_nano_usd: measured_cost,
            estimated_input_tokens: estimated_in,
            estimated_output_tokens: estimated_out,
            estimated_cost_nano_usd: estimated_cost,
            tokens_per_successful_task: if tasks_completed > 0 {
                (measured_in + measured_out) as f64 / tasks_completed as f64
            } else {
                0.0
            },
            cost_per_successful_task_nano_usd: if tasks_completed > 0 {
                measured_cost as f64 / tasks_completed as f64
            } else {
                0.0
            },
            llm_calls_total,
            llm_calls_replayed,
            tool_calls_total,
            tool_calls_replayed,
            llm_calls_per_task: if tasks_total > 0 {
                llm_calls_total as f64 / tasks_total as f64
            } else {
                0.0
            },
            tool_calls_per_task: if tasks_total > 0 {
                tool_calls_total as f64 / tasks_total as f64
            } else {
                0.0
            },
            replay_avoided_cost_nano_usd: 0,
            gateway_overhead_median_ms: 0.0,
            gateway_overhead_p95_ms: 0.0,
            by_model: by_model_map.into_values().collect(),
            by_tool,
            queue_depth,
            active_workflows_running: 0,
            per_priority_queued: per_priority,
            llm_cache_hits_total: cache_hits,
            cache_avoided_cost_nano_usd: cache_avoided.max(0) as u64,
            model_fallbacks_total: fallbacks,
            budget_tier_restrictions_total: 0,
        })
    }

    async fn submit_dag(&self, params: SubmitDagParams) -> Result<SubmitDagResult, StateError> {
        let node_keys: Vec<String> = params.nodes.iter().map(|n| n.node_key.clone()).collect();
        let mut edges = Vec::new();
        for n in &params.nodes {
            for dep in &n.depends_on {
                edges.push((dep.clone(), n.node_key.clone()));
            }
        }
        validate_dag(&node_keys, &edges)?;

        let wf_str = params.workflow_id.as_uuid().to_string();
        let now_str = format_ts(params.now)?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(serde_json::to_string(&BudgetLimits::default())?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let mut task_ids_by_node = BTreeMap::new();
        let mut root_task_ids = Vec::new();
        let mut waiting_task_ids = Vec::new();

        for n in &params.nodes {
            task_ids_by_node.insert(n.node_key.clone(), n.task_id);
            let status = if n.depends_on.is_empty() {
                root_task_ids.push(n.task_id);
                "queued"
            } else {
                waiting_task_ids.push(n.task_id);
                "waiting_sync"
            };
            sqlx::query(
                "INSERT INTO tasks \
                 (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
                  idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
                  execution_mode, taint_state_json, traceparent, deadline_at, required_tags_json, \
                  dag_node_key, dag_failure_policy, queued_at, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, 0, $6, $7, $8, $9, $10, $11, 'live', '{\"level\":\"clean\"}', $12, $13, $14, $15, $16, $17, $17, $17)",
            )
            .bind(n.task_id.as_uuid().to_string())
            .bind(&wf_str)
            .bind(n.agent_id.as_uuid().to_string())
            .bind(&n.agent_version)
            .bind(status)
            .bind(&n.priority)
            .bind(n.idempotency_key.as_str())
            .bind(n.request_digest.as_str())
            .bind(serde_json::to_string(&n.input_json)?)
            .bind(serde_json::to_string(&n.budget_limits)?)
            .bind(serde_json::to_string(&BudgetDelta::default())?)
            .bind(&params.traceparent)
            .bind(n.deadline_at.map(format_ts).transpose()?)
            .bind(serde_json::to_string(&n.required_tags)?)
            .bind(&n.node_key)
            .bind(dag_failure_to_str(params.failure_policy))
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        }

        for n in &params.nodes {
            for dep_key in &n.depends_on {
                let dep_id = task_ids_by_node[dep_key];
                sqlx::query(
                    "INSERT INTO task_dependencies (workflow_id, task_id, depends_on_task_id) \
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                )
                .bind(&wf_str)
                .bind(n.task_id.as_uuid().to_string())
                .bind(dep_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            }
        }

        Self::notify_wakeup_tx(&mut tx, "dag_submitted", Some(params.workflow_id)).await;
        tx.commit().await?;

        Ok(SubmitDagResult {
            workflow_id: params.workflow_id,
            task_ids_by_node,
            root_task_ids,
            waiting_task_ids,
        })
    }

    async fn spawn_child_task(&self, params: SpawnChildParams) -> Result<StoredTask, StateError> {
        let mut tx = self.pool.begin().await?;
        let parent_row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(params.parent_task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!("parent task '{}' not found", params.parent_task_id))
            })?;
        let parent = row_to_stored_task(&parent_row)?;
        parent.record.attempt_epoch.verify(params.parent_epoch)?;

        let parent_caps = self.list_capability_grants(params.parent_task_id).await?;
        for (gid, cap, exp) in &params.requested_grant_specs {
            let _ = parent_caps.delegate(&[(*gid, cap.clone())], *exp, params.now)?;
        }

        let now_str = format_ts(params.now)?;
        let child_id_str = params.child_task_id.as_uuid().to_string();
        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, taint_state_json, traceparent, deadline_at, required_tags_json, \
              parent_task_id, queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'queued', 0, $5, $6, $7, $8, $9, $10, 'live', $11, $12, $13, $14, $15, $16, $16, $16)",
        )
        .bind(&child_id_str)
        .bind(parent.record.workflow_id.as_uuid().to_string())
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(serde_json::to_string(&parent.taint_state)?)
        .bind(&params.traceparent)
        .bind(params.deadline_at.map(format_ts).transpose()?)
        .bind(serde_json::to_string(&params.required_tags)?)
        .bind(params.parent_task_id.as_uuid().to_string())
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        Self::notify_wakeup_tx(&mut tx, "child_spawned", Some(parent.record.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.child_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("child task missing".to_string()))
    }

    async fn create_barrier(
        &self,
        params: CreateBarrierParams,
    ) -> Result<StoredBarrier, StateError> {
        let owner = self
            .get_task(params.owner_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("barrier owner task not found".to_string()))?;
        owner.record.attempt_epoch.verify(params.owner_epoch)?;

        let watched_strs: Vec<String> = params
            .watched_task_ids
            .iter()
            .map(|t| t.as_uuid().to_string())
            .collect();
        let spec = BarrierSpec {
            barrier_id: params.barrier_id,
            workflow_id: owner.record.workflow_id,
            owner_task_id: params.owner_task_id,
            watched_task_ids: params.watched_task_ids.clone(),
            quorum_count: params.quorum_count,
            on_timeout: params.on_timeout,
            timeout_at: params.timeout_at,
        };
        spec.validate()?;

        let now_str = format_ts(params.now)?;
        sqlx::query(
            "INSERT INTO barriers \
             (barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json, \
              quorum_count, on_timeout, timeout_at, status, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'waiting', $9)",
        )
        .bind(params.barrier_id.as_uuid().to_string())
        .bind(owner.record.workflow_id.as_uuid().to_string())
        .bind(params.owner_task_id.as_uuid().to_string())
        .bind(&params.barrier_key)
        .bind(serde_json::to_string(&watched_strs)?)
        .bind(params.quorum_count as i32)
        .bind(barrier_timeout_to_str(params.on_timeout))
        .bind(params.timeout_at.map(format_ts).transpose()?)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        self.get_barrier(params.barrier_id)
            .await?
            .ok_or_else(|| StateError::NotFound("created barrier missing".to_string()))
    }

    async fn get_barrier(
        &self,
        barrier_id: BarrierId,
    ) -> Result<Option<StoredBarrier>, StateError> {
        let row = sqlx::query("SELECT * FROM barriers WHERE barrier_id = $1")
            .bind(barrier_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_barrier).transpose()
    }

    async fn get_workflow_summary(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError> {
        let wf_str = workflow_id.as_uuid().to_string();
        let wf_row =
            sqlx::query("SELECT supervision_policy_json FROM workflows WHERE workflow_id = $1")
                .bind(&wf_str)
                .fetch_optional(&self.pool)
                .await?;
        let Some(wf_row) = wf_row else {
            return Ok(None);
        };
        let supervision_policy: SupervisionPolicy =
            serde_json::from_str(&wf_row.try_get::<String, _>("supervision_policy_json")?)?;

        let task_rows =
            sqlx::query("SELECT * FROM tasks WHERE workflow_id = $1 ORDER BY created_at ASC")
                .bind(&wf_str)
                .fetch_all(&self.pool)
                .await?;
        let tasks: Vec<StoredTask> = task_rows
            .iter()
            .map(row_to_stored_task)
            .collect::<Result<_, _>>()?;
        let failure_policy = tasks
            .first()
            .map(|t| t.dag_failure_policy)
            .unwrap_or(DagFailurePolicy::FailFast);

        let dep_rows = sqlx::query(
            "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE workflow_id = $1",
        )
        .bind(&wf_str)
        .fetch_all(&self.pool)
        .await?;
        let mut dependencies = Vec::with_capacity(dep_rows.len());
        for d in dep_rows {
            dependencies.push(DagEdge {
                task_id: TaskId::from_uuid(parse_uuid_str(&d.try_get::<String, _>("task_id")?)?),
                depends_on_task_id: TaskId::from_uuid(parse_uuid_str(
                    &d.try_get::<String, _>("depends_on_task_id")?,
                )?),
            });
        }

        let barrier_rows =
            sqlx::query("SELECT * FROM barriers WHERE workflow_id = $1 ORDER BY created_at ASC")
                .bind(&wf_str)
                .fetch_all(&self.pool)
                .await?;
        let barriers: Vec<StoredBarrier> = barrier_rows
            .iter()
            .map(row_to_barrier)
            .collect::<Result<_, _>>()?;

        Ok(Some(WorkflowSummaryData {
            workflow_id,
            failure_policy,
            supervision_policy,
            tasks,
            dependencies,
            barriers,
        }))
    }

    async fn get_dependency_outputs(
        &self,
        task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let rows = sqlx::query(
            "SELECT t.dag_node_key, t.task_id, t.output_json \
             FROM task_dependencies d \
             JOIN tasks t ON t.task_id = d.depends_on_task_id \
             WHERE d.task_id = $1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut map = serde_json::Map::new();
        for r in rows {
            let key = r
                .try_get::<Option<String>, _>("dag_node_key")?
                .unwrap_or(r.try_get::<String, _>("task_id")?);
            let out: serde_json::Value = r
                .try_get::<Option<String>, _>("output_json")?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or(serde_json::Value::Null);
            map.insert(key, out);
        }
        Ok(serde_json::Value::Object(map))
    }

    async fn get_barrier_results_for_task(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let rows = sqlx::query(
            "SELECT barrier_key, barrier_id, result_json FROM barriers WHERE owner_task_id = $1",
        )
        .bind(owner_task_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut map = serde_json::Map::new();
        for r in rows {
            let key = r
                .try_get::<Option<String>, _>("barrier_key")?
                .unwrap_or(r.try_get::<String, _>("barrier_id")?);
            let val: serde_json::Value = r
                .try_get::<Option<String>, _>("result_json")?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or(serde_json::Value::Null);
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    async fn reconcile_dag_and_barriers(
        &self,
        now: OffsetDateTime,
    ) -> Result<SyncReconcileReport, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.pool.begin().await?;
        let mut report = SyncReconcileReport::default();

        let b_rows = sqlx::query("SELECT * FROM barriers WHERE status = 'waiting' FOR UPDATE")
            .fetch_all(&mut *tx)
            .await?;
        for br in b_rows {
            let b = row_to_barrier(&br)?;
            let mut states = HashMap::new();
            for wid in &b.watched_task_ids {
                if let Some(tr) = sqlx::query("SELECT status FROM tasks WHERE task_id = $1")
                    .bind(wid.as_uuid().to_string())
                    .fetch_optional(&mut *tx)
                    .await?
                {
                    states.insert(*wid, str_to_state(&tr.try_get::<String, _>("status")?)?);
                }
            }
            let spec = BarrierSpec {
                barrier_id: b.barrier_id,
                workflow_id: b.workflow_id,
                owner_task_id: b.owner_task_id,
                watched_task_ids: b.watched_task_ids.clone(),
                quorum_count: b.quorum_count,
                on_timeout: b.on_timeout,
                timeout_at: b.timeout_at,
            };
            match evaluate_barrier(&spec, &states, now) {
                BarrierDecision::Waiting => {}
                BarrierDecision::Satisfied {
                    completed_ids,
                    failed_ids,
                } => {
                    let res_json = json!({ "status": "satisfied", "completed": completed_ids, "failed": failed_ids });
                    sqlx::query(
                        "UPDATE barriers SET status = 'satisfied', result_json = $1, resolved_at = $2 WHERE barrier_id = $3",
                    )
                    .bind(res_json.to_string())
                    .bind(&now_str)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query(
                        "UPDATE tasks SET status = 'queued', updated_at = $1 WHERE task_id = $2 AND status = 'waiting_sync'",
                    )
                    .bind(&now_str)
                    .bind(b.owner_task_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;
                    report.tasks_unblocked += 1;
                    Self::notify_wakeup_tx(&mut tx, "barrier_released", Some(b.workflow_id)).await;
                }
                BarrierDecision::TimedOutProceed {
                    completed_ids,
                    failed_ids,
                } => {
                    let res_json = json!({ "status": "timed_out", "completed": completed_ids, "failed": failed_ids });
                    sqlx::query(
                        "UPDATE barriers SET status = 'timed_out', result_json = $1, resolved_at = $2 WHERE barrier_id = $3",
                    )
                    .bind(res_json.to_string())
                    .bind(&now_str)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query(
                        "UPDATE tasks SET status = 'queued', updated_at = $1 WHERE task_id = $2 AND status = 'waiting_sync'",
                    )
                    .bind(&now_str)
                    .bind(b.owner_task_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;
                    report.tasks_unblocked += 1;
                }
                BarrierDecision::Failed {
                    completed_ids,
                    failed_ids,
                    reason,
                } => {
                    let res_json = json!({ "status": "failed", "completed": completed_ids, "failed": failed_ids, "reason": reason });
                    sqlx::query(
                        "UPDATE barriers SET status = 'failed', result_json = $1, resolved_at = $2 WHERE barrier_id = $3",
                    )
                    .bind(res_json.to_string())
                    .bind(&now_str)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;
                }
            }
        }

        let wf_rows = sqlx::query("SELECT DISTINCT workflow_id FROM task_dependencies")
            .fetch_all(&mut *tx)
            .await?;
        for wr in wf_rows {
            let wf_str: String = wr.try_get("workflow_id")?;
            let t_rows = sqlx::query("SELECT * FROM tasks WHERE workflow_id = $1")
                .bind(&wf_str)
                .fetch_all(&mut *tx)
                .await?;
            let mut snapshots = Vec::new();
            let mut policy = DagFailurePolicy::FailFast;
            for tr in &t_rows {
                let st = row_to_stored_task(tr)?;
                policy = st.dag_failure_policy;
                snapshots.push(DagNodeSnapshot {
                    task_id: st.record.id,
                    state: st.record.state,
                    blocked_on_barrier: false,
                });
            }
            let d_rows = sqlx::query(
                "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE workflow_id = $1",
            )
            .bind(&wf_str)
            .fetch_all(&mut *tx)
            .await?;
            let mut deps = Vec::new();
            for dr in d_rows {
                deps.push((
                    TaskId::from_uuid(parse_uuid_str(
                        &dr.try_get::<String, _>("depends_on_task_id")?,
                    )?),
                    TaskId::from_uuid(parse_uuid_str(&dr.try_get::<String, _>("task_id")?)?),
                ));
            }
            let decision = evaluate_dag_readiness(&snapshots, &deps, policy);
            for tid in decision.ready_to_queue {
                let res = sqlx::query(
                    "UPDATE tasks SET status = 'queued', updated_at = $1 WHERE task_id = $2 AND status = 'waiting_sync'",
                )
                .bind(&now_str)
                .bind(tid.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    report.tasks_unblocked += 1;
                }
            }
            for (tid, _reason) in decision.cancel_tasks {
                let res = sqlx::query(
                    "UPDATE tasks SET status = 'cancelled', updated_at = $1 WHERE task_id = $2 AND status IN ('waiting_sync', 'queued')",
                )
                .bind(&now_str)
                .bind(tid.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    report.tasks_cancelled += 1;
                }
            }
        }

        tx.commit().await?;
        Ok(report)
    }

    async fn read_shared_state(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError> {
        let scope_str = scope_to_str(params.scope);
        let row = sqlx::query(
            "SELECT * FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
        )
        .bind(scope_str)
        .bind(&params.scope_id)
        .bind(&params.key)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let expires_at = r
            .try_get::<Option<String>, _>("expires_at")?
            .map(|s| parse_ts(&s))
            .transpose()?;
        if expires_at.is_some_and(|e| e <= params.now) {
            return Ok(None);
        }
        let acl: StateAcl = serde_json::from_str(&r.try_get::<String, _>("acl_json")?)?;
        let principal_refs: Vec<&str> = params
            .caller
            .principals
            .iter()
            .map(String::as_str)
            .collect();
        authorize_state_read_any(&acl, &principal_refs)?;
        let pref: PayloadRef = serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
        let offloaded = matches!(pref, PayloadRef::Blob { .. });
        let value = match &pref {
            PayloadRef::Inline { body, .. } => {
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null)
            }
            PayloadRef::Blob {
                digest, byte_len, ..
            } => json!({
                "_offloaded": true,
                "artifact_uri": format!("orbit://artifact/{}", digest.as_str()),
                "byte_len": byte_len,
            }),
        };
        Ok(Some(StoredStateEntry {
            scope: params.scope,
            scope_id: params.scope_id,
            key: params.key,
            version: r.try_get::<i64, _>("version")? as u64,
            value,
            acl,
            conflict_policy: str_to_conflict_policy(&r.try_get::<String, _>("conflict_policy")?),
            taint_state: serde_json::from_str(&r.try_get::<String, _>("taint_state_json")?)?,
            offloaded,
            payload_ref: Some(pref),
            expires_at,
            updated_by_task_id: r
                .try_get::<Option<String>, _>("updated_by_task_id")?
                .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                .transpose()?,
            updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
        }))
    }

    async fn list_shared_state(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let rows = match (scope, scope_id) {
            (Some(sc), Some(sid)) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json \
                     FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 ORDER BY state_key ASC",
                )
                .bind(scope_to_str(sc))
                .bind(sid)
                .fetch_all(&self.pool)
                .await?
            }
            _ => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json \
                     FROM shared_state ORDER BY scope_kind ASC, scope_id ASC, state_key ASC",
                )
                .fetch_all(&self.pool)
                .await?
            }
        };
        let mut out = Vec::new();
        for r in rows {
            let expires_at = r
                .try_get::<Option<String>, _>("expires_at")?
                .map(|s| parse_ts(&s))
                .transpose()?;
            if expires_at.is_some_and(|e| e <= now) {
                continue;
            }
            let pref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            out.push(StoredStateSummary {
                scope: str_to_scope(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                version: r.try_get::<i64, _>("version")? as u64,
                conflict_policy: str_to_conflict_policy(
                    &r.try_get::<String, _>("conflict_policy")?,
                ),
                offloaded: matches!(pref, PayloadRef::Blob { .. }),
                expires_at,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            });
        }
        Ok(out)
    }

    async fn write_shared_state(
        &self,
        params: WriteStateParams,
    ) -> Result<StoredStateEntry, StateError> {
        let mut tx = self.pool.begin().await?;
        let entry = apply_shared_state_write_tx(
            &mut tx,
            params.scope,
            &params.scope_id,
            &params.key,
            params.value,
            params.expected_version,
            params.conflict_policy,
            params.acl,
            params.base_value,
            params.ttl_seconds,
            &params.caller,
            params.now,
        )
        .await?;
        tx.commit().await?;
        Ok(entry)
    }

    async fn delete_shared_state(&self, params: DeleteStateParams) -> Result<(), StateError> {
        let scope_str = scope_to_str(params.scope);
        let mut tx = self.pool.begin().await?;
        if let Some(exp_ver) = params.expected_version {
            let res = sqlx::query(
                "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND version = $4",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .bind(exp_ver as i64)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() == 0 {
                tx.rollback().await?;
                return Err(StateError::Core(CoreError::ConflictStaleVersion {
                    expected: exp_ver,
                    actual: 0,
                }));
            }
        } else {
            sqlx::query(
                "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn commit_state_transaction(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError> {
        let mut tx = self.pool.begin().await?;
        let mut results = Vec::new();
        let mut deleted_keys = Vec::new();
        for op in params.operations {
            match op {
                StateTxOperation::Put {
                    scope,
                    scope_id,
                    key,
                    value,
                    expected_version,
                    conflict_policy,
                    acl,
                    base_value,
                    ttl_seconds,
                } => {
                    let entry = apply_shared_state_write_tx(
                        &mut tx,
                        scope,
                        &scope_id,
                        &key,
                        value,
                        expected_version,
                        conflict_policy,
                        acl,
                        base_value,
                        ttl_seconds,
                        &params.caller,
                        params.now,
                    )
                    .await?;
                    results.push(entry);
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    expected_version,
                } => {
                    let scope_str = scope_to_str(scope);
                    let res = if let Some(exp) = expected_version {
                        sqlx::query(
                            "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND version = $4",
                        )
                        .bind(scope_str)
                        .bind(&scope_id)
                        .bind(&key)
                        .bind(exp as i64)
                        .execute(&mut *tx)
                        .await?
                    } else {
                        sqlx::query(
                            "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
                        )
                        .bind(scope_str)
                        .bind(&scope_id)
                        .bind(&key)
                        .execute(&mut *tx)
                        .await?
                    };
                    if expected_version.is_some() && res.rows_affected() == 0 {
                        tx.rollback().await?;
                        return Err(StateError::Core(CoreError::ConflictStaleVersion {
                            expected: expected_version.unwrap_or(0),
                            actual: 0,
                        }));
                    }
                    deleted_keys.push(key);
                }
            }
        }
        tx.commit().await?;
        Ok(StateTxResult {
            results,
            deleted_keys,
        })
    }

    async fn list_state_conflicts(
        &self,
        workflow_id: Option<WorkflowId>,
        _scope: Option<StateScope>,
        _scope_id: Option<String>,
        _key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        let rows =
            match workflow_id {
                Some(wf) => sqlx::query(
                    "SELECT * FROM state_conflicts WHERE workflow_id = $1 ORDER BY created_at DESC",
                )
                .bind(wf.as_uuid().to_string())
                .fetch_all(&self.pool)
                .await?,
                None => {
                    sqlx::query("SELECT * FROM state_conflicts ORDER BY created_at DESC")
                        .fetch_all(&self.pool)
                        .await?
                }
            };
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredStateConflict {
                conflict_id: parse_uuid_str(&r.try_get::<String, _>("conflict_id")?)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("task_id")?)?),
                attempt_epoch: AttemptEpoch::new(r.try_get::<i64, _>("attempt_epoch")? as u64),
                scope: str_to_scope(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                policy: str_to_conflict_policy(&r.try_get::<String, _>("policy")?),
                expected_version: r.try_get::<i64, _>("expected_version")? as u64,
                current_version: r.try_get::<i64, _>("current_version")? as u64,
                resolution_status: r.try_get("resolution_status")?,
                detail: serde_json::from_str(&r.try_get::<String, _>("detail_json")?)?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn acquire_lease(&self, params: AcquireLeaseParams) -> Result<StoredLease, StateError> {
        let holder = self
            .get_task(params.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("lease holder task not found".to_string()))?;
        holder.record.attempt_epoch.verify(params.attempt_epoch)?;

        let mut tx = self.pool.begin().await?;
        let existing_row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?;
        let existing_rec = existing_row
            .as_ref()
            .map(row_to_lease)
            .transpose()?
            .map(|l| LeaseRecord {
                resource_key: l.resource_key,
                workflow_id: l.workflow_id,
                holder_task_id: l.holder_task_id,
                attempt_epoch: l.attempt_epoch,
                fencing_token: l.fencing_token,
                acquired_at: l.acquired_at,
                expires_at: l.expires_at,
            });
        let _next_hint = can_acquire_lease(
            existing_rec.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;

        let token_row = sqlx::query(
            "INSERT INTO lease_tokens (resource_key, last_fencing_token) VALUES ($1, 1) \
             ON CONFLICT (resource_key) DO UPDATE SET last_fencing_token = lease_tokens.last_fencing_token + 1 \
             RETURNING last_fencing_token",
        )
        .bind(&params.resource_key)
        .fetch_one(&mut *tx)
        .await?;
        let token = token_row.try_get::<i64, _>("last_fencing_token")? as u64;
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        sqlx::query(
            "INSERT INTO leases (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (resource_key) DO UPDATE SET \
               workflow_id = EXCLUDED.workflow_id, \
               holder_task_id = EXCLUDED.holder_task_id, \
               attempt_epoch = EXCLUDED.attempt_epoch, \
               fencing_token = EXCLUDED.fencing_token, \
               acquired_at = EXCLUDED.acquired_at, \
               expires_at = EXCLUDED.expires_at",
        )
        .bind(&params.resource_key)
        .bind(holder.record.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(token as i64)
        .bind(format_ts(params.now)?)
        .bind(format_ts(expires_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(StoredLease {
            resource_key: params.resource_key,
            workflow_id: holder.record.workflow_id,
            holder_task_id: params.task_id,
            attempt_epoch: params.attempt_epoch,
            fencing_token: token,
            acquired_at: params.now,
            expires_at,
        })
    }

    async fn renew_lease(&self, params: RenewLeaseParams) -> Result<StoredLease, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::Core(CoreError::LeaseNotHeld {
                    resource_key: params.resource_key.clone(),
                    reason: "lease does not exist".to_string(),
                })
            })?;
        let mut lease = row_to_lease(&row)?;
        let rec = LeaseRecord {
            resource_key: lease.resource_key.clone(),
            workflow_id: lease.workflow_id,
            holder_task_id: lease.holder_task_id,
            attempt_epoch: lease.attempt_epoch,
            fencing_token: lease.fencing_token,
            acquired_at: lease.acquired_at,
            expires_at: lease.expires_at,
        };
        validate_lease_owner(
            Some(&rec),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);
        sqlx::query("UPDATE leases SET expires_at = $1 WHERE resource_key = $2")
            .bind(format_ts(expires_at)?)
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        lease.expires_at = expires_at;
        Ok(lease)
    }

    async fn release_lease(&self, params: ReleaseLeaseParams) -> Result<(), StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(r) = row {
            let lease = row_to_lease(&r)?;
            let rec = LeaseRecord {
                resource_key: lease.resource_key.clone(),
                workflow_id: lease.workflow_id,
                holder_task_id: lease.holder_task_id,
                attempt_epoch: lease.attempt_epoch,
                fencing_token: lease.fencing_token,
                acquired_at: lease.acquired_at,
                expires_at: lease.expires_at,
            };
            validate_lease_owner(
                Some(&rec),
                &params.resource_key,
                params.task_id,
                params.attempt_epoch,
                params.now,
            )?;
            sqlx::query("DELETE FROM leases WHERE resource_key = $1")
                .bind(&params.resource_key)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn list_leases(&self) -> Result<Vec<StoredLease>, StateError> {
        let rows = sqlx::query("SELECT * FROM leases ORDER BY resource_key ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_lease).collect()
    }

    async fn reap_expired_and_dead_leases(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        let res = sqlx::query("DELETE FROM leases WHERE expires_at <= $1")
            .bind(format_ts(now)?)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() as usize)
    }

    async fn send_mailbox_message(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError> {
        validate_mailbox_or_topic_name(&params.recipient_mailbox, "mailbox")?;
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        let sender = self
            .get_task(params.sender_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("sender task not found".to_string()))?;
        sender.record.attempt_epoch.verify(params.sender_epoch)?;

        let window_start =
            params.now - TimeDuration::seconds(self.config.mailbox_rate_limit_window_secs);
        let recent_rows = sqlx::query(
            "SELECT created_at FROM mailbox_messages \
             WHERE workflow_id = $1 AND recipient_mailbox = $2 AND created_at >= $3",
        )
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(format_ts(window_start)?)
        .fetch_all(&self.pool)
        .await?;
        let mut recent_ts = Vec::with_capacity(recent_rows.len());
        for rr in recent_rows {
            recent_ts.push(parse_ts(&rr.try_get::<String, _>("created_at")?)?);
        }
        check_mailbox_rate_limit(
            &params.recipient_mailbox,
            &recent_ts,
            self.config.mailbox_rate_limit_max,
            self.config.mailbox_rate_limit_window_secs,
            params.now,
        )?;

        let msg_id = MessageId::from_uuid(Uuid::new_v4());
        let pref = PayloadRef::Inline {
            media_type: "application/json".to_string(),
            body: serde_json::to_string(&params.payload)?,
        };
        let expires_at = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64));
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO mailbox_messages \
             (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type, \
              schema_version, payload_ref_json, taint_state_json, idempotency_key, delivery_attempts, \
              max_deliveries, status, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, NULL, $5, $6, $7, $8, $9, 0, $10, 'pending', $11, $12)",
        )
        .bind(msg_id.as_uuid().to_string())
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(params.sender_task_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(&params.message_type)
        .bind(params.schema_version as i32)
        .bind(serde_json::to_string(&pref)?)
        .bind(serde_json::to_string(&sender.taint_state)?)
        .bind(params.idempotency_key.as_ref().map(IdempotencyKey::as_str))
        .bind(params.max_deliveries as i32)
        .bind(format_ts(params.now)?)
        .bind(expires_at.map(format_ts).transpose()?)
        .execute(&mut *tx)
        .await?;
        Self::notify_wakeup_tx(&mut tx, "mailbox_message", Some(sender.record.workflow_id)).await;
        tx.commit().await?;

        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1")
            .bind(msg_id.as_uuid().to_string())
            .fetch_one(&self.pool)
            .await?;
        row_to_mailbox_message(&row)
    }

    async fn subscribe_topic(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;
        let wf_id = match params.workflow_id {
            Some(w) => w,
            None => {
                let tid = params.task_id.ok_or_else(|| {
                    StateError::InvalidState(
                        "subscribe_topic requires workflow_id or task_id".to_string(),
                    )
                })?;
                self.get_task(tid)
                    .await?
                    .ok_or_else(|| StateError::NotFound("subscriber task not found".to_string()))?
                    .record
                    .workflow_id
            }
        };
        let now_str = format_ts(params.now)?;
        sqlx::query(
            "INSERT INTO topic_subscriptions (workflow_id, topic, mailbox_id, created_at) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(StoredTopicSubscription {
            workflow_id: wf_id,
            topic: params.topic,
            mailbox_id: params.mailbox_id,
            created_at: params.now,
        })
    }

    async fn unsubscribe_topic(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError> {
        sqlx::query(
            "DELETE FROM topic_subscriptions WHERE workflow_id = $1 AND topic = $2 AND mailbox_id = $3",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(topic)
        .bind(mailbox_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list_topic_subscriptions(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError> {
        let rows = sqlx::query(
            "SELECT * FROM topic_subscriptions WHERE workflow_id = $1 ORDER BY topic ASC, mailbox_id ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredTopicSubscription {
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                topic: r.try_get("topic")?,
                mailbox_id: r.try_get("mailbox_id")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn publish_topic_message(
        &self,
        params: PublishTopicMessageParams,
    ) -> Result<Vec<MessageId>, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        let sender = self
            .get_task(params.sender_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("publisher task not found".to_string()))?;
        let subs = self
            .list_topic_subscriptions(sender.record.workflow_id)
            .await?;
        let mut ids = Vec::new();
        for s in subs.into_iter().filter(|s| s.topic == params.topic) {
            let sent = self
                .send_mailbox_message(SendMailboxMessageParams {
                    sender_task_id: params.sender_task_id,
                    sender_epoch: params.sender_epoch,
                    recipient_mailbox: s.mailbox_id,
                    message_type: params.message_type.clone(),
                    schema_version: params.schema_version,
                    payload: params.payload.clone(),
                    payload_schema: params.payload_schema.clone(),
                    idempotency_key: None,
                    max_deliveries: params.max_deliveries,
                    ttl_seconds: params.ttl_seconds,
                    now: params.now,
                })
                .await?;
            ids.push(sent.message_id);
        }
        Ok(ids)
    }

    async fn receive_mailbox_messages(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let wf_id = match params.workflow_id {
            Some(w) => w,
            None => {
                self.get_task(params.reader_task_id)
                    .await?
                    .ok_or_else(|| StateError::NotFound("reader task not found".to_string()))?
                    .record
                    .workflow_id
            }
        };
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT * FROM mailbox_messages \
             WHERE workflow_id = $1 AND recipient_mailbox = $2 AND status = 'pending' \
             ORDER BY created_at ASC \
             LIMIT $3 \
             FOR UPDATE SKIP LOCKED",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.mailbox_id)
        .bind(params.limit.max(1) as i64)
        .fetch_all(&mut *tx)
        .await?;

        let mut delivered = Vec::with_capacity(rows.len());
        for r in rows {
            let mut msg = row_to_mailbox_message(&r)?;
            let next_attempts = msg.delivery_attempts + 1;
            sqlx::query(
                "UPDATE mailbox_messages SET status = 'delivered', delivery_attempts = $1 WHERE message_id = $2",
            )
            .bind(next_attempts as i32)
            .bind(msg.message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            msg.status = MessageStatus::Delivered;
            msg.delivery_attempts = next_attempts;
            delivered.push(msg);
        }
        tx.commit().await?;
        Ok(delivered)
    }

    async fn ack_mailbox_message(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        sqlx::query(
            "UPDATE mailbox_messages SET status = 'acked', acked_at = $1 WHERE message_id = $2",
        )
        .bind(format_ts(now)?)
        .bind(message_id.as_uuid().to_string())
        .execute(&self.pool)
        .await?;
        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1")
            .bind(message_id.as_uuid().to_string())
            .fetch_one(&self.pool)
            .await?;
        row_to_mailbox_message(&row)
    }

    async fn nack_mailbox_message(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        reason: String,
        _now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1 FOR UPDATE")
            .bind(message_id.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
        let mut msg = row_to_mailbox_message(&row)?;
        if msg.delivery_attempts >= msg.max_deliveries {
            sqlx::query(
                "UPDATE mailbox_messages SET status = 'dead_lettered', dlq_reason = $1 WHERE message_id = $2",
            )
            .bind(&reason)
            .bind(message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            msg.status = MessageStatus::DeadLettered;
            msg.dlq_reason = Some(reason);
        } else {
            sqlx::query("UPDATE mailbox_messages SET status = 'pending' WHERE message_id = $1")
                .bind(message_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            msg.status = MessageStatus::Pending;
        }
        tx.commit().await?;
        Ok(msg)
    }

    async fn list_dlq_messages(
        &self,
        workflow_id: Option<WorkflowId>,
        _mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let rows = match workflow_id {
            Some(wf) => {
                sqlx::query(
                    "SELECT * FROM mailbox_messages WHERE workflow_id = $1 AND status IN ('dead_lettered', 'expired') ORDER BY created_at DESC",
                )
                .bind(wf.as_uuid().to_string())
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT * FROM mailbox_messages WHERE status IN ('dead_lettered', 'expired') ORDER BY created_at DESC",
                )
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(row_to_mailbox_message).collect()
    }

    async fn reap_expired_messages(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        let res = sqlx::query(
            "UPDATE mailbox_messages SET status = 'expired', dlq_reason = 'ttl_expired' \
             WHERE status IN ('pending', 'delivered') AND expires_at IS NOT NULL AND expires_at <= $1",
        )
        .bind(format_ts(now)?)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() as usize)
    }

    async fn set_workflow_supervision_policy(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        sqlx::query(
            "UPDATE workflows SET supervision_policy_json = $1, updated_at = $2 WHERE workflow_id = $3",
        )
        .bind(serde_json::to_string(&policy)?)
        .bind(format_ts(now)?)
        .bind(workflow_id.as_uuid().to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn apply_task_failure_supervision(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        _failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        let task = self
            .get_task(failed_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("failed task not found".to_string()))?;
        if let Some(ep) = presented_epoch {
            task.record.attempt_epoch.verify(ep)?;
        }
        let wf_row =
            sqlx::query("SELECT supervision_policy_json FROM workflows WHERE workflow_id = $1")
                .bind(task.record.workflow_id.as_uuid().to_string())
                .fetch_one(&self.pool)
                .await?;
        let policy: SupervisionPolicy =
            serde_json::from_str(&wf_row.try_get::<String, _>("supervision_policy_json")?)?;
        let decision = evaluate_supervision(
            policy,
            failed_task_id,
            false,
            task.supervision_restarts,
            &[],
            &[],
        );
        let now_str = format_ts(now)?;
        let final_state = match decision {
            SupervisionDecision::RestartTasks { .. } => {
                sqlx::query(
                    "UPDATE tasks SET status = 'queued', supervision_restarts = supervision_restarts + 1, updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&self.pool)
                .await?;
                TaskState::Queued
            }
            SupervisionDecision::EscalatePaused { .. } => {
                sqlx::query(
                    "UPDATE tasks SET status = 'paused', updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&self.pool)
                .await?;
                TaskState::Paused
            }
            _ => {
                sqlx::query(
                    "UPDATE tasks SET status = 'failed', updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&self.pool)
                .await?;
                TaskState::Failed
            }
        };
        Ok(SupervisionOutcome {
            decision,
            workflow_id: task.record.workflow_id,
            task_final_state: final_state,
        })
    }

    async fn register_model(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO models \
             (model_id, provider, display_name, capabilities_json, context_window_tokens, \
              cost_tier, input_nano_usd_per_token, output_nano_usd_per_token, expected_latency_ms, \
              health, enabled, upstream_model_id, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
             ON CONFLICT (model_id) DO UPDATE SET \
               provider = EXCLUDED.provider, \
               display_name = EXCLUDED.display_name, \
               capabilities_json = EXCLUDED.capabilities_json, \
               context_window_tokens = EXCLUDED.context_window_tokens, \
               cost_tier = EXCLUDED.cost_tier, \
               input_nano_usd_per_token = EXCLUDED.input_nano_usd_per_token, \
               output_nano_usd_per_token = EXCLUDED.output_nano_usd_per_token, \
               expected_latency_ms = EXCLUDED.expected_latency_ms, \
               health = EXCLUDED.health, \
               enabled = EXCLUDED.enabled, \
               upstream_model_id = EXCLUDED.upstream_model_id, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(&spec.model_id)
        .bind(&spec.provider)
        .bind(&spec.display_name)
        .bind(serde_json::to_string(&spec.capabilities)?)
        .bind(spec.context_window_tokens as i32)
        .bind(model_tier_to_str(spec.cost_tier))
        .bind(spec.input_nano_usd_per_token as i64)
        .bind(spec.output_nano_usd_per_token as i64)
        .bind(spec.expected_latency_ms as i32)
        .bind(model_health_to_str(spec.health))
        .bind(i32::from(spec.enabled))
        .bind(&spec.upstream_model_id)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(StoredModel {
            spec: spec.clone(),
            updated_at: now,
        })
    }

    async fn list_models(&self) -> Result<Vec<StoredModel>, StateError> {
        let rows = sqlx::query("SELECT * FROM models ORDER BY model_id ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_model).collect()
    }

    async fn get_model(&self, model_id: &str) -> Result<Option<StoredModel>, StateError> {
        let row = sqlx::query("SELECT * FROM models WHERE model_id = $1")
            .bind(model_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_model).transpose()
    }

    async fn set_model_health(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        sqlx::query("UPDATE models SET health = $1, updated_at = $2 WHERE model_id = $3")
            .bind(model_health_to_str(health))
            .bind(format_ts(now)?)
            .bind(model_id)
            .execute(&self.pool)
            .await?;
        self.get_model(model_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("model '{model_id}' not found")))
    }

    async fn get_cached_llm_response(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError> {
        let row = sqlx::query(
            "SELECT * FROM llm_response_cache WHERE cache_key = $1 AND expires_at > $2",
        )
        .bind(cache_key.as_str())
        .bind(format_ts(now)?)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        sqlx::query("UPDATE llm_response_cache SET hit_count = hit_count + 1 WHERE cache_key = $1")
            .bind(cache_key.as_str())
            .execute(&self.pool)
            .await?;
        Ok(Some(CachedLlmResponse {
            cache_key: cache_key.clone(),
            model_id: r.try_get("model_id")?,
            provider: r.try_get("provider")?,
            response_json: serde_json::from_str(&r.try_get::<String, _>("response_json")?)?,
            input_tokens: r.try_get::<i64, _>("input_tokens")? as u64,
            output_tokens: r.try_get::<i64, _>("output_tokens")? as u64,
            saved_cost_nano_usd: r.try_get::<i64, _>("saved_cost_nano_usd")? as u64,
            hit_count: (r.try_get::<i64, _>("hit_count")? + 1) as u64,
            created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            expires_at: parse_ts(&r.try_get::<String, _>("expires_at")?)?,
        }))
    }

    async fn put_cached_llm_response(&self, params: PutCachedLlmParams) -> Result<(), StateError> {
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);
        sqlx::query(
            "INSERT INTO llm_response_cache \
             (cache_key, model_id, provider, response_json, input_tokens, output_tokens, \
              saved_cost_nano_usd, hit_count, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, $9) \
             ON CONFLICT (cache_key) DO UPDATE SET \
               response_json = EXCLUDED.response_json, \
               expires_at = EXCLUDED.expires_at",
        )
        .bind(params.cache_key.as_str())
        .bind(&params.model_id)
        .bind(&params.provider)
        .bind(serde_json::to_string(&params.response_json)?)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.saved_cost_nano_usd as i64)
        .bind(format_ts(params.now)?)
        .bind(format_ts(expires_at)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn save_execution_plan(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let now_str = format_ts(params.now)?;
        sqlx::query(
            "INSERT INTO execution_plans \
             (plan_id, workflow_id, goal, plan_version, schema_version, planner_model_id, \
              planner_config_json, capability_ceiling_json, plan_json, status, replan_count, \
              rejection_reason, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .bind(params.plan.workflow_id.as_uuid().to_string())
        .bind(&params.plan.goal)
        .bind(params.plan.plan_version as i32)
        .bind(params.plan.schema_version as i32)
        .bind(&params.plan.planner_model_id)
        .bind(serde_json::to_string(&params.planner_config)?)
        .bind(serde_json::to_string(&params.capability_ceiling)?)
        .bind(serde_json::to_string(&params.plan)?)
        .bind(plan_status_to_str(params.plan.status))
        .bind(params.plan.replan_count as i32)
        .bind(&params.plan.rejection_reason)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(StoredExecutionPlan {
            plan: params.plan,
            planner_config: params.planner_config,
            capability_ceiling: params.capability_ceiling,
            updated_at: params.now,
        })
    }

    async fn record_plan_revision(
        &self,
        params: RecordPlanRevisionParams,
    ) -> Result<StoredPlanRevision, StateError> {
        sqlx::query(
            "INSERT INTO plan_revisions \
             (revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(params.revision_id.to_string())
        .bind(params.plan_id.as_uuid().to_string())
        .bind(params.plan_version as i32)
        .bind(&params.planner_model_id)
        .bind(plan_status_to_str(params.status))
        .bind(serde_json::to_string(&params.plan)?)
        .bind(&params.reason)
        .bind(format_ts(params.now)?)
        .execute(&self.pool)
        .await?;
        Ok(StoredPlanRevision {
            revision_id: params.revision_id,
            plan_id: params.plan_id,
            plan_version: params.plan_version,
            planner_model_id: params.planner_model_id,
            status: params.status,
            plan: params.plan,
            reason: params.reason,
            created_at: params.now,
        })
    }

    async fn get_execution_plan(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<StoredExecutionPlan>, StateError> {
        let row = sqlx::query("SELECT * FROM execution_plans WHERE plan_id = $1")
            .bind(plan_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            Ok(StoredExecutionPlan {
                plan: serde_json::from_str::<ExecutionPlan>(&r.try_get::<String, _>("plan_json")?)?,
                planner_config: serde_json::from_str::<PlannerConfig>(
                    &r.try_get::<String, _>("planner_config_json")?,
                )?,
                capability_ceiling: serde_json::from_str(
                    &r.try_get::<String, _>("capability_ceiling_json")?,
                )?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            })
        })
        .transpose()
    }

    async fn list_execution_plans(&self) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let rows = sqlx::query("SELECT * FROM execution_plans ORDER BY updated_at DESC")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredExecutionPlan {
                plan: serde_json::from_str(&r.try_get::<String, _>("plan_json")?)?,
                planner_config: serde_json::from_str(
                    &r.try_get::<String, _>("planner_config_json")?,
                )?,
                capability_ceiling: serde_json::from_str(
                    &r.try_get::<String, _>("capability_ceiling_json")?,
                )?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            });
        }
        Ok(out)
    }

    async fn update_execution_plan(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        sqlx::query(
            "UPDATE execution_plans SET plan_version = $1, status = $2, replan_count = $3, \
             rejection_reason = $4, plan_json = $5, updated_at = $6 WHERE plan_id = $7",
        )
        .bind(params.plan.plan_version as i32)
        .bind(plan_status_to_str(params.plan.status))
        .bind(params.plan.replan_count as i32)
        .bind(&params.plan.rejection_reason)
        .bind(serde_json::to_string(&params.plan)?)
        .bind(format_ts(params.now)?)
        .bind(params.plan.plan_id.as_uuid().to_string())
        .execute(&self.pool)
        .await?;
        self.get_execution_plan(params.plan.plan_id)
            .await?
            .ok_or_else(|| StateError::NotFound("execution plan missing".to_string()))
    }

    async fn list_plan_revisions(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError> {
        let rows = sqlx::query(
            "SELECT * FROM plan_revisions WHERE plan_id = $1 ORDER BY plan_version ASC, created_at ASC",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let plan: ExecutionPlan = serde_json::from_str(&r.try_get::<String, _>("plan_json")?)?;
            out.push(StoredPlanRevision {
                revision_id: parse_uuid_str(&r.try_get::<String, _>("revision_id")?)?,
                plan_id: PlanId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("plan_id")?)?),
                plan_version: r.try_get::<i32, _>("plan_version")? as u32,
                planner_model_id: r.try_get("planner_model_id")?,
                status: plan.status,
                plan,
                reason: r.try_get("reason")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn workflow_outcome_unknown_effect(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError> {
        let row = sqlx::query(
            "SELECT e.effect_id FROM effects e \
             JOIN tasks t ON t.task_id = e.task_id \
             WHERE t.workflow_id = $1 AND e.status = 'outcome_unknown' \
             LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| parse_uuid_str(&r.try_get::<String, _>("effect_id")?).map(EffectId::from_uuid))
            .transpose()
    }

    async fn save_context_bundle(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError> {
        let b = params.bundle;
        sqlx::query(
            "INSERT INTO context_bundles \
             (bundle_id, workflow_id, target_task_id, target_model_id, context_digest, \
              bundle_json, taint_state_json, inline_bytes, omitted_bytes, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(b.bundle_id.as_uuid().to_string())
        .bind(b.workflow_id.as_uuid().to_string())
        .bind(b.target_task_id.as_uuid().to_string())
        .bind(&b.target_model_id)
        .bind(b.context_digest.as_str())
        .bind(serde_json::to_string(&b)?)
        .bind(serde_json::to_string(&b.merged_taint)?)
        .bind(b.total_inline_bytes as i64)
        .bind(b.omitted_raw_history_bytes as i64)
        .bind(format_ts(b.created_at)?)
        .execute(&self.pool)
        .await?;
        Ok(b)
    }

    async fn get_context_bundle(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError> {
        let row = sqlx::query("SELECT bundle_json FROM context_bundles WHERE bundle_id = $1")
            .bind(bundle_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            serde_json::from_str(&r.try_get::<String, _>("bundle_json")?)
                .map_err(StateError::Serialization)
        })
        .transpose()
    }

    async fn list_context_bundles_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        let rows = sqlx::query(
            "SELECT bundle_json FROM context_bundles WHERE workflow_id = $1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                serde_json::from_str(&r.try_get::<String, _>("bundle_json")?)
                    .map_err(StateError::Serialization)
            })
            .collect()
    }

    async fn record_verification(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError> {
        let verdict_str = serde_json::to_value(params.verdict)?
            .as_str()
            .unwrap_or("failed")
            .to_string();
        sqlx::query(
            "INSERT INTO verifications \
             (verification_id, workflow_id, plan_id, task_id, verdict, policy_json, \
              outcomes_json, remediation_count, verifier_model_id, detail, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(params.verification_id.as_uuid().to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.plan_id.map(|p| p.as_uuid().to_string()))
        .bind(params.task_id.map(|t| t.as_uuid().to_string()))
        .bind(verdict_str)
        .bind(serde_json::to_string(&params.policy)?)
        .bind(serde_json::to_string(&params.outcomes)?)
        .bind(params.remediation_count as i32)
        .bind(&params.verifier_model_id)
        .bind(&params.detail)
        .bind(format_ts(params.created_at)?)
        .execute(&self.pool)
        .await?;
        self.get_verification(params.verification_id)
            .await?
            .ok_or_else(|| StateError::NotFound("recorded verification missing".to_string()))
    }

    async fn get_verification(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<StoredVerification>, StateError> {
        let row = sqlx::query("SELECT * FROM verifications WHERE verification_id = $1")
            .bind(verification_id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            Ok(StoredVerification {
                verification_id: VerificationId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("verification_id")?,
                )?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                plan_id: r
                    .try_get::<Option<String>, _>("plan_id")?
                    .map(|s| parse_uuid_str(&s).map(PlanId::from_uuid))
                    .transpose()?,
                task_id: r
                    .try_get::<Option<String>, _>("task_id")?
                    .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                    .transpose()?,
                verdict: serde_json::from_value(json!(r.try_get::<String, _>("verdict")?))?,
                policy: serde_json::from_str(&r.try_get::<String, _>("policy_json")?)?,
                outcomes: serde_json::from_str(&r.try_get::<String, _>("outcomes_json")?)?,
                remediation_count: r.try_get::<i32, _>("remediation_count")? as u32,
                verifier_model_id: r.try_get("verifier_model_id")?,
                detail: r.try_get("detail")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            })
        })
        .transpose()
    }

    async fn list_verifications_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError> {
        let rows = sqlx::query(
            "SELECT * FROM verifications WHERE workflow_id = $1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredVerification {
                verification_id: VerificationId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("verification_id")?,
                )?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                plan_id: r
                    .try_get::<Option<String>, _>("plan_id")?
                    .map(|s| parse_uuid_str(&s).map(PlanId::from_uuid))
                    .transpose()?,
                task_id: r
                    .try_get::<Option<String>, _>("task_id")?
                    .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                    .transpose()?,
                verdict: serde_json::from_value(json!(r.try_get::<String, _>("verdict")?))?,
                policy: serde_json::from_str(&r.try_get::<String, _>("policy_json")?)?,
                outcomes: serde_json::from_str(&r.try_get::<String, _>("outcomes_json")?)?,
                remediation_count: r.try_get::<i32, _>("remediation_count")? as u32,
                verifier_model_id: r.try_get("verifier_model_id")?,
                detail: r.try_get("detail")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn create_tenant(
        &self,
        tenant: &orbit_core::TenantRecord,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let status_str = serde_json::to_value(tenant.status)?
            .as_str()
            .unwrap_or("active")
            .to_string();
        let quota_json = serde_json::to_string(&tenant.quota)?;
        let created_str = format_ts(tenant.created_at)?;
        sqlx::query(
            "INSERT INTO tenants (tenant_id, display_name, status, quota_json, created_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(tenant.tenant_id.as_str())
        .bind(&tenant.display_name)
        .bind(&status_str)
        .bind(&quota_json)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(tenant.clone())
    }

    async fn get_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Option<orbit_core::TenantRecord>, StateError> {
        let row = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at
             FROM tenants WHERE tenant_id = $1",
        )
        .bind(tenant_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_pg_tenant).transpose()
    }

    async fn list_tenants(&self) -> Result<Vec<orbit_core::TenantRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at
             FROM tenants ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_pg_tenant).collect()
    }

    async fn update_tenant_status(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: orbit_core::TenantStatus,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let status_str = serde_json::to_value(status)?
            .as_str()
            .unwrap_or("active")
            .to_string();
        let res = sqlx::query("UPDATE tenants SET status = $1 WHERE tenant_id = $2")
            .bind(&status_str)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::Core(orbit_core::CoreError::TenantNotFound {
                tenant_id: tenant_id.to_string(),
            }));
        }
        tx.commit().await?;
        self.get_tenant(tenant_id).await?.ok_or_else(|| {
            StateError::Core(orbit_core::CoreError::TenantNotFound {
                tenant_id: tenant_id.to_string(),
            })
        })
    }

    async fn create_api_key(
        &self,
        params: crate::store::CreateApiKeyParams,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.pool.begin().await?;
        let roles_json = serde_json::to_string(&params.roles)?;
        let expires_str = params.expires_at.map(format_ts).transpose()?;
        let created_str = format_ts(params.created_at)?;
        sqlx::query(
            "INSERT INTO api_keys (
                key_id, tenant_id, name, key_prefix, key_hash_sha256,
                roles_json, expires_at, revoked_at, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, $8)",
        )
        .bind(params.key_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(&params.name)
        .bind(&params.key_prefix)
        .bind(&params.key_hash_sha256)
        .bind(&roles_json)
        .bind(expires_str)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(crate::store::StoredApiKey {
            key_id: params.key_id,
            tenant_id: params.tenant_id,
            name: params.name,
            key_prefix: params.key_prefix,
            key_hash_sha256: params.key_hash_sha256,
            roles: params.roles,
            expires_at: params.expires_at,
            revoked_at: None,
            created_at: params.created_at,
        })
    }

    async fn lookup_api_key_by_hash(
        &self,
        key_hash_sha256: &str,
    ) -> Result<Option<crate::store::StoredApiKey>, StateError> {
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, key_prefix, key_hash_sha256,
                    roles_json, expires_at, revoked_at, created_at
             FROM api_keys WHERE key_hash_sha256 = $1",
        )
        .bind(key_hash_sha256)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_pg_api_key).transpose()
    }

    async fn list_api_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredApiKey>, StateError> {
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, key_prefix, key_hash_sha256,
                    roles_json, expires_at, revoked_at, created_at
             FROM api_keys WHERE tenant_id = $1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_pg_api_key).collect()
    }

    async fn revoke_api_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        revoked_at: OffsetDateTime,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.pool.begin().await?;
        let revoked_str = format_ts(revoked_at)?;
        let res = sqlx::query(
            "UPDATE api_keys SET revoked_at = COALESCE(revoked_at, $1)
             WHERE key_id = $2 AND tenant_id = $3",
        )
        .bind(&revoked_str)
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("api_key {key_id}")));
        }
        tx.commit().await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, key_prefix, key_hash_sha256,
                    roles_json, expires_at, revoked_at, created_at
             FROM api_keys WHERE key_id = $1 AND tenant_id = $2",
        )
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .fetch_one(&self.pool)
        .await?;
        row_to_pg_api_key(&row)
    }

    async fn set_agent_tenant(
        &self,
        agent_id: AgentId,
        version: &str,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE agents SET tenant_id = $1 WHERE agent_id = $2 AND version = $3")
            .bind(tenant_id.as_str())
            .bind(agent_id.as_uuid().to_string())
            .bind(version)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_agent_tenant(
        &self,
        agent_id: AgentId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT tenant_id FROM agents WHERE agent_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(agent_id.as_uuid().to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(orbit_core::TenantId::new)
            .transpose()
            .map_err(StateError::Core)
    }

    async fn list_agents_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE tenant_id = $1 ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_agent).collect()
    }

    async fn set_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE workflows SET tenant_id = $1 WHERE workflow_id = $2")
            .bind(tenant_id.as_str())
            .bind(workflow_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_task_tenant(
        &self,
        task_id: TaskId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE tasks SET tenant_id = $1 WHERE task_id = $2")
            .bind(tenant_id.as_str())
            .bind(task_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_task_tenant(
        &self,
        task_id: TaskId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM tasks WHERE task_id = $1")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&self.pool)
                .await?;
        row.map(orbit_core::TenantId::new)
            .transpose()
            .map_err(StateError::Core)
    }

    async fn list_tasks_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: Option<TaskState>,
        limit: u32,
    ) -> Result<Vec<StoredTask>, StateError> {
        let rows = if let Some(st) = status {
            let status_str = serde_json::to_value(st)?
                .as_str()
                .unwrap_or("created")
                .to_string();
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = $1 AND status = $2
                 ORDER BY created_at DESC LIMIT $3",
            )
            .bind(tenant_id.as_str())
            .bind(status_str)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = $1
                 ORDER BY created_at DESC LIMIT $2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?
        };
        rows.iter().map(row_to_stored_task).collect()
    }

    async fn set_plan_tenant(
        &self,
        plan_id: PlanId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE execution_plans SET tenant_id = $1 WHERE plan_id = $2")
            .bind(tenant_id.as_str())
            .bind(plan_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_tool_tenant(
        &self,
        tool_id: ToolId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        sqlx::query("UPDATE tools SET tenant_id = $1 WHERE tool_id = $2")
            .bind(tenant_id.as_str())
            .bind(tool_id.as_uuid().to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_tools_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<ToolSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE tenant_id = $1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_tool).collect()
    }

    async fn record_tenant_event(
        &self,
        tenant_id: &orbit_core::TenantId,
        params: RecordEventParams,
    ) -> Result<(), StateError> {
        self.record_event(params).await?;
        sqlx::query(
            "UPDATE events SET tenant_id = $1 WHERE seq_id = (SELECT MAX(seq_id) FROM events)",
        )
        .bind(tenant_id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn export_audit_events(
        &self,
        tenant_id: &orbit_core::TenantId,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = if let Some(since_ts) = since {
            let since_str = format_ts(since_ts)?;
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = $1 AND ts >= $2
                 ORDER BY seq_id ASC LIMIT $3",
            )
            .bind(tenant_id.as_str())
            .bind(since_str)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = $1
                 ORDER BY seq_id ASC LIMIT $2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?
        };
        rows.iter().map(row_to_event).collect()
    }

    async fn list_events_after_seq(
        &self,
        tenant_id: &orbit_core::TenantId,
        after_seq_id: i64,
        workflow_id: Option<WorkflowId>,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
             FROM events
             WHERE tenant_id = $1
               AND seq_id > $2
               AND ($3::text IS NULL OR workflow_id = $3)
               AND ($4::text IS NULL OR task_id = $4)
             ORDER BY seq_id ASC
             LIMIT $5",
        )
        .bind(tenant_id.as_str())
        .bind(after_seq_id)
        .bind(workflow_id.map(|w| w.as_uuid().to_string()))
        .bind(task_id.map(|t| t.as_uuid().to_string()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_event).collect()
    }

    async fn list_pending_outcome_unknown_effects_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT e.effect_id, e.task_id, e.attempt_epoch, e.capability_json, e.idempotency_key,
                    e.request_digest, e.status, e.receipt_ref_json, e.resolution_json, e.updated_at
             FROM effects e
             INNER JOIN tasks t ON t.task_id = e.task_id
             WHERE t.tenant_id = $1 AND e.status = 'outcome_unknown'
             ORDER BY e.updated_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_effect).collect()
    }

    async fn upsert_provider(
        &self,
        tenant_id: &orbit_core::TenantId,
        spec: &orbit_core::ProviderSpec,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredProvider, StateError> {
        orbit_core::validate_provider_spec(spec)?;
        let now_str = format_ts(now)?;
        let auth_json = serde_json::to_string(&spec.auth_scheme)?;
        let headers_json = serde_json::to_string(&spec.default_headers)?;
        let quirks_json = serde_json::to_string(&spec.quirks)?;
        let protocol_str = serde_json::to_value(spec.protocol)?
            .as_str()
            .unwrap_or("open_ai_compatible")
            .to_string();

        sqlx::query(
            "INSERT INTO providers \
             (provider_id, tenant_id, display_name, protocol, base_url, \
              auth_scheme_json, default_headers_json, quirks_json, \
              default_rpm, default_tpm, enabled, builtin, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT (provider_id) DO UPDATE SET \
               tenant_id = EXCLUDED.tenant_id, \
               display_name = EXCLUDED.display_name, \
               protocol = EXCLUDED.protocol, \
               base_url = EXCLUDED.base_url, \
               auth_scheme_json = EXCLUDED.auth_scheme_json, \
               default_headers_json = EXCLUDED.default_headers_json, \
               quirks_json = EXCLUDED.quirks_json, \
               default_rpm = EXCLUDED.default_rpm, \
               default_tpm = EXCLUDED.default_tpm, \
               enabled = EXCLUDED.enabled, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(&spec.provider_id)
        .bind(tenant_id.as_str())
        .bind(&spec.display_name)
        .bind(&protocol_str)
        .bind(&spec.base_url)
        .bind(&auth_json)
        .bind(&headers_json)
        .bind(&quirks_json)
        .bind(spec.default_rpm.map(|v| v as i32))
        .bind(spec.default_tpm.map(|v| v as i32))
        .bind(i32::from(spec.enabled))
        .bind(i32::from(spec.builtin))
        .bind(&now_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        self.get_provider(&spec.provider_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("provider '{}' missing", spec.provider_id)))
    }

    async fn get_provider(
        &self,
        provider_id: &str,
    ) -> Result<Option<crate::store::StoredProvider>, StateError> {
        let row = sqlx::query("SELECT * FROM providers WHERE provider_id = $1")
            .bind(provider_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_provider).transpose()
    }

    async fn list_providers(
        &self,
        tenant_id: Option<&orbit_core::TenantId>,
    ) -> Result<Vec<crate::store::StoredProvider>, StateError> {
        let rows = match tenant_id {
            Some(tid) => {
                sqlx::query("SELECT * FROM providers WHERE tenant_id = $1 ORDER BY provider_id ASC")
                    .bind(tid.as_str())
                    .fetch_all(&self.pool)
                    .await?
            }
            None => {
                sqlx::query("SELECT * FROM providers ORDER BY provider_id ASC")
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        rows.iter().map(row_to_provider).collect()
    }

    async fn delete_provider(&self, provider_id: &str) -> Result<bool, StateError> {
        let existing = self.get_provider(provider_id).await?;
        let Some(p) = existing else {
            return Ok(false);
        };
        if p.spec.builtin {
            return Err(StateError::InvalidState(format!(
                "cannot delete built-in provider '{provider_id}'; disable it instead"
            )));
        }
        let res = sqlx::query("DELETE FROM providers WHERE provider_id = $1 AND builtin = 0")
            .bind(provider_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_workflow_progress(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::WorkflowProgressRecord>, StateError> {
        let task_rows = sqlx::query(
            "SELECT t.task_id, t.workflow_id, t.agent_id, t.status, t.attempt_epoch, \
                    t.created_at, t.updated_at, \
                    (SELECT c.step_key FROM checkpoints c WHERE c.task_id = t.task_id \
                     ORDER BY c.created_at DESC LIMIT 1) AS latest_step \
             FROM tasks t WHERE t.tenant_id = $1 ORDER BY t.updated_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("agent_id")?,
                )?),
                state: str_to_state(&row.try_get::<String, _>("status")?)?,
                attempt_epoch: AttemptEpoch::new(
                    row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64
                ),
                worker_id: None,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
                latest_step: row.try_get("latest_step")?,
            });
        }

        let usage_rows = sqlx::query(
            "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name, \
                    u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd, \
                    u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at \
             FROM usage_records u INNER JOIN tasks t ON t.task_id = u.task_id \
             WHERE t.tenant_id = $1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i32, _>("replayed")? != 0,
                cache_hit: row.try_get::<i32, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i32, _>("fallback_used")? != 0,
                upstream_latency_ms: row.try_get::<i64, _>("upstream_latency_ms")?.max(0) as u64,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }

        Ok(crate::analytics::build_workflow_progress(
            &tasks,
            &usage,
            limit,
            OffsetDateTime::now_utc(),
        ))
    }

    async fn get_analytics_timeseries(
        &self,
        tenant_id: &orbit_core::TenantId,
        range: &str,
    ) -> Result<crate::store::AnalyticsTimeseriesData, StateError> {
        let task_rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, status, attempt_epoch, \
                    created_at, updated_at FROM tasks WHERE tenant_id = $1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("agent_id")?,
                )?),
                state: str_to_state(&row.try_get::<String, _>("status")?)?,
                attempt_epoch: AttemptEpoch::new(
                    row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64
                ),
                worker_id: None,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
                latest_step: None,
            });
        }

        let usage_rows = sqlx::query(
            "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name, \
                    u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd, \
                    u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at \
             FROM usage_records u INNER JOIN tasks t ON t.task_id = u.task_id \
             WHERE t.tenant_id = $1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i32, _>("replayed")? != 0,
                cache_hit: row.try_get::<i32, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i32, _>("fallback_used")? != 0,
                upstream_latency_ms: row.try_get::<i64, _>("upstream_latency_ms")?.max(0) as u64,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }

        let event_rows =
            sqlx::query("SELECT event_kind, ts, detail_json FROM events WHERE tenant_id = $1")
                .bind(tenant_id.as_str())
                .fetch_all(&self.pool)
                .await?;
        let mut events = Vec::with_capacity(event_rows.len());
        for row in &event_rows {
            events.push(crate::analytics::RawEventRow {
                kind: serde_json::from_value(serde_json::Value::String(
                    row.try_get("event_kind")?,
                ))?,
                ts: parse_ts(&row.try_get::<String, _>("ts")?)?,
                detail_json: row.try_get("detail_json")?,
            });
        }

        let cache_row = sqlx::query(
            "SELECT COALESCE(SUM(saved_cost_nano_usd * hit_count), 0)::BIGINT AS saved_cost, \
                    COALESCE(SUM((input_tokens + output_tokens) * hit_count), 0)::BIGINT AS saved_tokens \
             FROM llm_response_cache",
        )
        .fetch_one(&self.pool)
        .await?;
        let cache_saved_nano_usd = cache_row.try_get::<i64, _>("saved_cost")?.max(0) as u64;
        let cache_saved_tokens = cache_row.try_get::<i64, _>("saved_tokens")?.max(0) as u64;

        let ctx_row = sqlx::query(
            "SELECT COALESCE(SUM(cb.omitted_bytes), 0)::BIGINT AS omitted \
             FROM context_bundles cb INNER JOIN tasks t ON t.task_id = cb.target_task_id \
             WHERE t.tenant_id = $1",
        )
        .bind(tenant_id.as_str())
        .fetch_one(&self.pool)
        .await?;
        let context_offloaded_bytes = ctx_row.try_get::<i64, _>("omitted")?.max(0) as u64;

        Ok(crate::analytics::build_analytics_timeseries(
            range,
            &tasks,
            &usage,
            &events,
            cache_saved_nano_usd,
            cache_saved_tokens,
            context_offloaded_bytes,
            OffsetDateTime::now_utc(),
        ))
    }
}

fn row_to_provider(row: &PgRow) -> Result<crate::store::StoredProvider, StateError> {
    let protocol_str: String = row.try_get("protocol")?;
    let protocol: orbit_core::ProviderProtocol =
        serde_json::from_value(serde_json::Value::String(protocol_str))?;
    let auth_scheme: orbit_core::ProviderAuthScheme =
        serde_json::from_str(&row.try_get::<String, _>("auth_scheme_json")?)?;
    let default_headers = serde_json::from_str(&row.try_get::<String, _>("default_headers_json")?)?;
    let quirks: orbit_core::ProviderQuirks =
        serde_json::from_str(&row.try_get::<String, _>("quirks_json")?)?;
    Ok(crate::store::StoredProvider {
        spec: orbit_core::ProviderSpec {
            provider_id: row.try_get("provider_id")?,
            display_name: row.try_get("display_name")?,
            protocol,
            base_url: row.try_get("base_url")?,
            env_api_key_names: Vec::new(),
            secret_prefixes: Vec::new(),
            auth_scheme,
            default_headers,
            quirks,
            default_rpm: row
                .try_get::<Option<i32>, _>("default_rpm")?
                .and_then(|v| u32::try_from(v).ok()),
            default_tpm: row
                .try_get::<Option<i32>, _>("default_tpm")?
                .and_then(|v| u32::try_from(v).ok()),
            enabled: row.try_get::<i32, _>("enabled")? != 0,
            builtin: row.try_get::<i32, _>("builtin")? != 0,
        },
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_tenant(r: &sqlx::postgres::PgRow) -> Result<orbit_core::TenantRecord, StateError> {
    Ok(orbit_core::TenantRecord {
        tenant_id: orbit_core::TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        display_name: r.try_get("display_name")?,
        status: serde_json::from_value(json!(r.try_get::<String, _>("status")?))?,
        quota: serde_json::from_str(&r.try_get::<String, _>("quota_json")?)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_pg_api_key(r: &sqlx::postgres::PgRow) -> Result<crate::store::StoredApiKey, StateError> {
    let expires_str: Option<String> = r.try_get("expires_at")?;
    let revoked_str: Option<String> = r.try_get("revoked_at")?;
    Ok(crate::store::StoredApiKey {
        key_id: parse_uuid_str(&r.try_get::<String, _>("key_id")?)?,
        tenant_id: orbit_core::TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        name: r.try_get("name")?,
        key_prefix: r.try_get("key_prefix")?,
        key_hash_sha256: r.try_get("key_hash_sha256")?,
        roles: serde_json::from_str(&r.try_get::<String, _>("roles_json")?)?,
        expires_at: expires_str.as_deref().map(parse_ts).transpose()?,
        revoked_at: revoked_str.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}
