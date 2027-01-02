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
mod admin;
mod auth_audit;
mod autonomy;
mod billing;
mod cloud;
mod coord;
mod gatekeeper;
mod goals;
mod godmode_v2;
mod growth_cms;
mod planning;
mod receipts;
mod recovery;
mod tasks;
mod worker_cards;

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
    pub(super) pool: PgPool,
    config: Arc<PostgresConfig>,
}

impl PostgresStore {
    /// Connects to PostgreSQL using [`PostgresConfig`], applying PgBouncer settings and
    /// embedded migrations when `config.run_migrations` is enabled.
    pub async fn connect(config: PostgresConfig) -> Result<Self, StateError> {
        config.validate()?;
        let opts = config.connect_options()?;
        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .min_connections(config.min_connections)
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
            .idle_timeout(Duration::from_secs(config.idle_timeout_secs))
            .max_lifetime(Duration::from_secs(config.max_lifetime_secs))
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

    /// Begins a PostgreSQL transaction with transaction-local `orbit.current_tenant`
    /// (`set_config(..., is_local = true)`) so PgBouncer transaction pooling never leaks tenant state.
    pub async fn begin_tenant_tx(
        &self,
        tenant_id: &str,
    ) -> Result<Transaction<'_, Postgres>, StateError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('orbit.current_tenant', $1, true)")
            .bind(tenant_id)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    /// Begins a PostgreSQL system transaction with transaction-local `orbit.bypass_rls = '1'`
    /// for legitimate cross-tenant dispatcher, reconciliation, artifact GC, and admin operations.
    pub async fn begin_system_tx(&self) -> Result<Transaction<'_, Postgres>, StateError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('orbit.bypass_rls', '1', true)")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    /// Subscribes to low-latency `LISTEN orbit_wakeup` notifications.
    pub async fn subscribe_wakeups(&self) -> Result<PgWakeupStream, StateError> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(ORBIT_WAKEUP_CHANNEL).await?;
        Ok(PgWakeupStream { listener })
    }

    /// Subscribes to multi-replica provider cooldown sync notifications (`orbit_provider_health`).
    pub async fn subscribe_provider_cooldowns(&self) -> Result<PgWakeupStream, StateError> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen("orbit_provider_health").await?;
        Ok(PgWakeupStream { listener })
    }

    /// Sends a lightweight wakeup hint via `pg_notify('orbit_wakeup', $1)`.
    pub async fn notify_wakeup(&self, kind: &str, workflow_id: Option<WorkflowId>) {
        let payload = json!({
            "kind": kind,
            "workflow_id": workflow_id.map(|w| w.as_uuid().to_string()),
        })
        .to_string();
        if let Ok(mut tx) = self.begin_system_tx().await {
            let _ = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(ORBIT_WAKEUP_CHANNEL)
                .bind(payload)
                .execute(&mut *tx)
                .await;
            let _ = tx.commit().await;
        }
    }

    pub(super) async fn notify_wakeup_tx(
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
        let (ping_ok, server_version) = match self.begin_system_tx().await {
            Ok(mut tx) => {
                let ok = sqlx::query("SELECT 1").execute(&mut *tx).await.is_ok();
                let ver = sqlx::query("SHOW server_version")
                    .fetch_one(&mut *tx)
                    .await
                    .ok()
                    .and_then(|r| r.try_get::<String, _>(0).ok());
                let _ = tx.commit().await;
                (ok, ver)
            }
            Err(_) => (false, None),
        };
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
    /// so multiple `orbitd` dispatchers never double-claim or starve each other.
    pub async fn claim_next_queued_task(
        &self,
        worker_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<Option<StoredTask>, StateError> {
        let now_str = format_ts(now)?;
        let worker_set: HashSet<&str> = worker_tags.iter().map(String::as_str).collect();
        let mut tx = self.begin_system_tx().await?;
        let candidate_rows = sqlx::query(
            "SELECT task_id, required_tags_json FROM tasks WHERE status = 'queued' \
             ORDER BY CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'normal' THEN 2 ELSE 3 END ASC, \
                      created_at ASC \
             LIMIT 32",
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut claimed_row = None;
        for crow in candidate_rows {
            let tid_str: String = crow.try_get("task_id")?;
            let tags_json: String = crow
                .try_get("required_tags_json")
                .unwrap_or_else(|_| "[]".to_string());
            let req_tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            if !req_tags.iter().all(|tag| worker_set.contains(tag.as_str())) {
                continue;
            }
            let updated = sqlx::query(
                "UPDATE tasks SET status = 'running', attempt_epoch = attempt_epoch + 1, started_at = $1, updated_at = $1 \
                 WHERE task_id = ( \
                     SELECT task_id FROM tasks WHERE task_id = $2 AND status = 'queued' FOR UPDATE SKIP LOCKED \
                 ) \
                 RETURNING *",
            )
            .bind(&now_str)
            .bind(&tid_str)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = updated {
                claimed_row = Some(row);
                break;
            }
        }

        let Some(row) = claimed_row else {
            tx.rollback().await?;
            return Ok(None);
        };

        let task = row_to_stored_task(&row)?;
        let next_epoch = task.record.attempt_epoch.as_u64();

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
        let mut tx = self.begin_system_tx().await?;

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
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("DELETE FROM budget_reservations WHERE reservation_id = $1")
            .bind(reservation_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(super) fn format_ts(ts: OffsetDateTime) -> Result<String, StateError> {
    ts.format(&Rfc3339)
        .map_err(|e| StateError::Timestamp(format!("timestamp format failed: {e}")))
}

pub(super) fn parse_ts(s: &str) -> Result<OffsetDateTime, StateError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map_err(|e| StateError::Timestamp(format!("invalid RFC3339 timestamp '{s}': {e}")))
}

pub(super) fn parse_uuid_str(s: &str) -> Result<Uuid, StateError> {
    Uuid::from_str(s).map_err(|e| StateError::InvalidState(format!("invalid UUID '{s}': {e}")))
}

pub(super) fn state_to_str(state: TaskState) -> &'static str {
    match state {
        TaskState::Created => "created",
        TaskState::Queued => "queued",
        TaskState::Running => "running",
        TaskState::WaitingSync => "waiting_sync",
        TaskState::Paused => "paused",
        TaskState::Recovering => "recovering",
        TaskState::Conflicted => "conflicted",
        TaskState::Quarantined => "quarantined",
        TaskState::Completed => "completed",
        TaskState::Failed => "failed",
        TaskState::Cancelled => "cancelled",
    }
}

pub(super) fn str_to_state(s: &str) -> Result<TaskState, StateError> {
    match s {
        "created" => Ok(TaskState::Created),
        "queued" => Ok(TaskState::Queued),
        "running" => Ok(TaskState::Running),
        "waiting_sync" => Ok(TaskState::WaitingSync),
        "paused" => Ok(TaskState::Paused),
        "recovering" => Ok(TaskState::Recovering),
        "conflicted" => Ok(TaskState::Conflicted),
        "quarantined" => Ok(TaskState::Quarantined),
        "completed" => Ok(TaskState::Completed),
        "failed" => Ok(TaskState::Failed),
        "cancelled" => Ok(TaskState::Cancelled),
        other => Err(StateError::InvalidState(format!(
            "unknown task state '{other}'"
        ))),
    }
}

pub(super) fn scope_to_str(scope: StateScope) -> &'static str {
    match scope {
        StateScope::PrivateAgent => "private_agent",
        StateScope::Task => "task",
        StateScope::Workflow => "workflow",
        StateScope::SharedProject => "shared_project",
    }
}

pub(super) fn str_to_scope(s: &str) -> Result<StateScope, StateError> {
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

pub(super) fn str_to_message_status(s: &str) -> Result<MessageStatus, StateError> {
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

pub(super) fn effect_status_to_str(s: EffectStatus) -> &'static str {
    match s {
        EffectStatus::Pending => "pending",
        EffectStatus::InFlight => "in_flight",
        EffectStatus::Succeeded => "succeeded",
        EffectStatus::FailedSafe => "failed_safe",
        EffectStatus::OutcomeUnknown => "outcome_unknown",
    }
}

pub(super) fn str_to_effect_status(s: &str) -> Result<EffectStatus, StateError> {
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

pub(super) fn execution_mode_to_str(m: ExecutionMode) -> &'static str {
    match m {
        ExecutionMode::Live => "live",
        ExecutionMode::RecordedReplay => "recorded_replay",
        ExecutionMode::HybridFork => "hybrid_fork",
    }
}

pub(super) fn str_to_execution_mode(s: &str) -> ExecutionMode {
    match s {
        "recorded_replay" => ExecutionMode::RecordedReplay,
        "hybrid_fork" => ExecutionMode::HybridFork,
        _ => ExecutionMode::Live,
    }
}

pub(super) fn agent_status_to_str(s: orbit_core::AgentStatus) -> &'static str {
    match s {
        orbit_core::AgentStatus::Active => "active",
        orbit_core::AgentStatus::Paused => "paused",
        orbit_core::AgentStatus::Deprecated => "deprecated",
        orbit_core::AgentStatus::Deregistered => "deregistered",
    }
}

pub(super) fn str_to_agent_status(s: &str) -> Result<orbit_core::AgentStatus, StateError> {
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

pub(super) fn dag_failure_to_str(p: DagFailurePolicy) -> &'static str {
    match p {
        DagFailurePolicy::FailFast => "fail_fast",
        DagFailurePolicy::CancelDownstream => "cancel_downstream",
        DagFailurePolicy::ContinueWithError => "continue_with_error",
    }
}

pub(super) fn str_to_dag_failure(s: &str) -> DagFailurePolicy {
    match s {
        "cancel_downstream" => DagFailurePolicy::CancelDownstream,
        "continue_with_error" => DagFailurePolicy::ContinueWithError,
        _ => DagFailurePolicy::FailFast,
    }
}

pub(super) fn str_to_barrier_status(s: &str) -> BarrierStatus {
    match s {
        "satisfied" => BarrierStatus::Satisfied,
        "failed" => BarrierStatus::Failed,
        "timed_out" => BarrierStatus::TimedOut,
        _ => BarrierStatus::Waiting,
    }
}

pub(super) fn barrier_timeout_to_str(p: BarrierTimeoutPolicy) -> &'static str {
    match p {
        BarrierTimeoutPolicy::Fail => "fail",
        BarrierTimeoutPolicy::ProceedWithCompleted => "proceed_with_completed",
    }
}

pub(super) fn str_to_barrier_timeout(s: &str) -> BarrierTimeoutPolicy {
    match s {
        "proceed_with_completed" => BarrierTimeoutPolicy::ProceedWithCompleted,
        _ => BarrierTimeoutPolicy::Fail,
    }
}

pub(super) fn plan_status_to_str(s: orbit_core::PlanStatus) -> &'static str {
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

pub(super) fn tool_kind_to_str(k: ToolKind) -> &'static str {
    match k {
        ToolKind::Mcp => "mcp",
        ToolKind::Http => "http",
        ToolKind::Filesystem => "filesystem",
        ToolKind::Wasm => "wasm",
    }
}

pub(super) fn str_to_tool_kind(s: &str) -> Result<ToolKind, StateError> {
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

pub(super) fn trust_to_str(t: ToolTrustLevel) -> &'static str {
    match t {
        ToolTrustLevel::Trusted => "trusted",
        ToolTrustLevel::ConfidentialInternal => "confidential_internal",
        ToolTrustLevel::UntrustedExternal => "untrusted_external",
    }
}

pub(super) fn str_to_trust(s: &str) -> Result<ToolTrustLevel, StateError> {
    match s {
        "trusted" => Ok(ToolTrustLevel::Trusted),
        "confidential_internal" => Ok(ToolTrustLevel::ConfidentialInternal),
        "untrusted_external" => Ok(ToolTrustLevel::UntrustedExternal),
        other => Err(StateError::InvalidState(format!(
            "unknown trust level '{other}'"
        ))),
    }
}

pub(super) fn side_effect_to_str(c: ToolSideEffectClass) -> &'static str {
    match c {
        ToolSideEffectClass::ReadOnly => "read_only",
        ToolSideEffectClass::Mutating => "mutating",
    }
}

pub(super) fn str_to_side_effect(s: &str) -> Result<ToolSideEffectClass, StateError> {
    match s {
        "read_only" => Ok(ToolSideEffectClass::ReadOnly),
        "mutating" => Ok(ToolSideEffectClass::Mutating),
        other => Err(StateError::InvalidState(format!(
            "unknown side effect class '{other}'"
        ))),
    }
}

pub(super) fn replay_policy_to_str(p: ToolReplayPolicy) -> &'static str {
    match p {
        ToolReplayPolicy::Replay => "replay",
        ToolReplayPolicy::Block => "block",
        ToolReplayPolicy::Live => "live",
    }
}

pub(super) fn str_to_replay_policy(s: &str) -> Result<ToolReplayPolicy, StateError> {
    match s {
        "replay" => Ok(ToolReplayPolicy::Replay),
        "block" => Ok(ToolReplayPolicy::Block),
        "live" => Ok(ToolReplayPolicy::Live),
        other => Err(StateError::InvalidState(format!(
            "unknown replay policy '{other}'"
        ))),
    }
}

pub(super) fn conflict_policy_to_str(p: ConflictPolicy) -> &'static str {
    match p {
        ConflictPolicy::RejectStale => "reject_stale",
        ConflictPolicy::SerializeQueue => "serialize_queue",
        ConflictPolicy::ExclusiveLock => "exclusive_lock",
        ConflictPolicy::StructuredMerge => "structured_merge",
        ConflictPolicy::Escalate => "escalate",
    }
}

pub(super) fn str_to_conflict_policy(s: &str) -> ConflictPolicy {
    match s {
        "serialize_queue" => ConflictPolicy::SerializeQueue,
        "exclusive_lock" => ConflictPolicy::ExclusiveLock,
        "structured_merge" => ConflictPolicy::StructuredMerge,
        "escalate" => ConflictPolicy::Escalate,
        _ => ConflictPolicy::RejectStale,
    }
}

pub(super) fn model_tier_to_str(t: ModelCostTier) -> &'static str {
    match t {
        ModelCostTier::Economy => "economy",
        ModelCostTier::Standard => "standard",
        ModelCostTier::Premium => "premium",
    }
}

pub(super) fn str_to_model_tier(s: &str) -> Result<ModelCostTier, StateError> {
    match s {
        "economy" => Ok(ModelCostTier::Economy),
        "standard" => Ok(ModelCostTier::Standard),
        "premium" => Ok(ModelCostTier::Premium),
        other => Err(StateError::InvalidState(format!(
            "unknown model tier '{other}'"
        ))),
    }
}

pub(super) fn model_health_to_str(h: ModelHealthStatus) -> &'static str {
    match h {
        ModelHealthStatus::Healthy => "healthy",
        ModelHealthStatus::Degraded => "degraded",
        ModelHealthStatus::Unavailable => "unavailable",
    }
}

pub(super) fn str_to_model_health(s: &str) -> Result<ModelHealthStatus, StateError> {
    match s {
        "healthy" => Ok(ModelHealthStatus::Healthy),
        "degraded" => Ok(ModelHealthStatus::Degraded),
        "unavailable" => Ok(ModelHealthStatus::Unavailable),
        other => Err(StateError::InvalidState(format!(
            "unknown model health '{other}'"
        ))),
    }
}

pub(super) fn row_to_agent(row: &PgRow) -> Result<AgentSpec, StateError> {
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

pub(super) fn row_to_stored_task(row: &PgRow) -> Result<StoredTask, StateError> {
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
    let auto_steer_topics: Vec<String> = row
        .try_get::<String, _>("auto_steer_topics_json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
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
        auto_steer_topics,
        parent_task_id,
        dag_node_key: row.try_get("dag_node_key")?,
        dag_failure_policy: str_to_dag_failure(&row.try_get::<String, _>("dag_failure_policy")?),
        supervision_restarts: row.try_get::<i32, _>("supervision_restarts")? as u32,
    })
}

pub(super) fn row_to_effect(row: &PgRow) -> Result<EffectRecord, StateError> {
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

pub(super) fn row_to_event(row: &PgRow) -> Result<EventRecord, StateError> {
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

pub(super) fn row_to_checkpoint(row: &PgRow) -> Result<CheckpointRecord, StateError> {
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

pub(super) fn row_to_tool(row: &PgRow) -> Result<ToolSpec, StateError> {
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

pub(super) fn row_to_model(row: &PgRow) -> Result<StoredModel, StateError> {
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

pub(super) fn row_to_barrier(row: &PgRow) -> Result<StoredBarrier, StateError> {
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

pub(super) fn row_to_lease(row: &PgRow) -> Result<StoredLease, StateError> {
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

pub(super) fn row_to_mailbox_message(row: &PgRow) -> Result<StoredMailboxMessage, StateError> {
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

pub(super) async fn insert_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    params: RecordEventParams,
) -> Result<(), StateError> {
    let kind_str = serde_json::to_value(params.kind)?
        .as_str()
        .unwrap_or("task_state_changed")
        .to_string();
    sqlx::query(
        "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, COALESCE((SELECT tenant_id FROM workflows WHERE workflow_id = $2 LIMIT 1), NULLIF(current_setting('orbit.current_tenant', true), ''), 'default'))",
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
pub(super) async fn apply_shared_state_write_tx(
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
    summary: Option<&str>,
    tags: &[String],
    embedding: Option<&[f32]>,
    embedding_model: Option<&str>,
    tenant_id: Option<&orbit_core::TenantId>,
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
    let (eff_summary, eff_tags, tags_json, tags_text, searchable_text) =
        crate::store::prepare_state_search_fields(key, &final_value, summary, tags)?;
    let (emb_blob, emb_dim, emb_model) =
        crate::store::prepare_embedding_columns(embedding, embedding_model)?;
    let resolved_tenant = if let Some(tid) = tenant_id {
        tid.as_str().to_string()
    } else if let Some(task_id) = caller.task_id {
        sqlx::query_scalar::<_, String>("SELECT tenant_id FROM tasks WHERE task_id = $1")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_else(|| "default".to_string())
    } else {
        "default".to_string()
    };

    if existing_row.is_none() {
        let inserted = sqlx::query(
            "INSERT INTO shared_state \
             (scope_kind, scope_id, state_key, version, owner_principal, acl_json, conflict_policy, \
              payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at, \
              tenant_id, summary, tags_json, tags_text, searchable_text, \
              embedding_blob, embedding_dim, embedding_model) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20) \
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
        .bind(&resolved_tenant)
        .bind(&eff_summary)
        .bind(&tags_json)
        .bind(&tags_text)
        .bind(&searchable_text)
        .bind(&emb_blob)
        .bind(emb_dim)
        .bind(&emb_model)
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
                 expires_at = $5, updated_by_task_id = $6, updated_at = $7, \
                 tenant_id = $8, summary = $9, tags_json = $10, tags_text = $11, searchable_text = $12, \
                 embedding_blob = COALESCE($13, embedding_blob), \
                 embedding_dim = COALESCE($14, embedding_dim), \
                 embedding_model = COALESCE($15, embedding_model) \
             WHERE scope_kind = $16 AND scope_id = $17 AND state_key = $18 AND version = $19 \
             RETURNING version",
        )
        .bind(new_version as i64)
        .bind(&acl_json)
        .bind(conflict_policy_to_str(eff_policy))
        .bind(&pref_json)
        .bind(&expires_str)
        .bind(&updated_by)
        .bind(&now_str)
        .bind(&resolved_tenant)
        .bind(&eff_summary)
        .bind(&tags_json)
        .bind(&tags_text)
        .bind(&searchable_text)
        .bind(&emb_blob)
        .bind(emb_dim)
        .bind(&emb_model)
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
        summary: if eff_summary.is_empty() {
            None
        } else {
            Some(eff_summary)
        },
        tags: eff_tags,
    })
}

impl PostgresStore {
    pub(super) async fn check_health_impl(
        &self,
        artifacts: &dyn crate::artifact::ArtifactStore,
    ) -> StorageHealth {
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

    pub(super) async fn reconcile_on_startup_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<StartupReconciliationReport, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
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

    pub(super) async fn reconcile_dag_and_barriers_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<SyncReconcileReport, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        let mut report = SyncReconcileReport::default();

        let b_rows = sqlx::query(
            "SELECT * FROM barriers WHERE status = 'waiting' ORDER BY created_at ASC LIMIT 500 FOR UPDATE",
        )
        .fetch_all(&mut *tx)
        .await?;
        for br in b_rows {
            let b = row_to_barrier(&br)?;
            let mut states = HashMap::new();
            if !b.watched_task_ids.is_empty() {
                let watched_strs: Vec<String> = b
                    .watched_task_ids
                    .iter()
                    .map(|wid| wid.as_uuid().to_string())
                    .collect();
                let t_rows =
                    sqlx::query("SELECT task_id, status FROM tasks WHERE task_id = ANY($1)")
                        .bind(&watched_strs)
                        .fetch_all(&mut *tx)
                        .await?;
                for tr in t_rows {
                    let tid =
                        TaskId::from_uuid(parse_uuid_str(&tr.try_get::<String, _>("task_id")?)?);
                    states.insert(tid, str_to_state(&tr.try_get::<String, _>("status")?)?);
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

    pub(super) async fn purge_expired_shared_state_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query(
            "DELETE FROM shared_state WHERE expires_at IS NOT NULL AND expires_at <= $1",
        )
        .bind(now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn purge_expired_llm_cache_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("DELETE FROM llm_response_cache WHERE expires_at <= $1")
            .bind(now_str)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn purge_events_older_than_impl(
        &self,
        cutoff: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let cutoff_str = format_ts(cutoff)?;
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("DELETE FROM events WHERE ts < $1")
            .bind(cutoff_str)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn list_referenced_artifact_digests_impl(
        &self,
    ) -> Result<std::collections::HashSet<String>, StateError> {
        const PAGE_SIZE: i64 = 1000;
        let mut tx = self.begin_system_tx().await?;
        let mut out = std::collections::HashSet::new();

        let mut offset = 0i64;
        loop {
            let cp_rows = sqlx::query(
                "SELECT payload_ref_json, payload_digest FROM checkpoints ORDER BY task_id, step_key LIMIT $1 OFFSET $2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await?;
            let count = cp_rows.len() as i64;
            for r in cp_rows {
                if let Ok(pref) = r.try_get::<String, _>("payload_ref_json") {
                    crate::store::extract_sha256_digests_into(&pref, &mut out);
                }
                if let Ok(dig) = r.try_get::<String, _>("payload_digest") {
                    crate::store::extract_sha256_digests_into(&dig, &mut out);
                }
            }
            if count < PAGE_SIZE {
                break;
            }
            offset += PAGE_SIZE;
        }

        offset = 0;
        loop {
            let ss_rows = sqlx::query(
                "SELECT payload_ref_json FROM shared_state WHERE payload_ref_json IS NOT NULL ORDER BY scope, scope_id, key LIMIT $1 OFFSET $2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await?;
            let count = ss_rows.len() as i64;
            for r in ss_rows {
                if let Ok(Some(pref)) = r.try_get::<Option<String>, _>("payload_ref_json") {
                    crate::store::extract_sha256_digests_into(&pref, &mut out);
                }
            }
            if count < PAGE_SIZE {
                break;
            }
            offset += PAGE_SIZE;
        }

        offset = 0;
        loop {
            let cb_rows = sqlx::query(
                "SELECT bundle_json FROM context_bundles ORDER BY bundle_id LIMIT $1 OFFSET $2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await?;
            let count = cb_rows.len() as i64;
            for r in cb_rows {
                if let Ok(b) = r.try_get::<String, _>("bundle_json") {
                    crate::store::extract_sha256_digests_into(&b, &mut out);
                }
            }
            if count < PAGE_SIZE {
                break;
            }
            offset += PAGE_SIZE;
        }

        offset = 0;
        loop {
            let ev_rows =
                sqlx::query("SELECT detail_json FROM events ORDER BY event_id LIMIT $1 OFFSET $2")
                    .bind(PAGE_SIZE)
                    .bind(offset)
                    .fetch_all(&mut *tx)
                    .await?;
            let count = ev_rows.len() as i64;
            for r in ev_rows {
                if let Ok(d) = r.try_get::<String, _>("detail_json") {
                    crate::store::extract_sha256_digests_into(&d, &mut out);
                }
            }
            if count < PAGE_SIZE {
                break;
            }
            offset += PAGE_SIZE;
        }

        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn publish_provider_cooldown_impl(
        &self,
        payload_json: &str,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("SELECT pg_notify('orbit_provider_health', $1)")
            .bind(payload_json)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl StateStore for PostgresStore {
    async fn check_health(&self, artifacts: &dyn crate::artifact::ArtifactStore) -> StorageHealth {
        self.check_health_impl(artifacts).await
    }

    async fn register_agent(&self, spec: &AgentSpec) -> Result<(), StateError> {
        self.register_agent_impl(spec).await
    }

    async fn get_agent(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError> {
        self.get_agent_impl(agent_id, version).await
    }

    async fn get_agents_by_id(&self, agent_id: AgentId) -> Result<Vec<AgentSpec>, StateError> {
        self.get_agents_by_id_impl(agent_id).await
    }

    async fn list_agents(&self) -> Result<Vec<AgentSpec>, StateError> {
        self.list_agents_impl().await
    }

    async fn ensure_workflow(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.ensure_workflow_impl(workflow_id, limits, now).await
    }

    async fn ensure_workflow_for_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<orbit_core::TenantId, StateError> {
        self.ensure_workflow_for_tenant_impl(workflow_id, tenant_id, limits, now)
            .await
    }

    async fn submit_task(&self, params: SubmitTaskParams) -> Result<StoredTask, StateError> {
        self.submit_task_impl(params).await
    }

    async fn create_replay_task(
        &self,
        params: CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        self.create_replay_task_impl(params).await
    }

    async fn get_task(&self, task_id: TaskId) -> Result<Option<StoredTask>, StateError> {
        self.get_task_impl(task_id).await
    }

    async fn list_tasks_by_state(&self, state: TaskState) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks_by_state_impl(state).await
    }

    async fn list_tasks(&self, state: Option<TaskState>) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks_impl(state).await
    }

    async fn count_running_tasks_grouped(
        &self,
    ) -> Result<crate::store::RunningTaskCounts, StateError> {
        self.count_running_tasks_grouped_impl().await
    }

    async fn get_queued_task_tenants(
        &self,
    ) -> Result<std::collections::HashMap<TaskId, orbit_core::TenantId>, StateError> {
        self.get_queued_task_tenants_impl().await
    }

    async fn transition_task(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        self.transition_task_impl(task_id, trigger, presented_epoch, now)
            .await
    }

    async fn complete_task_fenced(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        self.complete_task_fenced_impl(task_id, presented_epoch, output_json, now)
            .await
    }

    async fn commit_checkpoint(
        &self,
        cp: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.commit_checkpoint_impl(cp, now).await
    }

    async fn list_checkpoints(&self, task_id: TaskId) -> Result<Vec<CheckpointRecord>, StateError> {
        self.list_checkpoints_impl(task_id).await
    }

    async fn begin_effect(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        self.begin_effect_impl(effect, now).await
    }

    async fn transition_effect(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        self.transition_effect_impl(effect_id, presented_epoch, trigger, now)
            .await
    }

    async fn get_effect(&self, effect_id: EffectId) -> Result<Option<EffectRecord>, StateError> {
        self.get_effect_impl(effect_id).await
    }

    async fn list_effects_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        self.list_effects_for_task_impl(task_id).await
    }

    async fn list_events_for_task(&self, task_id: TaskId) -> Result<Vec<EventRecord>, StateError> {
        self.list_events_for_task_impl(task_id).await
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
        self.upsert_worker_impl(worker_id, runtime, pid, status, capabilities_tags, now)
            .await
    }

    async fn heartbeat_worker(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.heartbeat_worker_impl(worker_id, now).await
    }

    async fn list_workers(&self) -> Result<Vec<StoredWorker>, StateError> {
        self.list_workers_impl().await
    }

    async fn upsert_worker_full(
        &self,
        params: &crate::store::WorkerRegistrationParams,
    ) -> Result<(), StateError> {
        self.upsert_worker_full_impl(params).await
    }

    async fn update_worker_heartbeat(
        &self,
        worker_id: Uuid,
        telemetry: &crate::store::WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.update_worker_heartbeat_impl(worker_id, telemetry, now)
            .await
    }

    async fn set_worker_draining(
        &self,
        worker_id: Uuid,
        draining: bool,
        now: OffsetDateTime,
    ) -> Result<StoredWorker, StateError> {
        self.set_worker_draining_impl(worker_id, draining, now)
            .await
    }

    async fn task_has_inflight_effect(&self, task_id: TaskId) -> Result<bool, StateError> {
        self.task_has_inflight_effect_impl(task_id).await
    }

    async fn preempt_task(
        &self,
        task_id: TaskId,
        expected_epoch: AttemptEpoch,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        self.preempt_task_impl(task_id, expected_epoch, reason, now)
            .await
    }

    async fn list_capability_grants(&self, task_id: TaskId) -> Result<CapabilitySet, StateError> {
        self.list_capability_grants_impl(task_id).await
    }

    async fn revoke_capability_grant(
        &self,
        task_id: TaskId,
        grant_id: GrantId,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.revoke_capability_grant_impl(task_id, grant_id, now)
            .await
    }

    async fn get_workflow_limits(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError> {
        self.get_workflow_limits_impl(workflow_id).await
    }

    async fn record_event(&self, params: RecordEventParams) -> Result<(), StateError> {
        self.record_event_impl(params).await
    }

    async fn reconcile_on_startup(
        &self,
        now: OffsetDateTime,
    ) -> Result<StartupReconciliationReport, StateError> {
        self.reconcile_on_startup_impl(now).await
    }

    async fn register_tool(&self, spec: &ToolSpec) -> Result<(), StateError> {
        self.register_tool_impl(spec).await
    }

    async fn get_tool_by_name(&self, name: &str) -> Result<Option<ToolSpec>, StateError> {
        self.get_tool_by_name_impl(name).await
    }

    async fn get_tool_by_id(&self, tool_id: ToolId) -> Result<Option<ToolSpec>, StateError> {
        self.get_tool_by_id_impl(tool_id).await
    }

    async fn list_tools(&self) -> Result<Vec<ToolSpec>, StateError> {
        self.list_tools_impl().await
    }

    async fn quarantine_tool(
        &self,
        tool_id: ToolId,
        _now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.quarantine_tool_impl(tool_id, _now).await
    }

    async fn approve_tool_pin(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        _now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError> {
        self.approve_tool_pin_impl(tool_id, new_digest, _now).await
    }

    async fn update_task_taint(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.update_task_taint_impl(task_id, taint, now).await
    }

    async fn set_task_traceparent(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError> {
        self.set_task_traceparent_impl(task_id, traceparent).await
    }

    async fn record_usage(&self, params: UsageRecordParams) -> Result<(), StateError> {
        self.record_usage_impl(params).await
    }

    async fn record_events_batch(&self, events: Vec<RecordEventParams>) -> Result<(), StateError> {
        self.record_events_batch_impl(events).await
    }

    async fn settle_llm_call_atomic(&self, params: SettleLlmCallParams) -> Result<(), StateError> {
        self.settle_llm_call_atomic_impl(params).await
    }

    async fn compute_metrics_snapshot(&self) -> Result<MetricsSnapshot, StateError> {
        self.compute_metrics_snapshot_impl().await
    }

    async fn submit_dag(&self, params: SubmitDagParams) -> Result<SubmitDagResult, StateError> {
        self.submit_dag_impl(params).await
    }

    async fn spawn_child_task(&self, params: SpawnChildParams) -> Result<StoredTask, StateError> {
        self.spawn_child_task_impl(params).await
    }

    async fn create_barrier(
        &self,
        params: CreateBarrierParams,
    ) -> Result<StoredBarrier, StateError> {
        self.create_barrier_impl(params).await
    }

    async fn get_barrier(
        &self,
        barrier_id: BarrierId,
    ) -> Result<Option<StoredBarrier>, StateError> {
        self.get_barrier_impl(barrier_id).await
    }

    async fn get_workflow_summary(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError> {
        self.get_workflow_summary_impl(workflow_id).await
    }

    async fn get_dependency_outputs(
        &self,
        task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        self.get_dependency_outputs_impl(task_id).await
    }

    async fn get_barrier_results_for_task(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        self.get_barrier_results_for_task_impl(owner_task_id).await
    }

    async fn reconcile_dag_and_barriers(
        &self,
        now: OffsetDateTime,
    ) -> Result<SyncReconcileReport, StateError> {
        self.reconcile_dag_and_barriers_impl(now).await
    }

    async fn read_shared_state(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError> {
        self.read_shared_state_impl(params).await
    }

    async fn list_shared_state(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        self.list_shared_state_impl(scope, scope_id, now).await
    }

    async fn list_shared_state_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        self.list_shared_state_for_tenant_impl(tenant_id, scope, scope_id, now)
            .await
    }

    async fn write_shared_state(
        &self,
        params: WriteStateParams,
    ) -> Result<StoredStateEntry, StateError> {
        self.write_shared_state_impl(params).await
    }

    async fn delete_shared_state(&self, params: DeleteStateParams) -> Result<(), StateError> {
        self.delete_shared_state_impl(params).await
    }

    async fn commit_state_transaction(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError> {
        self.commit_state_transaction_impl(params).await
    }

    async fn list_state_conflicts(
        &self,
        workflow_id: Option<WorkflowId>,
        _scope: Option<StateScope>,
        _scope_id: Option<String>,
        _key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        self.list_state_conflicts_impl(workflow_id, _scope, _scope_id, _key)
            .await
    }

    async fn search_shared_state(
        &self,
        params: crate::store::SearchSharedStateParams,
    ) -> Result<crate::store::SearchSharedStateResult, StateError> {
        self.search_shared_state_impl(params).await
    }

    async fn acquire_lease(&self, params: AcquireLeaseParams) -> Result<StoredLease, StateError> {
        self.acquire_lease_impl(params).await
    }

    async fn renew_lease(&self, params: RenewLeaseParams) -> Result<StoredLease, StateError> {
        self.renew_lease_impl(params).await
    }

    async fn release_lease(&self, params: ReleaseLeaseParams) -> Result<(), StateError> {
        self.release_lease_impl(params).await
    }

    async fn list_leases(&self) -> Result<Vec<StoredLease>, StateError> {
        self.list_leases_impl().await
    }

    async fn reap_expired_and_dead_leases(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        self.reap_expired_and_dead_leases_impl(now).await
    }

    async fn send_mailbox_message(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError> {
        self.send_mailbox_message_impl(params).await
    }

    async fn subscribe_topic(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError> {
        self.subscribe_topic_impl(params).await
    }

    async fn unsubscribe_topic(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError> {
        self.unsubscribe_topic_impl(workflow_id, topic, mailbox_id)
            .await
    }

    async fn list_topic_subscriptions(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError> {
        self.list_topic_subscriptions_impl(workflow_id).await
    }

    async fn publish_topic_message(
        &self,
        params: PublishTopicMessageParams,
    ) -> Result<Vec<MessageId>, StateError> {
        self.publish_topic_message_impl(params).await
    }

    async fn receive_mailbox_messages(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        self.receive_mailbox_messages_impl(params).await
    }

    async fn ack_mailbox_message(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        self.ack_mailbox_message_impl(message_id, _task_id, _attempt_epoch, now)
            .await
    }

    async fn nack_mailbox_message(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        reason: String,
        _now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        self.nack_mailbox_message_impl(message_id, _task_id, _attempt_epoch, reason, _now)
            .await
    }

    async fn list_dlq_messages(
        &self,
        workflow_id: Option<WorkflowId>,
        _mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        self.list_dlq_messages_impl(workflow_id, _mailbox_id).await
    }

    async fn reap_expired_messages(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        self.reap_expired_messages_impl(now).await
    }

    async fn set_workflow_supervision_policy(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.set_workflow_supervision_policy_impl(workflow_id, policy, now)
            .await
    }

    async fn apply_task_failure_supervision(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        _failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        self.apply_task_failure_supervision_impl(
            failed_task_id,
            presented_epoch,
            _failure_reason,
            now,
        )
        .await
    }

    async fn register_model(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        self.register_model_impl(spec, now).await
    }

    async fn list_models(&self) -> Result<Vec<StoredModel>, StateError> {
        self.list_models_impl().await
    }

    async fn get_model(&self, model_id: &str) -> Result<Option<StoredModel>, StateError> {
        self.get_model_impl(model_id).await
    }

    async fn set_model_health(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        self.set_model_health_impl(model_id, health, now).await
    }

    async fn get_cached_llm_response(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError> {
        self.get_cached_llm_response_impl(cache_key, now).await
    }

    async fn put_cached_llm_response(&self, params: PutCachedLlmParams) -> Result<(), StateError> {
        self.put_cached_llm_response_impl(params).await
    }

    async fn save_execution_plan(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        self.save_execution_plan_impl(params).await
    }

    async fn record_plan_revision(
        &self,
        params: RecordPlanRevisionParams,
    ) -> Result<StoredPlanRevision, StateError> {
        self.record_plan_revision_impl(params).await
    }

    async fn get_execution_plan(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<StoredExecutionPlan>, StateError> {
        self.get_execution_plan_impl(plan_id).await
    }

    async fn list_execution_plans(&self) -> Result<Vec<StoredExecutionPlan>, StateError> {
        self.list_execution_plans_impl().await
    }

    async fn list_execution_plans_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<StoredExecutionPlan>, StateError> {
        self.list_execution_plans_for_tenant_impl(tenant_id).await
    }

    async fn update_execution_plan(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        self.update_execution_plan_impl(params).await
    }

    async fn list_plan_revisions(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError> {
        self.list_plan_revisions_impl(plan_id).await
    }

    async fn workflow_outcome_unknown_effect(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError> {
        self.workflow_outcome_unknown_effect_impl(workflow_id).await
    }

    async fn save_context_bundle(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError> {
        self.save_context_bundle_impl(params).await
    }

    async fn get_context_bundle(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError> {
        self.get_context_bundle_impl(bundle_id).await
    }

    async fn list_context_bundles_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        self.list_context_bundles_for_workflow_impl(workflow_id)
            .await
    }

    async fn record_verification(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError> {
        self.record_verification_impl(params).await
    }

    async fn get_verification(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<StoredVerification>, StateError> {
        self.get_verification_impl(verification_id).await
    }

    async fn list_verifications_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError> {
        self.list_verifications_for_workflow_impl(workflow_id).await
    }

    async fn create_tenant(
        &self,
        tenant: &orbit_core::TenantRecord,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        self.create_tenant_impl(tenant).await
    }

    async fn get_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Option<orbit_core::TenantRecord>, StateError> {
        self.get_tenant_impl(tenant_id).await
    }

    async fn list_tenants(&self) -> Result<Vec<orbit_core::TenantRecord>, StateError> {
        self.list_tenants_impl().await
    }

    async fn update_tenant_status(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: orbit_core::TenantStatus,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        self.update_tenant_status_impl(tenant_id, status).await
    }

    async fn create_api_key(
        &self,
        params: crate::store::CreateApiKeyParams,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        self.create_api_key_impl(params).await
    }

    async fn lookup_api_key_by_hash(
        &self,
        key_hash_sha256: &str,
    ) -> Result<Option<crate::store::StoredApiKey>, StateError> {
        self.lookup_api_key_by_hash_impl(key_hash_sha256).await
    }

    async fn get_api_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
    ) -> Result<Option<crate::store::StoredApiKey>, StateError> {
        self.get_api_key_impl(tenant_id, key_id).await
    }

    async fn list_api_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredApiKey>, StateError> {
        self.list_api_keys_impl(tenant_id).await
    }

    async fn revoke_api_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        revoked_at: OffsetDateTime,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        self.revoke_api_key_impl(tenant_id, key_id, revoked_at)
            .await
    }

    async fn rename_api_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        name: &str,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        self.rename_api_key_impl(tenant_id, key_id, name).await
    }

    async fn set_agent_tenant(
        &self,
        agent_id: AgentId,
        version: &str,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        self.set_agent_tenant_impl(agent_id, version, tenant_id)
            .await
    }

    async fn get_agent_tenant(
        &self,
        agent_id: AgentId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        self.get_agent_tenant_impl(agent_id).await
    }

    async fn list_agents_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<AgentSpec>, StateError> {
        self.list_agents_for_tenant_impl(tenant_id).await
    }

    async fn set_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        self.set_workflow_tenant_impl(workflow_id, tenant_id).await
    }

    async fn get_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        self.get_workflow_tenant_impl(workflow_id).await
    }

    async fn set_task_tenant(
        &self,
        task_id: TaskId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        self.set_task_tenant_impl(task_id, tenant_id).await
    }

    async fn get_task_tenant(
        &self,
        task_id: TaskId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        self.get_task_tenant_impl(task_id).await
    }

    async fn list_tasks_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: Option<TaskState>,
        limit: u32,
    ) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks_for_tenant_impl(tenant_id, status, limit)
            .await
    }

    async fn set_plan_tenant(
        &self,
        plan_id: PlanId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        self.set_plan_tenant_impl(plan_id, tenant_id).await
    }

    async fn get_plan_tenant(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        self.get_plan_tenant_impl(plan_id).await
    }

    async fn set_tool_tenant(
        &self,
        tool_id: ToolId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        self.set_tool_tenant_impl(tool_id, tenant_id).await
    }

    async fn get_tool_tenant(
        &self,
        tool_id: ToolId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        self.get_tool_tenant_impl(tool_id).await
    }

    async fn list_tools_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<ToolSpec>, StateError> {
        self.list_tools_for_tenant_impl(tenant_id).await
    }

    async fn record_tenant_event(
        &self,
        tenant_id: &orbit_core::TenantId,
        params: RecordEventParams,
    ) -> Result<(), StateError> {
        self.record_tenant_event_impl(tenant_id, params).await
    }

    async fn export_audit_events(
        &self,
        tenant_id: &orbit_core::TenantId,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        self.export_audit_events_impl(tenant_id, since, limit).await
    }

    async fn list_recent_audit_events(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        self.list_recent_audit_events_impl(tenant_id, limit).await
    }

    async fn list_events_after_seq(
        &self,
        tenant_id: &orbit_core::TenantId,
        after_seq_id: i64,
        workflow_id: Option<WorkflowId>,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        self.list_events_after_seq_impl(tenant_id, after_seq_id, workflow_id, task_id, limit)
            .await
    }

    async fn list_pending_outcome_unknown_effects_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        self.list_pending_outcome_unknown_effects_for_tenant_impl(tenant_id)
            .await
    }

    async fn upsert_provider(
        &self,
        tenant_id: &orbit_core::TenantId,
        spec: &orbit_core::ProviderSpec,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredProvider, StateError> {
        self.upsert_provider_impl(tenant_id, spec, now).await
    }

    async fn get_provider(
        &self,
        provider_id: &str,
    ) -> Result<Option<crate::store::StoredProvider>, StateError> {
        self.get_provider_impl(provider_id).await
    }

    async fn list_providers(
        &self,
        tenant_id: Option<&orbit_core::TenantId>,
    ) -> Result<Vec<crate::store::StoredProvider>, StateError> {
        self.list_providers_impl(tenant_id).await
    }

    async fn delete_provider(&self, provider_id: &str) -> Result<bool, StateError> {
        self.delete_provider_impl(provider_id).await
    }

    async fn list_workflow_progress(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::WorkflowProgressRecord>, StateError> {
        self.list_workflow_progress_impl(tenant_id, limit).await
    }

    async fn get_analytics_timeseries(
        &self,
        tenant_id: &orbit_core::TenantId,
        range: &str,
    ) -> Result<crate::store::AnalyticsTimeseriesData, StateError> {
        self.get_analytics_timeseries_impl(tenant_id, range).await
    }

    async fn enqueue_steering_directive(
        &self,
        params: crate::store::CreateSteeringDirectiveParams,
    ) -> Result<crate::store::SteeringDirectiveRecord, StateError> {
        self.enqueue_steering_directive_impl(params).await
    }

    async fn consume_pending_steering_directives(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<Vec<crate::store::SteeringDirectiveRecord>, StateError> {
        self.consume_pending_steering_directives_impl(task_id, attempt_epoch, now)
            .await
    }

    async fn list_steering_directives(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<crate::store::SteeringDirectiveRecord>, StateError> {
        self.list_steering_directives_impl(task_id).await
    }

    async fn clear_persistent_steering(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        directive_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<bool, StateError> {
        self.clear_persistent_steering_impl(tenant_id, task_id, directive_id, now)
            .await
    }

    async fn set_task_auto_steer_topics(
        &self,
        task_id: TaskId,
        topics: &[String],
    ) -> Result<(), StateError> {
        self.set_task_auto_steer_topics_impl(task_id, topics).await
    }

    async fn list_running_tasks_subscribed_to_topic(
        &self,
        tenant_id: &orbit_core::TenantId,
        workflow_id: WorkflowId,
        topic: &str,
        exclude_task_id: Option<TaskId>,
    ) -> Result<Vec<StoredTask>, StateError> {
        self.list_running_tasks_subscribed_to_topic_impl(
            tenant_id,
            workflow_id,
            topic,
            exclude_task_id,
        )
        .await
    }

    async fn purge_expired_shared_state(&self, now: OffsetDateTime) -> Result<u64, StateError> {
        self.purge_expired_shared_state_impl(now).await
    }

    async fn purge_expired_llm_cache(&self, now: OffsetDateTime) -> Result<u64, StateError> {
        self.purge_expired_llm_cache_impl(now).await
    }

    async fn save_gateway_run(
        &self,
        record: &orbit_core::GatewayRunHandoffRecord,
    ) -> Result<(), StateError> {
        self.save_gateway_run_impl(record).await
    }

    async fn get_gateway_run(
        &self,
        tenant_id: &orbit_core::TenantId,
        run_id: &str,
    ) -> Result<Option<orbit_core::GatewayRunHandoffRecord>, StateError> {
        self.get_gateway_run_impl(tenant_id, run_id).await
    }

    async fn list_gateway_runs_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        project_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<orbit_core::GatewayRunHandoffRecord>, StateError> {
        self.list_gateway_runs_for_tenant_impl(tenant_id, project_id, limit)
            .await
    }

    async fn purge_expired_gateway_runs(&self, now: OffsetDateTime) -> Result<u64, StateError> {
        self.purge_expired_gateway_runs_impl(now).await
    }

    async fn set_agent_role_card(
        &self,
        agent_id: AgentId,
        version: &str,
        card: &orbit_core::AgentRoleCard,
    ) -> Result<(), StateError> {
        self.set_agent_role_card_impl(agent_id, version, card).await
    }

    async fn get_agent_role_card(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<orbit_core::AgentRoleCard>, StateError> {
        self.get_agent_role_card_impl(agent_id, version).await
    }

    async fn create_goal(&self, goal: &orbit_core::GoalRecord) -> Result<(), StateError> {
        self.create_goal_impl(goal).await
    }

    async fn get_goal(
        &self,
        tenant_id: &orbit_core::TenantId,
        goal_id: orbit_core::GoalId,
    ) -> Result<Option<orbit_core::GoalRecord>, StateError> {
        self.get_goal_impl(tenant_id, goal_id).await
    }

    async fn update_goal(&self, goal: &orbit_core::GoalRecord) -> Result<(), StateError> {
        self.update_goal_impl(goal).await
    }

    async fn list_goals(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: u32,
    ) -> Result<Vec<orbit_core::GoalRecord>, StateError> {
        self.list_goals_impl(tenant_id, limit).await
    }

    async fn inject_task_context_once(
        &self,
        task_id: TaskId,
        context_value: serde_json::Value,
        parent_taint: orbit_core::TaintState,
    ) -> Result<bool, StateError> {
        self.inject_task_context_once_impl(task_id, context_value, parent_taint)
            .await
    }

    async fn purge_events_older_than(&self, cutoff: OffsetDateTime) -> Result<u64, StateError> {
        self.purge_events_older_than_impl(cutoff).await
    }

    async fn list_referenced_artifact_digests(
        &self,
    ) -> Result<std::collections::HashSet<String>, StateError> {
        self.list_referenced_artifact_digests_impl().await
    }

    async fn publish_provider_cooldown(&self, payload_json: &str) -> Result<(), StateError> {
        self.publish_provider_cooldown_impl(payload_json).await
    }

    async fn upsert_value_provenance(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        record: &orbit_core::ValueProvenance,
    ) -> Result<(), StateError> {
        let json = serde_json::to_string(record).map_err(StateError::Serialization)?;
        let now_str = format_ts(OffsetDateTime::now_utc())?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO value_provenance (tenant_id, task_id, value_ref, provenance_json, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT(tenant_id, task_id, value_ref) DO UPDATE SET
                 provenance_json = EXCLUDED.provenance_json",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(&record.value_ref)
        .bind(json)
        .bind(now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn list_value_provenance_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<Vec<orbit_core::ValueProvenance>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT provenance_json FROM value_provenance WHERE tenant_id = $1 AND task_id = $2 ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for raw in rows {
            out.push(serde_json::from_str(&raw).map_err(StateError::Serialization)?);
        }
        Ok(out)
    }

    async fn declassify_value_provenance(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        value_ref: &str,
        sink_tool_name: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row: Option<String> = sqlx::query_scalar(
            "SELECT provenance_json FROM value_provenance WHERE tenant_id = $1 AND task_id = $2 AND value_ref = $3 FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(value_ref)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(raw) = row else {
            return Ok(false);
        };
        let mut prov: orbit_core::ValueProvenance =
            serde_json::from_str(&raw).map_err(StateError::Serialization)?;
        if !prov
            .declassified_for_sinks
            .iter()
            .any(|s| s.eq_ignore_ascii_case(sink_tool_name))
        {
            prov.declassified_for_sinks.push(sink_tool_name.to_string());
        }
        let updated = serde_json::to_string(&prov).map_err(StateError::Serialization)?;
        sqlx::query(
            "UPDATE value_provenance SET provenance_json = $1 WHERE tenant_id = $2 AND task_id = $3 AND value_ref = $4",
        )
        .bind(updated)
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(value_ref)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn register_workspace(
        &self,
        params: crate::store::RegisterWorkspaceParams,
    ) -> Result<crate::store::StoredWorkspace, StateError> {
        self.register_workspace_impl(params).await
    }

    async fn get_workspace(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
    ) -> Result<Option<crate::store::StoredWorkspace>, StateError> {
        self.get_workspace_impl(tenant_id, workspace_id).await
    }

    async fn list_workspaces_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredWorkspace>, StateError> {
        self.list_workspaces_for_tenant_impl(tenant_id).await
    }

    async fn list_workspace_files(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
    ) -> Result<Vec<crate::store::StoredWorkspaceFile>, StateError> {
        self.list_workspace_files_impl(tenant_id, workspace_id)
            .await
    }

    async fn record_workspace_read(
        &self,
        params: crate::store::RecordWorkspaceReadParams,
    ) -> Result<(), StateError> {
        self.record_workspace_read_impl(params).await
    }

    async fn commit_workspace_patch_atomic(
        &self,
        params: crate::store::CommitWorkspacePatchParams,
    ) -> Result<crate::store::CommitWorkspacePatchOutcome, StateError> {
        self.commit_workspace_patch_atomic_impl(params).await
    }

    async fn quarantine_task_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError> {
        self.quarantine_task_atomic_impl(tenant_id, task_id, reason, now)
            .await
    }

    async fn clear_task_quarantine_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError> {
        self.clear_task_quarantine_atomic_impl(tenant_id, task_id, now)
            .await
    }

    async fn upsert_receipt_signing_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key: &orbit_core::SigningKeyRecord,
    ) -> Result<(), StateError> {
        self.upsert_receipt_signing_key_impl(tenant_id, key).await
    }

    async fn get_receipt_signing_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        kid: &str,
    ) -> Result<Option<orbit_core::SigningKeyRecord>, StateError> {
        self.get_receipt_signing_key_impl(tenant_id, kid).await
    }

    async fn list_receipt_signing_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<orbit_core::SigningKeyRecord>, StateError> {
        self.list_receipt_signing_keys_impl(tenant_id).await
    }

    async fn save_run_receipt_atomic(
        &self,
        params: crate::store::SaveRunReceiptParams,
    ) -> Result<crate::store::StoredRunReceipt, StateError> {
        self.save_run_receipt_atomic_impl(params).await
    }

    async fn get_run_receipt(
        &self,
        tenant_id: &orbit_core::TenantId,
        receipt_id: orbit_core::ReceiptId,
    ) -> Result<Option<crate::store::StoredRunReceipt>, StateError> {
        self.get_run_receipt_impl(tenant_id, receipt_id).await
    }

    async fn list_run_receipts_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<Vec<crate::store::StoredRunReceipt>, StateError> {
        self.list_run_receipts_for_task_impl(tenant_id, task_id)
            .await
    }

    async fn list_run_receipts_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: Option<TaskId>,
        workspace_id: Option<orbit_core::WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredRunReceipt>, StateError> {
        self.list_run_receipts_for_tenant_impl(tenant_id, task_id, workspace_id, limit)
            .await
    }

    async fn list_action_outcome_evidence(
        &self,
        tenant_id: &orbit_core::TenantId,
        action_class: Option<&str>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredActionOutcomeEvidence>, StateError> {
        self.list_action_outcome_evidence_impl(tenant_id, action_class, limit)
            .await
    }

    async fn record_workspace_commit_files(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
        deltas: &[orbit_core::WorkspaceCommitFileDelta],
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.record_workspace_commit_files_impl(tenant_id, workspace_id, deltas, now)
            .await
    }

    async fn list_workspace_commit_files_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
        task_id: TaskId,
    ) -> Result<Vec<orbit_core::WorkspaceCommitFileDelta>, StateError> {
        self.list_workspace_commit_files_for_task_impl(tenant_id, workspace_id, task_id)
            .await
    }

    async fn list_subsequent_workspace_commit_files(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
        exclude_task_id: TaskId,
    ) -> Result<Vec<orbit_core::WorkspaceCommitFileDelta>, StateError> {
        self.list_subsequent_workspace_commit_files_impl(tenant_id, workspace_id, exclude_task_id)
            .await
    }

    async fn apply_workspace_revert_atomic(
        &self,
        params: crate::store::ApplyWorkspaceRevertParams,
    ) -> Result<crate::store::StoredRecoveryExecution, StateError> {
        self.apply_workspace_revert_atomic_impl(params).await
    }

    async fn upsert_saga_compensator(
        &self,
        tenant_id: &orbit_core::TenantId,
        contract: &orbit_core::RegisteredCompensatorContract,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.upsert_saga_compensator_impl(tenant_id, contract, now)
            .await
    }

    async fn get_saga_compensator(
        &self,
        tenant_id: &orbit_core::TenantId,
        tool_id: &str,
    ) -> Result<Option<orbit_core::RegisteredCompensatorContract>, StateError> {
        self.get_saga_compensator_impl(tenant_id, tool_id).await
    }

    async fn list_saga_compensators(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<orbit_core::RegisteredCompensatorContract>, StateError> {
        self.list_saga_compensators_impl(tenant_id).await
    }

    async fn list_recovery_executions(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: Option<orbit_core::WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredRecoveryExecution>, StateError> {
        self.list_recovery_executions_impl(tenant_id, workspace_id, limit)
            .await
    }

    async fn register_worker_card_atomic(
        &self,
        params: crate::store::RegisterWorkerCardParams,
    ) -> Result<(crate::store::StoredWorkerCard, bool), StateError> {
        self.register_worker_card_atomic_impl(params).await
    }

    async fn get_worker_card_by_id(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_id: orbit_core::WorkerCardId,
    ) -> Result<Option<crate::store::StoredWorkerCard>, StateError> {
        self.get_worker_card_by_id_impl(tenant_id, card_id).await
    }

    async fn get_worker_card_by_digest(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_digest: &orbit_core::ContentDigest,
    ) -> Result<Option<crate::store::StoredWorkerCard>, StateError> {
        self.get_worker_card_by_digest_impl(tenant_id, card_digest)
            .await
    }

    async fn get_latest_worker_card_by_slug(
        &self,
        tenant_id: &orbit_core::TenantId,
        slug: &str,
    ) -> Result<Option<crate::store::StoredWorkerCard>, StateError> {
        self.get_latest_worker_card_by_slug_impl(tenant_id, slug)
            .await
    }

    async fn list_worker_cards_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        slug: Option<&str>,
        status: Option<orbit_core::WorkerCardStatus>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredWorkerCard>, StateError> {
        self.list_worker_cards_for_tenant_impl(tenant_id, slug, status, limit)
            .await
    }

    async fn list_worker_card_trust_states(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_digest: &orbit_core::ContentDigest,
    ) -> Result<BTreeMap<orbit_core::ActionRiskClass, orbit_core::TrustTier>, StateError> {
        self.list_worker_card_trust_states_impl(tenant_id, card_digest)
            .await
    }

    async fn revoke_worker_card_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_id: orbit_core::WorkerCardId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredWorkerCard, StateError> {
        self.revoke_worker_card_atomic_impl(tenant_id, card_id, reason, now)
            .await
    }

    async fn record_verifier_attestation_atomic(
        &self,
        params: crate::store::RecordVerifierAttestationParams,
    ) -> Result<crate::store::StoredVerifierAttestation, StateError> {
        self.record_verifier_attestation_atomic_impl(params).await
    }

    async fn list_verifier_attestations_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredVerifierAttestation>, StateError> {
        self.list_verifier_attestations_for_task_impl(tenant_id, task_id, limit)
            .await
    }

    async fn get_latest_verifier_attestation_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<Option<crate::store::StoredVerifierAttestation>, StateError> {
        self.get_latest_verifier_attestation_for_task_impl(tenant_id, task_id)
            .await
    }

    async fn issue_gatekeeper_release_token_atomic(
        &self,
        params: crate::store::IssueGatekeeperTokenParams,
    ) -> Result<crate::store::StoredGatekeeperToken, StateError> {
        self.issue_gatekeeper_release_token_atomic_impl(params)
            .await
    }

    async fn consume_gatekeeper_release_token_atomic(
        &self,
        params: crate::store::ConsumeGatekeeperTokenParams,
    ) -> Result<crate::store::StoredGatekeeperToken, StateError> {
        self.consume_gatekeeper_release_token_atomic_impl(params)
            .await
    }

    async fn list_gatekeeper_release_tokens(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredGatekeeperToken>, StateError> {
        self.list_gatekeeper_release_tokens_impl(tenant_id, task_id, limit)
            .await
    }

    async fn list_card_action_outcomes_since(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_digest: &ContentDigest,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredActionOutcomeEvidence>, StateError> {
        self.list_card_action_outcomes_since_impl(tenant_id, card_digest, since, limit)
            .await
    }

    async fn get_worker_card_trust_window_reset(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_digest: &ContentDigest,
        action_risk_class: orbit_core::ActionRiskClass,
    ) -> Result<Option<OffsetDateTime>, StateError> {
        self.get_worker_card_trust_window_reset_impl(tenant_id, card_digest, action_risk_class)
            .await
    }

    async fn create_trust_promotion_request_atomic(
        &self,
        params: crate::store::CreateTrustPromotionParams,
    ) -> Result<crate::store::StoredTrustPromotionRequest, StateError> {
        self.create_trust_promotion_request_atomic_impl(params)
            .await
    }

    async fn list_trust_promotion_requests(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredTrustPromotionRequest>, StateError> {
        self.list_trust_promotion_requests_impl(tenant_id, status, limit)
            .await
    }

    async fn decide_trust_promotion_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        request_id: orbit_core::PromotionRequestId,
        approve: bool,
        reviewed_by: &str,
        review_note: &str,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredTrustPromotionRequest, StateError> {
        self.decide_trust_promotion_atomic_impl(
            tenant_id,
            request_id,
            approve,
            reviewed_by,
            review_note,
            now,
        )
        .await
    }

    async fn apply_trust_demotion_atomic(
        &self,
        params: crate::store::ApplyTrustDemotionParams,
    ) -> Result<crate::store::StoredTrustTierAudit, StateError> {
        self.apply_trust_demotion_atomic_impl(params).await
    }

    async fn list_trust_tier_audit_log(
        &self,
        tenant_id: &orbit_core::TenantId,
        card_digest: &ContentDigest,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredTrustTierAudit>, StateError> {
        self.list_trust_tier_audit_log_impl(tenant_id, card_digest, limit)
            .await
    }

    async fn create_worker_card_schedule_atomic(
        &self,
        params: crate::store::CreateCardScheduleParams,
    ) -> Result<crate::store::StoredWorkerCardSchedule, StateError> {
        self.create_worker_card_schedule_atomic_impl(params).await
    }

    async fn get_worker_card_schedule(
        &self,
        tenant_id: &orbit_core::TenantId,
        schedule_id: orbit_core::ScheduleId,
    ) -> Result<Option<crate::store::StoredWorkerCardSchedule>, StateError> {
        self.get_worker_card_schedule_impl(tenant_id, schedule_id)
            .await
    }

    async fn list_worker_card_schedules(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: u32,
    ) -> Result<Vec<crate::store::StoredWorkerCardSchedule>, StateError> {
        self.list_worker_card_schedules_impl(tenant_id, limit).await
    }

    async fn set_worker_card_schedule_enabled(
        &self,
        tenant_id: &orbit_core::TenantId,
        schedule_id: orbit_core::ScheduleId,
        enabled: bool,
    ) -> Result<crate::store::StoredWorkerCardSchedule, StateError> {
        self.set_worker_card_schedule_enabled_impl(tenant_id, schedule_id, enabled)
            .await
    }

    async fn advance_worker_card_schedule_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        schedule_id: orbit_core::ScheduleId,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredWorkerCardSchedule, StateError> {
        self.advance_worker_card_schedule_atomic_impl(tenant_id, schedule_id, now)
            .await
    }

    async fn get_clock_watermark(&self) -> Result<Option<OffsetDateTime>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let wm_unix: Option<i64> = sqlx::query_scalar(
            "SELECT high_water_unix_secs FROM license_clock_watermark WHERE id = 1",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let event_max_ts: Option<String> =
            sqlx::query_scalar::<_, Option<String>>("SELECT MAX(ts) FROM events")
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;

        let event_unix = match event_max_ts {
            Some(ts) => Some(parse_ts(&ts)?.unix_timestamp()),
            None => None,
        };

        let combined = match (wm_unix, event_unix) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        combined
            .map(|secs| {
                OffsetDateTime::from_unix_timestamp(secs)
                    .map_err(|e| StateError::Timestamp(format!("invalid watermark timestamp: {e}")))
            })
            .transpose()
    }

    async fn advance_clock_watermark(
        &self,
        now: OffsetDateTime,
        license_id: &str,
    ) -> Result<OffsetDateTime, StateError> {
        let now_unix = now.unix_timestamp();
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        let stored_unix: i64 = sqlx::query_scalar(
            "INSERT INTO license_clock_watermark (id, high_water_unix_secs, license_id, updated_at)
             VALUES (1, $1, $2, $3)
             ON CONFLICT(id) DO UPDATE SET
                 high_water_unix_secs = GREATEST(license_clock_watermark.high_water_unix_secs, EXCLUDED.high_water_unix_secs),
                 license_id = CASE
                     WHEN EXCLUDED.high_water_unix_secs >= license_clock_watermark.high_water_unix_secs
                     THEN EXCLUDED.license_id
                     ELSE license_clock_watermark.license_id
                 END,
                 updated_at = CASE
                     WHEN EXCLUDED.high_water_unix_secs >= license_clock_watermark.high_water_unix_secs
                     THEN EXCLUDED.updated_at
                     ELSE license_clock_watermark.updated_at
                 END
             RETURNING high_water_unix_secs",
        )
        .bind(now_unix)
        .bind(license_id)
        .bind(&now_str)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        OffsetDateTime::from_unix_timestamp(stored_unix)
            .map_err(|e| StateError::Timestamp(format!("invalid watermark timestamp: {e}")))
    }

    async fn upsert_tenant_provider_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        provider: &str,
        key_hint: &str,
        nonce_b64: &str,
        ciphertext_b64: &str,
        key_version: i32,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredProviderKeyMeta, StateError> {
        self.upsert_tenant_provider_key_impl(
            tenant_id,
            provider,
            key_hint,
            nonce_b64,
            ciphertext_b64,
            key_version,
            now,
        )
        .await
    }

    async fn list_tenant_provider_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredProviderKeyMeta>, StateError> {
        self.list_tenant_provider_keys_impl(tenant_id).await
    }

    async fn get_tenant_provider_key_encrypted(
        &self,
        tenant_id: &orbit_core::TenantId,
        provider: &str,
    ) -> Result<Option<crate::store::StoredProviderKeyEncrypted>, StateError> {
        self.get_tenant_provider_key_encrypted_impl(tenant_id, provider)
            .await
    }

    async fn delete_tenant_provider_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        provider: &str,
    ) -> Result<bool, StateError> {
        self.delete_tenant_provider_key_impl(tenant_id, provider)
            .await
    }

    async fn create_tenant_provider_key(
        &self,
        params: crate::store::CreateNamedProviderKeyParams,
    ) -> Result<crate::store::StoredProviderKeyMeta, StateError> {
        self.create_tenant_provider_key_impl(params).await
    }

    async fn update_tenant_provider_key(
        &self,
        params: crate::store::UpdateNamedProviderKeyParams,
    ) -> Result<crate::store::StoredProviderKeyMeta, StateError> {
        self.update_tenant_provider_key_impl(params).await
    }

    async fn delete_tenant_provider_key_by_id(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: &str,
    ) -> Result<bool, StateError> {
        self.delete_tenant_provider_key_by_id_impl(tenant_id, key_id)
            .await
    }

    async fn reorder_tenant_provider_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
        ordered_key_ids: &[String],
        now: OffsetDateTime,
    ) -> Result<Vec<crate::store::StoredProviderKeyMeta>, StateError> {
        self.reorder_tenant_provider_keys_impl(tenant_id, ordered_key_ids, now)
            .await
    }

    async fn get_tenant_provider_key_encrypted_by_id(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: &str,
    ) -> Result<Option<crate::store::StoredProviderKeyEncrypted>, StateError> {
        self.get_tenant_provider_key_encrypted_by_id_impl(tenant_id, key_id)
            .await
    }

    async fn list_tenant_provider_keys_encrypted(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredProviderKeyEncrypted>, StateError> {
        self.list_tenant_provider_keys_encrypted_impl(tenant_id)
            .await
    }

    async fn create_tenant_project(
        &self,
        params: crate::store::CreateProjectParams,
    ) -> Result<orbit_core::ProjectRecord, StateError> {
        self.create_tenant_project_impl(params).await
    }

    async fn list_tenant_projects(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<orbit_core::ProjectRecord>, StateError> {
        self.list_tenant_projects_impl(tenant_id).await
    }

    async fn touch_api_key_usage(
        &self,
        key_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.touch_api_key_usage_impl(key_id, now).await
    }

    async fn record_gateway_usage_event(
        &self,
        params: crate::store::RecordGatewayUsageEventParams,
    ) -> Result<(), StateError> {
        self.record_gateway_usage_event_impl(params).await
    }

    async fn list_gateway_usage_events(
        &self,
        tenant_id: &orbit_core::TenantId,
        from_ts: OffsetDateTime,
        to_ts: OffsetDateTime,
        project_id: Option<&str>,
    ) -> Result<Vec<crate::store::GatewayUsageEventRow>, StateError> {
        self.list_gateway_usage_events_impl(tenant_id, from_ts, to_ts, project_id)
            .await
    }

    async fn get_tenant_project(
        &self,
        tenant_id: &orbit_core::TenantId,
        project_ref: &str,
    ) -> Result<Option<orbit_core::ProjectRecord>, StateError> {
        self.get_tenant_project_impl(tenant_id, project_ref).await
    }

    async fn update_tenant_project(
        &self,
        params: crate::store::UpdateProjectParams,
    ) -> Result<orbit_core::ProjectRecord, StateError> {
        self.update_tenant_project_impl(params).await
    }

    async fn delete_tenant_project(
        &self,
        tenant_id: &orbit_core::TenantId,
        project_id: &str,
        force: bool,
    ) -> Result<bool, StateError> {
        self.delete_tenant_project_impl(tenant_id, project_id, force)
            .await
    }

    async fn reserve_project_daily_budget(
        &self,
        tenant_id: &orbit_core::TenantId,
        project_id: &str,
        required_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<i64, StateError> {
        self.reserve_project_daily_budget_impl(tenant_id, project_id, required_nano_usd, now)
            .await
    }

    async fn settle_project_daily_budget(
        &self,
        tenant_id: &orbit_core::TenantId,
        project_id: &str,
        reserved_nano_usd: i64,
        actual_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.settle_project_daily_budget_impl(
            tenant_id,
            project_id,
            reserved_nano_usd,
            actual_nano_usd,
            now,
        )
        .await
    }

    async fn get_or_create_credit_account(
        &self,
        tenant_id: &orbit_core::TenantId,
        default_enforced: bool,
        now: OffsetDateTime,
    ) -> Result<orbit_core::TenantCreditAccount, StateError> {
        self.get_or_create_credit_account_impl(tenant_id, default_enforced, now)
            .await
    }

    async fn credit_tenant_balance_idempotent(
        &self,
        tenant_id: &orbit_core::TenantId,
        kind: orbit_core::CreditLedgerKind,
        amount_nano_usd: i64,
        external_ref: Option<&str>,
        description: &str,
        enforce_credits: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<crate::store::CreditTopupResult, StateError> {
        self.credit_tenant_balance_idempotent_impl(
            tenant_id,
            kind,
            amount_nano_usd,
            external_ref,
            description,
            enforce_credits,
            now,
        )
        .await
    }

    async fn debit_tenant_credits_atomic(
        &self,
        tenant_id: &orbit_core::TenantId,
        amount_nano_usd: i64,
        description: &str,
        now: OffsetDateTime,
    ) -> Result<crate::store::CreditDebitResult, StateError> {
        self.debit_tenant_credits_atomic_impl(tenant_id, amount_nano_usd, description, now)
            .await
    }

    async fn debit_tenant_credits_idempotent(
        &self,
        tenant_id: &orbit_core::TenantId,
        amount_nano_usd: i64,
        external_ref: &str,
        description: &str,
        is_inflight: bool,
        now: OffsetDateTime,
    ) -> Result<crate::store::CreditDebitIdempotentResult, StateError> {
        self.debit_tenant_credits_idempotent_impl(
            tenant_id,
            amount_nano_usd,
            external_ref,
            description,
            is_inflight,
            now,
        )
        .await
    }

    async fn list_credit_ledger(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::CreditLedgerEntry>, StateError> {
        self.list_credit_ledger_impl(tenant_id, limit).await
    }

    async fn upsert_tenant_guardrails(
        &self,
        policy: &orbit_core::TenantGuardrailPolicy,
    ) -> Result<orbit_core::TenantGuardrailPolicy, StateError> {
        self.upsert_tenant_guardrails_impl(policy).await
    }

    async fn get_tenant_guardrails(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Option<orbit_core::TenantGuardrailPolicy>, StateError> {
        self.get_tenant_guardrails_impl(tenant_id).await
    }

    async fn get_tenant_profile(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Option<orbit_core::TenantProfile>, StateError> {
        self.get_tenant_profile_impl(tenant_id).await
    }

    async fn upsert_tenant_profile(
        &self,
        profile: &orbit_core::TenantProfile,
    ) -> Result<orbit_core::TenantProfile, StateError> {
        self.upsert_tenant_profile_impl(profile).await
    }

    async fn create_checkout_order(
        &self,
        order: &orbit_core::CheckoutOrderRecord,
    ) -> Result<orbit_core::CheckoutOrderRecord, StateError> {
        self.create_checkout_order_impl(order).await
    }

    async fn get_checkout_order(
        &self,
        order_id: &str,
    ) -> Result<Option<orbit_core::CheckoutOrderRecord>, StateError> {
        self.get_checkout_order_impl(order_id).await
    }

    async fn update_checkout_order_status(
        &self,
        order_id: &str,
        status: orbit_core::CheckoutOrderStatus,
        external_payment_id: Option<&str>,
        now: time::OffsetDateTime,
    ) -> Result<orbit_core::CheckoutOrderRecord, StateError> {
        self.update_checkout_order_status_impl(order_id, status, external_payment_id, now)
            .await
    }

    async fn issue_or_get_billing_invoice(
        &self,
        params: crate::store::IssueInvoiceParams,
    ) -> Result<(orbit_core::BillingInvoiceRecord, bool), StateError> {
        self.issue_or_get_billing_invoice_impl(params).await
    }

    async fn list_tenant_billing_invoices(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<orbit_core::BillingInvoiceRecord>, StateError> {
        self.list_tenant_billing_invoices_impl(tenant_id, limit)
            .await
    }

    async fn get_tenant_billing_invoice(
        &self,
        tenant_id: &orbit_core::TenantId,
        invoice_id: &str,
    ) -> Result<Option<orbit_core::BillingInvoiceRecord>, StateError> {
        self.get_tenant_billing_invoice_impl(tenant_id, invoice_id)
            .await
    }

    async fn list_admin_billing_invoices(
        &self,
        fy_code: Option<&str>,
        tenant_id: Option<&orbit_core::TenantId>,
        limit: usize,
    ) -> Result<Vec<orbit_core::BillingInvoiceRecord>, StateError> {
        self.list_admin_billing_invoices_impl(fy_code, tenant_id, limit)
            .await
    }

    async fn delete_all_tenant_provider_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<u64, StateError> {
        self.delete_all_tenant_provider_keys_impl(tenant_id).await
    }

    async fn revoke_all_api_keys_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        now: time::OffsetDateTime,
    ) -> Result<u64, StateError> {
        self.revoke_all_api_keys_for_tenant_impl(tenant_id, now)
            .await
    }

    async fn reset_tenant_alert_watermarks_on_credit(
        &self,
        tenant_id: &orbit_core::TenantId,
        new_balance_nano_usd: i64,
        now: time::OffsetDateTime,
    ) -> Result<(), StateError> {
        self.reset_tenant_alert_watermarks_on_credit_impl(tenant_id, new_balance_nano_usd, now)
            .await
    }

    async fn claim_due_low_balance_alerts(
        &self,
        threshold_nano_usd: i64,
        limit: u32,
        now: time::OffsetDateTime,
    ) -> Result<Vec<crate::store::LowBalanceAlertCandidate>, StateError> {
        self.claim_due_low_balance_alerts_impl(threshold_nano_usd, limit, now)
            .await
    }

    async fn upsert_tenant_member(
        &self,
        member: &orbit_core::TenantMemberRecord,
    ) -> Result<orbit_core::TenantMemberRecord, StateError> {
        self.upsert_tenant_member_impl(member).await
    }

    async fn list_tenant_members(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<orbit_core::TenantMemberRecord>, StateError> {
        self.list_tenant_members_impl(tenant_id).await
    }

    async fn remove_tenant_member(
        &self,
        tenant_id: &orbit_core::TenantId,
        member_id: &str,
    ) -> Result<bool, StateError> {
        self.remove_tenant_member_impl(tenant_id, member_id).await
    }

    async fn list_memberships_for_email(
        &self,
        email: &str,
    ) -> Result<Vec<orbit_core::TenantMemberRecord>, StateError> {
        self.list_memberships_for_email_impl(email).await
    }

    async fn create_tenant_invite(
        &self,
        invite: &orbit_core::TenantInviteRecord,
    ) -> Result<orbit_core::TenantInviteRecord, StateError> {
        self.create_tenant_invite_impl(invite).await
    }

    async fn list_tenant_invites(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<orbit_core::TenantInviteRecord>, StateError> {
        self.list_tenant_invites_impl(tenant_id).await
    }

    async fn revoke_tenant_invite(
        &self,
        tenant_id: &orbit_core::TenantId,
        invite_id: &str,
    ) -> Result<bool, StateError> {
        self.revoke_tenant_invite_impl(tenant_id, invite_id).await
    }

    async fn accept_tenant_invite_by_token_hash(
        &self,
        token_sha256: &str,
        accepting_email: &str,
        now: time::OffsetDateTime,
    ) -> Result<orbit_core::TenantMemberRecord, StateError> {
        self.accept_tenant_invite_by_token_hash_impl(token_sha256, accepting_email, now)
            .await
    }

    async fn get_tenant_activation_status(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<orbit_core::TenantActivationStatus, StateError> {
        self.get_tenant_activation_status_impl(tenant_id).await
    }

    async fn append_admin_audit_entry(
        &self,
        params: crate::store::AppendAdminAuditParams,
    ) -> Result<orbit_core::AdminAuditEntry, StateError> {
        self.append_admin_audit_entry_impl(params).await
    }

    async fn list_admin_audit_entries(
        &self,
        filter: &crate::store::AdminAuditFilter,
    ) -> Result<Vec<orbit_core::AdminAuditEntry>, StateError> {
        self.list_admin_audit_entries_impl(filter).await
    }

    async fn count_admin_audit_entries(
        &self,
        filter: &crate::store::AdminAuditFilter,
    ) -> Result<u64, StateError> {
        self.count_admin_audit_entries_impl(filter).await
    }

    async fn verify_admin_audit_log(
        &self,
    ) -> Result<crate::store::AdminAuditVerifyReport, StateError> {
        self.verify_admin_audit_log_impl().await
    }

    async fn get_platform_settings(
        &self,
        now: OffsetDateTime,
    ) -> Result<orbit_core::PlatformSettings, StateError> {
        self.get_platform_settings_impl(now).await
    }

    async fn upsert_platform_settings(
        &self,
        settings: &orbit_core::PlatformSettings,
    ) -> Result<orbit_core::PlatformSettings, StateError> {
        self.upsert_platform_settings_impl(settings).await
    }

    async fn get_admin_overview_stats(
        &self,
    ) -> Result<crate::store::AdminOverviewStats, StateError> {
        self.get_admin_overview_stats_impl().await
    }

    async fn list_admin_tenant_summaries(
        &self,
        status_filter: Option<orbit_core::TenantStatus>,
        search: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<crate::store::AdminTenantSummary>, StateError> {
        self.list_admin_tenant_summaries_impl(status_filter, search, limit, offset)
            .await
    }

    async fn count_admin_tenant_summaries(
        &self,
        status_filter: Option<orbit_core::TenantStatus>,
        search: Option<&str>,
    ) -> Result<u64, StateError> {
        self.count_admin_tenant_summaries_impl(status_filter, search)
            .await
    }

    async fn list_admin_members_paged(
        &self,
        filter: &crate::store::AdminMembersFilter,
    ) -> Result<crate::store::AdminMembersPage, StateError> {
        self.list_admin_members_paged_impl(filter).await
    }

    async fn update_admin_tenant_member_role(
        &self,
        tenant_id: &orbit_core::TenantId,
        member_id: &str,
        new_role: orbit_core::Role,
        force: bool,
    ) -> Result<Option<(orbit_core::TenantMemberRecord, orbit_core::Role)>, StateError> {
        self.update_admin_tenant_member_role_impl(tenant_id, member_id, new_role, force)
            .await
    }

    async fn remove_admin_tenant_member(
        &self,
        tenant_id: &orbit_core::TenantId,
        member_id: &str,
        force: bool,
    ) -> Result<Option<orbit_core::TenantMemberRecord>, StateError> {
        self.remove_admin_tenant_member_impl(tenant_id, member_id, force)
            .await
    }

    async fn revoke_admin_tenant_invite(
        &self,
        tenant_id: &orbit_core::TenantId,
        invite_id: &str,
    ) -> Result<Option<orbit_core::TenantInviteRecord>, StateError> {
        self.revoke_admin_tenant_invite_impl(tenant_id, invite_id)
            .await
    }

    async fn update_tenant_status_and_quotas(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: Option<orbit_core::TenantStatus>,
        quota: Option<&orbit_core::TenantQuota>,
        now: OffsetDateTime,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        self.update_tenant_status_and_quotas_impl(tenant_id, status, quota, now)
            .await
    }

    async fn list_api_keys_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredApiKey>, StateError> {
        self.list_api_keys_for_tenant_impl(tenant_id).await
    }

    async fn get_platform_kill_switches(
        &self,
        now: OffsetDateTime,
    ) -> Result<orbit_core::PlatformKillSwitches, StateError> {
        self.get_platform_kill_switches_impl(now).await
    }

    async fn upsert_platform_kill_switches(
        &self,
        switches: &orbit_core::PlatformKillSwitches,
    ) -> Result<orbit_core::PlatformKillSwitches, StateError> {
        self.upsert_platform_kill_switches_impl(switches).await
    }

    async fn get_platform_rate_overrides(
        &self,
        now: OffsetDateTime,
    ) -> Result<orbit_core::PlatformRateOverrides, StateError> {
        self.get_platform_rate_overrides_impl(now).await
    }

    async fn upsert_platform_rate_overrides(
        &self,
        overrides: &orbit_core::PlatformRateOverrides,
    ) -> Result<orbit_core::PlatformRateOverrides, StateError> {
        self.upsert_platform_rate_overrides_impl(overrides).await
    }

    async fn list_admin_live_tasks(
        &self,
        filter: &crate::store::AdminLiveTasksFilter,
    ) -> Result<Vec<crate::store::AdminLiveTaskSummary>, StateError> {
        self.list_admin_live_tasks_impl(filter).await
    }

    async fn count_admin_live_tasks(
        &self,
        filter: &crate::store::AdminLiveTasksFilter,
    ) -> Result<u64, StateError> {
        self.count_admin_live_tasks_impl(filter).await
    }

    async fn get_admin_f1_f2_vitals_counts(
        &self,
    ) -> Result<crate::store::AdminF1F2VitalsCounts, StateError> {
        self.get_admin_f1_f2_vitals_counts_impl().await
    }

    async fn list_admin_worker_cards(
        &self,
        filter: &crate::store::AdminWorkerCardsFilter,
    ) -> Result<Vec<crate::store::AdminWorkerCardSummary>, StateError> {
        self.list_admin_worker_cards_impl(filter).await
    }

    async fn force_quarantine_worker_card(
        &self,
        card_id: orbit_core::WorkerCardId,
        actor: &str,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<Option<(crate::store::AdminWorkerCardSummary, usize)>, StateError> {
        self.force_quarantine_worker_card_impl(card_id, actor, reason, now)
            .await
    }

    async fn cancel_all_active_tasks_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<crate::store::TenantKillAllResult, StateError> {
        self.cancel_all_active_tasks_for_tenant_impl(tenant_id, reason, now)
            .await
    }

    async fn list_admin_security_shield_events(
        &self,
        filter: &crate::store::AdminSecurityShieldFilter,
    ) -> Result<crate::store::AdminSecurityShieldReport, StateError> {
        self.list_admin_security_shield_events_impl(filter).await
    }

    async fn record_payment_webhook_delivery(
        &self,
        record: &orbit_core::PaymentWebhookDelivery,
    ) -> Result<orbit_core::PaymentWebhookDelivery, StateError> {
        self.record_payment_webhook_delivery_impl(record).await
    }

    async fn get_payment_webhook_delivery(
        &self,
        delivery_id: &str,
    ) -> Result<Option<orbit_core::PaymentWebhookDelivery>, StateError> {
        self.get_payment_webhook_delivery_impl(delivery_id).await
    }

    async fn list_payment_webhook_deliveries(
        &self,
        filter: &crate::store::AdminWebhookFilter,
    ) -> Result<Vec<orbit_core::PaymentWebhookDelivery>, StateError> {
        self.list_payment_webhook_deliveries_impl(filter).await
    }

    async fn count_payment_webhook_deliveries(
        &self,
        filter: &crate::store::AdminWebhookFilter,
    ) -> Result<u64, StateError> {
        self.count_payment_webhook_deliveries_impl(filter).await
    }

    async fn update_payment_webhook_replay_result(
        &self,
        delivery_id: &str,
        status: orbit_core::WebhookDeliveryStatus,
        error_message: Option<&str>,
        replayed_at: OffsetDateTime,
    ) -> Result<orbit_core::PaymentWebhookDelivery, StateError> {
        self.update_payment_webhook_replay_result_impl(
            delivery_id,
            status,
            error_message,
            replayed_at,
        )
        .await
    }

    async fn create_enterprise_lead(
        &self,
        lead: &orbit_core::EnterpriseLead,
    ) -> Result<orbit_core::EnterpriseLead, StateError> {
        self.create_enterprise_lead_impl(lead).await
    }

    async fn list_enterprise_leads(
        &self,
        filter: &crate::store::AdminLeadFilter,
    ) -> Result<Vec<orbit_core::EnterpriseLead>, StateError> {
        self.list_enterprise_leads_impl(filter).await
    }

    async fn get_enterprise_lead(
        &self,
        lead_id: &str,
    ) -> Result<Option<orbit_core::EnterpriseLead>, StateError> {
        self.get_enterprise_lead_impl(lead_id).await
    }

    async fn update_enterprise_lead(
        &self,
        lead_id: &str,
        patch: &crate::store::UpdateEnterpriseLeadParams,
    ) -> Result<orbit_core::EnterpriseLead, StateError> {
        self.update_enterprise_lead_impl(lead_id, patch).await
    }

    async fn create_enterprise_license_record(
        &self,
        record: &orbit_core::EnterpriseLicenseRecord,
    ) -> Result<orbit_core::EnterpriseLicenseRecord, StateError> {
        self.create_enterprise_license_record_impl(record).await
    }

    async fn list_enterprise_license_records(
        &self,
        filter: &crate::store::AdminLicenseFilter,
    ) -> Result<Vec<orbit_core::EnterpriseLicenseRecord>, StateError> {
        self.list_enterprise_license_records_impl(filter).await
    }

    async fn get_enterprise_license_record(
        &self,
        registry_id: &str,
    ) -> Result<Option<orbit_core::EnterpriseLicenseRecord>, StateError> {
        self.get_enterprise_license_record_impl(registry_id).await
    }

    async fn update_enterprise_license_record(
        &self,
        registry_id: &str,
        patch: &crate::store::UpdateEnterpriseLicenseParams,
    ) -> Result<orbit_core::EnterpriseLicenseRecord, StateError> {
        self.update_enterprise_license_record_impl(registry_id, patch)
            .await
    }

    async fn create_support_ticket(
        &self,
        ticket: &orbit_core::SupportTicketRecord,
    ) -> Result<orbit_core::SupportTicketRecord, StateError> {
        self.create_support_ticket_impl(ticket).await
    }

    async fn get_support_ticket(
        &self,
        ticket_id: &str,
    ) -> Result<Option<orbit_core::SupportTicketRecord>, StateError> {
        self.get_support_ticket_impl(ticket_id).await
    }

    async fn list_support_tickets(
        &self,
        filter: &crate::store::SupportTicketFilter,
    ) -> Result<(Vec<orbit_core::SupportTicketRecord>, u64), StateError> {
        self.list_support_tickets_impl(filter).await
    }

    async fn update_support_ticket(
        &self,
        ticket_id: &str,
        patch: &crate::store::UpdateSupportTicketParams,
    ) -> Result<Option<orbit_core::SupportTicketRecord>, StateError> {
        self.update_support_ticket_impl(ticket_id, patch).await
    }

    async fn record_error_occurrence(
        &self,
        params: &crate::store::RecordErrorOccurrenceParams,
    ) -> Result<orbit_core::ErrorGroupRecord, StateError> {
        self.record_error_occurrence_impl(params).await
    }

    async fn list_error_groups(
        &self,
        filter: &crate::store::ErrorGroupFilter,
    ) -> Result<(Vec<orbit_core::ErrorGroupRecord>, u64), StateError> {
        self.list_error_groups_impl(filter).await
    }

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
    > {
        self.get_error_group_with_samples_impl(fingerprint, sample_limit)
            .await
    }

    async fn list_error_samples_for_tenant(
        &self,
        tenant_id: &str,
        limit: usize,
    ) -> Result<Vec<orbit_core::ErrorSampleRecord>, StateError> {
        self.list_error_samples_for_tenant_impl(tenant_id, limit)
            .await
    }

    async fn update_error_group(
        &self,
        fingerprint: &str,
        status: Option<&str>,
        admin_notes: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::ErrorGroupRecord>, StateError> {
        self.update_error_group_impl(fingerprint, status, admin_notes, now)
            .await
    }

    async fn record_rate_limit_event(
        &self,
        event: &orbit_core::RateLimitEventRecord,
    ) -> Result<(), StateError> {
        self.record_rate_limit_event_impl(event).await
    }

    async fn list_rate_limit_events(
        &self,
        filter: &crate::store::RateLimitEventFilter,
    ) -> Result<(Vec<orbit_core::RateLimitEventRecord>, u64), StateError> {
        self.list_rate_limit_events_impl(filter).await
    }

    async fn get_tenant_rate_limit_override(
        &self,
        tenant_id: &str,
    ) -> Result<Option<orbit_core::TenantRateLimitOverrideRecord>, StateError> {
        self.get_tenant_rate_limit_override_impl(tenant_id).await
    }

    async fn list_active_tenant_rate_limit_overrides(
        &self,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::TenantRateLimitOverrideRecord>, StateError> {
        self.list_active_tenant_rate_limit_overrides_impl(now).await
    }

    async fn upsert_tenant_rate_limit_override(
        &self,
        record: &orbit_core::TenantRateLimitOverrideRecord,
    ) -> Result<orbit_core::TenantRateLimitOverrideRecord, StateError> {
        self.upsert_tenant_rate_limit_override_impl(record).await
    }

    async fn list_ip_access_rules(
        &self,
    ) -> Result<Vec<orbit_core::IpAccessRuleRecord>, StateError> {
        self.list_ip_access_rules_impl().await
    }

    async fn create_ip_access_rule(
        &self,
        rule: &orbit_core::IpAccessRuleRecord,
    ) -> Result<orbit_core::IpAccessRuleRecord, StateError> {
        self.create_ip_access_rule_impl(rule).await
    }

    async fn delete_ip_access_rule(
        &self,
        rule_id: &str,
    ) -> Result<Option<orbit_core::IpAccessRuleRecord>, StateError> {
        self.delete_ip_access_rule_impl(rule_id).await
    }

    async fn list_tenant_feature_flags(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<orbit_core::TenantFeatureFlagRecord>, StateError> {
        self.list_tenant_feature_flags_impl(tenant_id).await
    }

    async fn upsert_tenant_feature_flag(
        &self,
        flag: &orbit_core::TenantFeatureFlagRecord,
    ) -> Result<orbit_core::TenantFeatureFlagRecord, StateError> {
        self.upsert_tenant_feature_flag_impl(flag).await
    }

    async fn create_tenant_notice(
        &self,
        notice: &orbit_core::TenantNoticeRecord,
    ) -> Result<orbit_core::TenantNoticeRecord, StateError> {
        self.create_tenant_notice_impl(notice).await
    }

    async fn list_all_tenant_notices(
        &self,
    ) -> Result<Vec<orbit_core::TenantNoticeRecord>, StateError> {
        self.list_all_tenant_notices_impl().await
    }

    async fn update_tenant_notice_active(
        &self,
        notice_id: &str,
        active: bool,
    ) -> Result<Option<orbit_core::TenantNoticeRecord>, StateError> {
        self.update_tenant_notice_active_impl(notice_id, active)
            .await
    }

    async fn list_effective_notices_for_tenant(
        &self,
        tenant_id: &str,
        is_suspended: bool,
        is_low_balance: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::TenantNoticeRecord>, StateError> {
        self.list_effective_notices_for_tenant_impl(tenant_id, is_suspended, is_low_balance, now)
            .await
    }

    async fn dismiss_tenant_notice(
        &self,
        notice_id: &str,
        tenant_id: &str,
        now: OffsetDateTime,
    ) -> Result<bool, StateError> {
        self.dismiss_tenant_notice_impl(notice_id, tenant_id, now)
            .await
    }

    async fn get_admin_anomalies(
        &self,
        window_hours: u64,
        now: OffsetDateTime,
    ) -> Result<crate::store::AdminAnomaliesSnapshot, StateError> {
        self.get_admin_anomalies_impl(window_hours, now).await
    }

    async fn list_coupons(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<orbit_core::CouponRecord>, u64), StateError> {
        self.list_coupons_impl(limit, offset).await
    }

    async fn get_coupon_by_code(
        &self,
        code: &str,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError> {
        self.get_coupon_by_code_impl(code).await
    }

    async fn create_coupon(
        &self,
        coupon: &orbit_core::CouponRecord,
    ) -> Result<orbit_core::CouponRecord, StateError> {
        self.create_coupon_impl(coupon).await
    }

    async fn update_coupon(
        &self,
        coupon_id: &str,
        description: Option<&str>,
        active: Option<bool>,
        max_redemptions: Option<i64>,
        expires_at: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError> {
        self.update_coupon_impl(
            coupon_id,
            description,
            active,
            max_redemptions,
            expires_at,
            now,
        )
        .await
    }

    async fn delete_coupon(
        &self,
        coupon_id: &str,
    ) -> Result<Option<orbit_core::CouponRecord>, StateError> {
        self.delete_coupon_impl(coupon_id).await
    }

    async fn list_coupon_redemptions(
        &self,
        coupon_id: Option<&str>,
        tenant_id: Option<&str>,
    ) -> Result<Vec<orbit_core::CouponRedemptionRecord>, StateError> {
        self.list_coupon_redemptions_impl(coupon_id, tenant_id)
            .await
    }

    async fn count_tenant_coupon_redemptions(
        &self,
        coupon_id: &str,
        tenant_id: &str,
    ) -> Result<i64, StateError> {
        self.count_tenant_coupon_redemptions_impl(coupon_id, tenant_id)
            .await
    }

    async fn redeem_fixed_credit_coupon_atomic(
        &self,
        code: &str,
        tenant_id: &orbit_core::TenantId,
        redeemed_by: &str,
        now: OffsetDateTime,
    ) -> Result<(orbit_core::CouponRedemptionRecord, i64), StateError> {
        self.redeem_fixed_credit_coupon_atomic_impl(code, tenant_id, redeemed_by, now)
            .await
    }

    async fn list_cms_revisions(
        &self,
    ) -> Result<Vec<orbit_core::SiteCmsRevisionRecord>, StateError> {
        self.list_cms_revisions_impl().await
    }

    async fn upsert_cms_draft(
        &self,
        content_json: &serde_json::Value,
        change_note: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<orbit_core::SiteCmsRevisionRecord, StateError> {
        self.upsert_cms_draft_impl(content_json, change_note, actor, now)
            .await
    }

    async fn publish_cms_draft(
        &self,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError> {
        self.publish_cms_draft_impl(actor, now).await
    }

    async fn rollback_cms_revision(
        &self,
        revision_id: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError> {
        self.rollback_cms_revision_impl(revision_id, actor, now)
            .await
    }

    async fn get_published_cms(
        &self,
    ) -> Result<Option<orbit_core::SiteCmsRevisionRecord>, StateError> {
        self.get_published_cms_impl().await
    }

    async fn create_media_asset(
        &self,
        asset: &orbit_core::SiteMediaAssetRecord,
    ) -> Result<orbit_core::SiteMediaAssetRecord, StateError> {
        self.create_media_asset_impl(asset).await
    }

    async fn list_media_assets(&self) -> Result<Vec<orbit_core::SiteMediaAssetRecord>, StateError> {
        self.list_media_assets_impl().await
    }

    async fn get_media_asset(
        &self,
        media_id: &str,
    ) -> Result<Option<orbit_core::SiteMediaAssetRecord>, StateError> {
        self.get_media_asset_impl(media_id).await
    }

    async fn delete_media_asset(
        &self,
        media_id: &str,
    ) -> Result<Option<orbit_core::SiteMediaAssetRecord>, StateError> {
        self.delete_media_asset_impl(media_id).await
    }

    async fn list_status_incidents(
        &self,
        public_only: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<orbit_core::StatusIncidentRecord>, StateError> {
        self.list_status_incidents_impl(public_only, now).await
    }

    async fn create_status_incident(
        &self,
        inc: &orbit_core::StatusIncidentRecord,
    ) -> Result<orbit_core::StatusIncidentRecord, StateError> {
        self.create_status_incident_impl(inc).await
    }

    async fn update_status_incident(
        &self,
        incident_id: &str,
        status: Option<&str>,
        severity: Option<&str>,
        update_message: Option<&str>,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::StatusIncidentRecord>, StateError> {
        self.update_status_incident_impl(incident_id, status, severity, update_message, actor, now)
            .await
    }

    async fn delete_status_incident(
        &self,
        incident_id: &str,
    ) -> Result<Option<orbit_core::StatusIncidentRecord>, StateError> {
        self.delete_status_incident_impl(incident_id).await
    }

    async fn list_changelog_entries(
        &self,
        published_only: bool,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<orbit_core::ChangelogEntryRecord>, u64), StateError> {
        self.list_changelog_entries_impl(published_only, limit, offset)
            .await
    }

    async fn create_changelog_entry(
        &self,
        entry: &orbit_core::ChangelogEntryRecord,
    ) -> Result<orbit_core::ChangelogEntryRecord, StateError> {
        self.create_changelog_entry_impl(entry).await
    }

    async fn update_changelog_entry(
        &self,
        entry_id: &str,
        title: Option<&str>,
        summary_md: Option<&str>,
        category: Option<&str>,
        published: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<Option<orbit_core::ChangelogEntryRecord>, StateError> {
        self.update_changelog_entry_impl(entry_id, title, summary_md, category, published, now)
            .await
    }

    async fn delete_changelog_entry(
        &self,
        entry_id: &str,
    ) -> Result<Option<orbit_core::ChangelogEntryRecord>, StateError> {
        self.delete_changelog_entry_impl(entry_id).await
    }

    async fn list_credit_packs(
        &self,
        active_only: bool,
    ) -> Result<Vec<orbit_core::CreditPackRecord>, StateError> {
        self.list_credit_packs_impl(active_only).await
    }

    async fn create_credit_pack(
        &self,
        pack: &orbit_core::CreditPackRecord,
    ) -> Result<orbit_core::CreditPackRecord, StateError> {
        self.create_credit_pack_impl(pack).await
    }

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
    ) -> Result<Option<orbit_core::CreditPackRecord>, StateError> {
        self.update_credit_pack_impl(
            pack_id,
            label,
            amount_minor,
            credit_value_nano_usd,
            bonus_bps,
            badge_text,
            sort_order,
            active,
            updated_by,
            now,
        )
        .await
    }

    async fn delete_credit_pack(
        &self,
        pack_id: &str,
    ) -> Result<Option<orbit_core::CreditPackRecord>, StateError> {
        self.delete_credit_pack_impl(pack_id).await
    }
}

pub(super) fn row_to_provider(row: &PgRow) -> Result<crate::store::StoredProvider, StateError> {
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

pub(super) fn row_to_pg_tenant(
    r: &sqlx::postgres::PgRow,
) -> Result<orbit_core::TenantRecord, StateError> {
    Ok(orbit_core::TenantRecord {
        tenant_id: orbit_core::TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        display_name: r.try_get("display_name")?,
        status: serde_json::from_value(json!(r.try_get::<String, _>("status")?))?,
        quota: serde_json::from_str(&r.try_get::<String, _>("quota_json")?)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

pub(super) fn row_to_pg_api_key(
    r: &sqlx::postgres::PgRow,
) -> Result<crate::store::StoredApiKey, StateError> {
    let expires_str: Option<String> = r.try_get("expires_at")?;
    let revoked_str: Option<String> = r.try_get("revoked_at")?;
    let last_used_str: Option<String> = r.try_get("last_used_at").ok().flatten();
    Ok(crate::store::StoredApiKey {
        key_id: parse_uuid_str(&r.try_get::<String, _>("key_id")?)?,
        tenant_id: orbit_core::TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
        name: r.try_get("name")?,
        project_id: r.try_get("project_id").ok().flatten(),
        key_prefix: r.try_get("key_prefix")?,
        key_suffix: r.try_get("key_suffix").ok().flatten(),
        key_hash_sha256: r.try_get("key_hash_sha256")?,
        encrypted_secret_blob: r.try_get("encrypted_secret_blob").ok().flatten(),
        roles: serde_json::from_str(&r.try_get::<String, _>("roles_json")?)?,
        expires_at: expires_str.as_deref().map(parse_ts).transpose()?,
        revoked_at: revoked_str.as_deref().map(parse_ts).transpose()?,
        last_used_at: last_used_str.as_deref().map(parse_ts).transpose()?,
        total_requests: r.try_get("total_requests").unwrap_or(0),
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}
