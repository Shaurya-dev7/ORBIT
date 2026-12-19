//! `SqliteStore` implementation (`ORBIT Local`) with WAL mode, foreign keys,
//! `sqlite_version() >= 3.51.3` check, fenced updates, and Durable-First event appends.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    authorize_state_read_any, authorize_state_write_any, can_acquire_lease,
    check_mailbox_rate_limit, evaluate_barrier, evaluate_dag_readiness, evaluate_state_write,
    evaluate_supervision, exclusive_state_lease_key, validate_dag, validate_lease_owner,
    validate_mailbox_or_topic_name, validate_payload_against_schema, validate_registration,
    validate_state_key_and_namespace, validate_task_admission, verify_idempotent_lookup, AgentId,
    AgentSpec, AttemptEpoch, AuthorizationDecision, BarrierDecision, BarrierId, BarrierSpec,
    BarrierStatus, BarrierTimeoutPolicy, BudgetDelta, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, CheckpointRecord, ConflictPolicy, ContentDigest, ContextBundle,
    ContextBundleId, CoreError, DagFailurePolicy, DagNodeSnapshot, EffectId, EffectRecord,
    EffectResolutionSource, EffectStatus, EffectTransition, EventKind, EventRecord, EventSeq,
    ExecutionMode, ExecutionPlan, GrantId, IdempotencyKey, LeaseRecord, MessageEnvelope, MessageId,
    MessageStatus, ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, NanoUsd,
    PayloadRef, PlanId, PlannerConfig, PriorityCounts, StateAcl, StateConflictDecision, StateScope,
    StateWriteEvaluationInput, StepKey, SupervisionDecision, SupervisionPolicy, TaintState, TaskId,
    TaskRecord, TaskState, TaskTransitionTrigger, ToolId, ToolKind, ToolReplayPolicy,
    ToolSideEffectClass, ToolSpec, ToolTrustLevel, VerificationId, WorkflowId,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};
use tracing::warn;
use uuid::Uuid;

use crate::artifact::{ArtifactStore, LocalArtifactStore};
use crate::error::StateError;
use crate::store::{
    AcquireLeaseParams, CachedLlmResponse, CreateBarrierParams, DagEdge, DeleteStateParams,
    MetricsSnapshot, ModelMetrics, PublishTopicMessageParams, PutCachedLlmParams, ReadStateParams,
    ReceiveMailboxParams, RecordEventParams, RecordPlanRevisionParams, RecordVerificationParams,
    ReleaseLeaseParams, RenewLeaseParams, SaveContextBundleParams, SaveExecutionPlanParams,
    SendMailboxMessageParams, SettleLlmCallParams, SpawnChildParams, StartupReconciliationReport,
    StateCallerContext, StateStore, StateTxOperation, StateTxParams, StateTxResult, StorageHealth,
    StoredBarrier, StoredExecutionPlan, StoredLease, StoredMailboxMessage, StoredModel,
    StoredPlanRevision, StoredStateConflict, StoredStateEntry, StoredStateSummary, StoredTask,
    StoredTopicSubscription, StoredVerification, StoredWorker, SubmitDagParams, SubmitDagResult,
    SubmitTaskParams, SubscribeTopicParams, SupervisionOutcome, SyncReconcileReport, ToolMetrics,
    UpdateExecutionPlanParams, UsageRecordParams, WorkflowSummaryData, WriteStateParams,
};

/// Minimum SQLite version pinned to fix BOTH the 3.51.3 WAL-reset bug and
/// `RUSTSEC-2026-0459` (`CVE-2026-119375`).
pub const MIN_SQLITE_VERSION: (u32, u32, u32) = (3, 54, 0);

/// SQLite WAL durability mode (`Full` default; `Normal` opt-in via `ORBIT_SQLITE_SYNC=normal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqliteSynchronousMode {
    #[default]
    Full,
    Normal,
}

impl SqliteSynchronousMode {
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("ORBIT_SQLITE_SYNC") {
            Ok(v) if v.eq_ignore_ascii_case("normal") => Self::Normal,
            _ => Self::Full,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Normal => "normal",
        }
    }
}

/// Configuration for [`SqliteStore`] reader/writer pools and version enforcement.
#[derive(Debug, Clone)]
pub struct SqliteConfig {
    pub reader_max_connections: u32,
    pub busy_timeout: Duration,
    pub enforce_min_sqlite_version: bool,
    pub min_sqlite_version: (u32, u32, u32),
    pub synchronous_mode: SqliteSynchronousMode,
    pub mailbox_rate_limit_max: usize,
    pub mailbox_rate_limit_window_secs: i64,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        let rl_max = std::env::var("ORBIT_MAILBOX_RATE_MAX")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50);
        let rl_win = std::env::var("ORBIT_MAILBOX_RATE_WINDOW_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        Self {
            reader_max_connections: 4,
            busy_timeout: Duration::from_millis(5000),
            enforce_min_sqlite_version: true,
            min_sqlite_version: MIN_SQLITE_VERSION,
            synchronous_mode: SqliteSynchronousMode::Full,
            mailbox_rate_limit_max: rl_max,
            mailbox_rate_limit_window_secs: rl_win,
        }
    }
}

/// WAL checkpoint mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalCheckpointMode {
    Passive,
    Truncate,
}

/// Statistics returned by `PRAGMA wal_checkpoint(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalCheckpointStats {
    pub busy: i64,
    pub log_frames: i64,
    pub checkpointed_frames: i64,
}

/// Values larger than this inline threshold offload automatically to `LocalArtifactStore`.
pub const BLACKBOARD_INLINE_MAX_BYTES: usize = 8192;

type QueueLockKey = (StateScope, String, String);

/// SQLite-backed [`StateStore`] for single-node `ORBIT Local` with strict reader/writer separation.
#[derive(Debug, Clone)]
pub struct SqliteStore {
    writer_pool: SqlitePool,
    reader_pool: SqlitePool,
    synchronous_mode: SqliteSynchronousMode,
    default_artifacts: LocalArtifactStore,
    state_queue_locks: Arc<tokio::sync::Mutex<HashMap<QueueLockKey, Arc<tokio::sync::Mutex<()>>>>>,
    mailbox_rate_limit_max: Arc<AtomicUsize>,
    mailbox_rate_limit_window_secs: Arc<AtomicI64>,
}

impl SqliteStore {
    /// Opens (or creates) a SQLite database at `db_path`, enabling WAL + `PRAGMA foreign_keys = ON`.
    pub async fn connect(
        db_path: &Path,
        enforce_min_sqlite_version: bool,
    ) -> Result<Self, StateError> {
        let cfg = SqliteConfig {
            enforce_min_sqlite_version,
            ..Default::default()
        };
        Self::connect_with_config(db_path, cfg).await
    }

    /// Opens (or creates) a SQLite database using explicit [`SqliteConfig`].
    pub async fn connect_with_config(
        db_path: &Path,
        config: SqliteConfig,
    ) -> Result<Self, StateError> {
        let sync_pragma = match config.synchronous_mode {
            SqliteSynchronousMode::Full => SqliteSynchronous::Full,
            SqliteSynchronousMode::Normal => SqliteSynchronous::Normal,
        };
        let writer_opts = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .synchronous(sync_pragma)
            .busy_timeout(config.busy_timeout)
            .pragma("cache_size", "-16000")
            .pragma("temp_store", "MEMORY");

        let writer_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(writer_opts)
            .await?;

        sqlx::migrate!("./migrations").run(&writer_pool).await?;

        let reader_opts = SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true)
            .foreign_keys(true)
            .busy_timeout(config.busy_timeout)
            .pragma("query_only", "ON")
            .pragma("cache_size", "-16000")
            .pragma("temp_store", "MEMORY");

        let reader_pool = SqlitePoolOptions::new()
            .max_connections(config.reader_max_connections.max(1))
            .connect_with(reader_opts)
            .await?;

        let artifact_root = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let store = Self {
            writer_pool,
            reader_pool,
            synchronous_mode: config.synchronous_mode,
            default_artifacts: LocalArtifactStore::new(artifact_root),
            state_queue_locks: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            mailbox_rate_limit_max: Arc::new(AtomicUsize::new(config.mailbox_rate_limit_max)),
            mailbox_rate_limit_window_secs: Arc::new(AtomicI64::new(
                config.mailbox_rate_limit_window_secs,
            )),
        };
        let version_str = store.sqlite_version().await?;
        if !version_meets_minimum(&version_str, config.min_sqlite_version) {
            if config.enforce_min_sqlite_version {
                store.close().await;
                return Err(StateError::UnsupportedSqliteVersion {
                    found: version_str,
                    minimum: format!(
                        "{}.{}.{}",
                        config.min_sqlite_version.0,
                        config.min_sqlite_version.1,
                        config.min_sqlite_version.2
                    ),
                });
            }
            warn!(
                sqlite_version = %version_str,
                required = %format!(
                    "{}.{}.{}",
                    config.min_sqlite_version.0,
                    config.min_sqlite_version.1,
                    config.min_sqlite_version.2
                ),
                "bundled SQLite version is below pinned minimum"
            );
        }

        Ok(store)
    }

    /// Dynamically overrides per-mailbox sliding-window rate-limit parameters.
    pub fn set_mailbox_rate_limit(&self, max_messages: usize, window_secs: i64) {
        self.mailbox_rate_limit_max
            .store(max_messages, AtomicOrdering::Relaxed);
        self.mailbox_rate_limit_window_secs
            .store(window_secs, AtomicOrdering::Relaxed);
    }

    /// Returns (creating if needed) the per-key async mutex used when `SerializeQueue` is active.
    async fn queue_lock_for(&self, key: QueueLockKey) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.state_queue_locks.lock().await;
        Arc::clone(
            map.entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Starts an explicit `BEGIN IMMEDIATE` write transaction on `writer_pool`.
    pub async fn begin_immediate(&self) -> Result<Transaction<'_, Sqlite>, StateError> {
        Ok(self.writer_pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// Exposes `reader_pool` for read-only diagnostics and tests.
    #[must_use]
    pub fn reader_pool(&self) -> &SqlitePool {
        &self.reader_pool
    }

    /// Exposes `writer_pool` for transaction atomicity tests.
    #[must_use]
    pub fn writer_pool(&self) -> &SqlitePool {
        &self.writer_pool
    }

    /// Runs `PRAGMA wal_checkpoint(PASSIVE | TRUNCATE)` on `writer_pool`.
    pub async fn wal_checkpoint(
        &self,
        mode: WalCheckpointMode,
    ) -> Result<WalCheckpointStats, StateError> {
        let sql = match mode {
            WalCheckpointMode::Passive => "PRAGMA wal_checkpoint(PASSIVE)",
            WalCheckpointMode::Truncate => "PRAGMA wal_checkpoint(TRUNCATE)",
        };
        let row: (i64, i64, i64) = sqlx::query_as(sql).fetch_one(&self.writer_pool).await?;
        Ok(WalCheckpointStats {
            busy: row.0,
            log_frames: row.1,
            checkpointed_frames: row.2,
        })
    }

    /// Creates a consistent transactional backup via `VACUUM INTO`, refusing to overwrite
    /// an existing destination file.
    pub async fn backup_to(&self, dest_path: &Path) -> Result<(), StateError> {
        if dest_path.exists() {
            return Err(StateError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "backup destination '{}' already exists",
                    dest_path.display()
                ),
            )));
        }
        let dest_str = dest_path.to_str().ok_or_else(|| {
            StateError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "backup destination path is not valid UTF-8",
            ))
        })?;
        sqlx::query("VACUUM INTO ?1")
            .bind(dest_str)
            .execute(&self.writer_pool)
            .await?;
        Ok(())
    }

    /// Checks `writer_pool`, `reader_pool`, `PRAGMA quick_check(1)`, and the active [`ArtifactStore`].
    pub async fn check_health(&self, artifacts: &dyn ArtifactStore) -> StorageHealth {
        let mut details: Vec<String> = Vec::new();

        let (sqlite_version, journal_mode, reader_pool_ok) =
            match (self.sqlite_version().await, self.journal_mode().await) {
                (Ok(ver), Ok(jm)) => (ver, jm, true),
                (Err(e), _) | (_, Err(e)) => {
                    details.push(format!("reader_pool error: {e}"));
                    ("unknown".to_string(), "unknown".to_string(), false)
                }
            };

        let (writer_pool_ok, integrity_ok) =
            match sqlx::query_as::<_, (String,)>("PRAGMA quick_check(1)")
                .fetch_one(&self.writer_pool)
                .await
            {
                Ok((res,)) => {
                    let ok = res.eq_ignore_ascii_case("ok");
                    if !ok {
                        details.push(format!("integrity quick_check failed: {res}"));
                    }
                    (true, ok)
                }
                Err(e) => {
                    details.push(format!("writer_pool error: {e}"));
                    (false, false)
                }
            };

        let artifact_health = artifacts.health_check().await;
        let artifact_store_ok = match artifact_health {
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

        let status = if !reader_pool_ok || !writer_pool_ok || !integrity_ok {
            "unhealthy"
        } else if !artifact_store_ok || !journal_mode.eq_ignore_ascii_case("wal") {
            "degraded"
        } else {
            "healthy"
        };

        StorageHealth {
            status: status.to_string(),
            sqlite_version: sqlite_version.clone(),
            journal_mode,
            reader_pool_ok,
            writer_pool_ok,
            integrity_ok,
            artifact_store_ok,
            synchronous_mode: Some(self.synchronous_mode.as_str().to_string()),
            detail: if details.is_empty() {
                None
            } else {
                Some(details.join("; "))
            },
            backend: Some("sqlite".to_string()),
            server_version: Some(sqlite_version),
            artifact_backend: Some(artifacts.backend_name().to_string()),
        }
    }

    /// Queries `SELECT sqlite_version()` via `reader_pool`.
    pub async fn sqlite_version(&self) -> Result<String, StateError> {
        let row: (String,) = sqlx::query_as("SELECT sqlite_version()")
            .fetch_one(&self.reader_pool)
            .await?;
        Ok(row.0)
    }

    /// Queries `PRAGMA journal_mode` via `reader_pool` (expected `"wal"`).
    pub async fn journal_mode(&self) -> Result<String, StateError> {
        let row: (String,) = sqlx::query_as("PRAGMA journal_mode")
            .fetch_one(&self.reader_pool)
            .await?;
        Ok(row.0)
    }

    /// Queries `PRAGMA foreign_keys` via `reader_pool` (expected `true`).
    pub async fn foreign_keys_enabled(&self) -> Result<bool, StateError> {
        let row: (i64,) = sqlx::query_as("PRAGMA foreign_keys")
            .fetch_one(&self.reader_pool)
            .await?;
        Ok(row.0 == 1)
    }

    /// Closes both reader and writer pools cleanly.
    pub async fn close(self) {
        self.reader_pool.close().await;
        self.writer_pool.close().await;
    }
}

fn version_meets_minimum(found: &str, min: (u32, u32, u32)) -> bool {
    let mut parts = found.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch) >= min
}

fn fmt_ts(ts: OffsetDateTime) -> Result<String, StateError> {
    ts.format(&Rfc3339)
        .map_err(|e| StateError::Timestamp(e.to_string()))
}

fn parse_ts(raw: &str) -> Result<OffsetDateTime, StateError> {
    OffsetDateTime::parse(raw, &Rfc3339).map_err(|e| StateError::Timestamp(e.to_string()))
}

fn parse_uuid(raw: &str) -> Result<Uuid, StateError> {
    Uuid::from_str(raw).map_err(|e| {
        StateError::Core(CoreError::InvalidIdentifier {
            reason: format!("invalid uuid '{raw}': {e}"),
        })
    })
}

fn enum_to_wire<T: serde::Serialize>(val: &T) -> Result<String, StateError> {
    let v = serde_json::to_value(val)?;
    Ok(v.as_str()
        .map(ToString::to_string)
        .unwrap_or_else(|| v.to_string()))
}

fn enum_from_wire<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, StateError> {
    let quoted = serde_json::to_string(raw)?;
    Ok(serde_json::from_str(&quoted)?)
}

struct NewEvent {
    ts: OffsetDateTime,
    workflow_id: WorkflowId,
    task_id: Option<TaskId>,
    attempt_epoch: Option<AttemptEpoch>,
    execution_mode: ExecutionMode,
    kind: EventKind,
    detail: serde_json::Value,
}

async fn append_event(tx: &mut Transaction<'_, Sqlite>, ev: NewEvent) -> Result<(), StateError> {
    let ts_str = fmt_ts(ev.ts)?;
    let wf_str = ev.workflow_id.as_uuid().to_string();
    let task_str = ev.task_id.map(|t| t.as_uuid().to_string());
    let epoch_i64 = ev.attempt_epoch.map(|e| e.as_u64() as i64);
    let mode_str = enum_to_wire(&ev.execution_mode)?;
    let kind_str = enum_to_wire(&ev.kind)?;
    let detail_str = serde_json::to_string(&ev.detail)?;

    sqlx::query(
        "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(ts_str)
    .bind(wf_str)
    .bind(task_str)
    .bind(epoch_i64)
    .bind(mode_str)
    .bind(kind_str)
    .bind(detail_str)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

fn row_to_agent(row: &SqliteRow) -> Result<AgentSpec, StateError> {
    let agent_id = AgentId::from_uuid(parse_uuid(row.try_get("agent_id")?)?);
    let version: String = row.try_get("version")?;
    let name: String = row.try_get("name")?;
    let runtime: String = row.try_get("runtime")?;
    let entrypoint: String = row.try_get("entrypoint")?;
    let cap_json: String = row.try_get("capability_ceiling_json")?;
    let budget_json: String = row.try_get("default_budget_json")?;
    let schema_ver: i64 = row.try_get("checkpoint_schema_version")?;
    let status_str: String = row.try_get("status")?;
    let created_str: String = row.try_get("created_at")?;

    Ok(AgentSpec {
        agent_id,
        version,
        name,
        runtime,
        entrypoint,
        capability_ceiling: serde_json::from_str(&cap_json)?,
        default_budget: serde_json::from_str(&budget_json)?,
        checkpoint_schema_version: schema_ver as u32,
        status: enum_from_wire(&status_str)?,
        created_at: parse_ts(&created_str)?,
    })
}

fn row_to_stored_task(row: &SqliteRow) -> Result<StoredTask, StateError> {
    let task_id = TaskId::from_uuid(parse_uuid(row.try_get("task_id")?)?);
    let workflow_id = WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?);
    let agent_id = AgentId::from_uuid(parse_uuid(row.try_get("agent_id")?)?);
    let agent_version: String = row.try_get("agent_version")?;
    let status_str: String = row.try_get("status")?;
    let epoch_i64: i64 = row.try_get("attempt_epoch")?;
    let priority: String = row.try_get("priority")?;
    let idem_str: String = row.try_get("idempotency_key")?;
    let digest_str: String = row.try_get("request_digest")?;
    let input_str: String = row.try_get("input_json")?;
    let output_str: Option<String> = row.try_get("output_json")?;
    let limits_str: String = row.try_get("budget_limits_json")?;
    let usage_str: String = row.try_get("budget_usage_json")?;
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    let mode_str: String = row.try_get("execution_mode")?;
    let source_str: Option<String> = row.try_get("source_task_id")?;
    let fork_after_step: Option<String> = row.try_get("fork_after_step")?;
    let taint_str: String = row.try_get("taint_state_json")?;
    let traceparent: Option<String> = row.try_get("traceparent")?;
    let deadline_str: Option<String> = row.try_get("deadline_at")?;
    let required_tags_str: String = row.try_get("required_tags_json")?;

    let state: TaskState = enum_from_wire(&status_str)?;
    let execution_mode: ExecutionMode = enum_from_wire(&mode_str)?;
    let taint_state: TaintState = serde_json::from_str(&taint_str)?;
    let deadline_at = deadline_str.as_deref().map(parse_ts).transpose()?;
    let required_tags: Vec<String> = serde_json::from_str(&required_tags_str)?;
    let parent_str: Option<String> = row.try_get("parent_task_id")?;
    let parent_task_id = parent_str
        .as_deref()
        .map(|s| parse_uuid(s).map(TaskId::from_uuid))
        .transpose()?;
    let dag_node_key: Option<String> = row.try_get("dag_node_key")?;
    let policy_str: String = row.try_get("dag_failure_policy")?;
    let dag_failure_policy = DagFailurePolicy::from_wire_str(&policy_str);
    let supervision_restarts: u32 = row
        .try_get::<i64, _>("supervision_restarts")
        .unwrap_or(0)
        .max(0) as u32;
    let source_task_id = source_str
        .as_deref()
        .map(|s| parse_uuid(s).map(TaskId::from_uuid))
        .transpose()?;
    let record = TaskRecord {
        id: task_id,
        workflow_id,
        agent_id,
        state,
        attempt_epoch: AttemptEpoch::new(epoch_i64 as u64),
        created_at: parse_ts(&created_str)?,
        updated_at: parse_ts(&updated_str)?,
        last_transition_reason: None,
    };

    Ok(StoredTask {
        record,
        agent_version,
        priority,
        idempotency_key: IdempotencyKey::new(idem_str)?,
        request_digest: ContentDigest::new(digest_str)?,
        input_json: serde_json::from_str(&input_str)?,
        output_json: output_str.map(|s| serde_json::from_str(&s)).transpose()?,
        budget_limits: serde_json::from_str(&limits_str)?,
        budget_usage: serde_json::from_str(&usage_str)?,
        execution_mode,
        source_task_id,
        fork_after_step,
        taint_state,
        traceparent,
        deadline_at,
        required_tags,
        parent_task_id,
        dag_node_key,
        dag_failure_policy,
        supervision_restarts,
    })
}

fn row_to_barrier(row: &SqliteRow) -> Result<StoredBarrier, StateError> {
    let barrier_id = BarrierId::from_uuid(parse_uuid(row.try_get("barrier_id")?)?);
    let workflow_id = WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?);
    let owner_task_id = TaskId::from_uuid(parse_uuid(row.try_get("owner_task_id")?)?);
    let barrier_key: Option<String> = row.try_get("barrier_key")?;
    let watched_str: String = row.try_get("watched_task_ids_json")?;
    let watched_raw: Vec<Uuid> = serde_json::from_str(&watched_str)?;
    let watched_task_ids = watched_raw.into_iter().map(TaskId::from_uuid).collect();
    let quorum_i64: i64 = row.try_get("quorum_count")?;
    let on_timeout_str: String = row.try_get("on_timeout")?;
    let timeout_str: Option<String> = row.try_get("timeout_at")?;
    let status_str: String = row.try_get("status")?;
    let result_str: Option<String> = row.try_get("result_json")?;
    let created_str: String = row.try_get("created_at")?;
    let resolved_str: Option<String> = row.try_get("resolved_at")?;

    Ok(StoredBarrier {
        barrier_id,
        workflow_id,
        owner_task_id,
        barrier_key,
        watched_task_ids,
        quorum_count: quorum_i64 as u32,
        on_timeout: BarrierTimeoutPolicy::from_wire_str(&on_timeout_str),
        timeout_at: timeout_str.as_deref().map(parse_ts).transpose()?,
        status: enum_from_wire::<BarrierStatus>(&status_str)?,
        result_json: result_str.map(|s| serde_json::from_str(&s)).transpose()?,
        created_at: parse_ts(&created_str)?,
        resolved_at: resolved_str.as_deref().map(parse_ts).transpose()?,
    })
}

async fn transition_task_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: TaskId,
    trigger: TaskTransitionTrigger,
    presented_epoch: Option<AttemptEpoch>,
    now: OffsetDateTime,
) -> Result<TaskRecord, StateError> {
    let row = sqlx::query(
        "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                priority, idempotency_key, request_digest, input_json, output_json,
                budget_limits_json, budget_usage_json, created_at, updated_at,
                execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
         FROM tasks WHERE task_id = ?1",
    )
    .bind(task_id.as_uuid().to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

    let stored = row_to_stored_task(&row)?;
    let execution_mode = stored.execution_mode;
    let mut record = stored.record;
    let prev_state = record.state;
    let prev_epoch = record.attempt_epoch;

    let res = match presented_epoch {
        Some(epoch) => record.transition_fenced(trigger, epoch, now),
        None => record.transition(trigger, now),
    };

    if let Err(err) = res {
        if matches!(
            err,
            CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
        ) {
            append_event(
                tx,
                NewEvent {
                    ts: now,
                    workflow_id: record.workflow_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(prev_epoch),
                    execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": prev_epoch,
                        "presented_epoch": presented_epoch,
                    }),
                },
            )
            .await?;
        }
        return Err(err.into());
    }

    let new_status = enum_to_wire(&record.state)?;
    let updated_str = fmt_ts(now)?;

    let set_queued = matches!(record.state, TaskState::Queued);
    let set_started = matches!(record.state, TaskState::Running);
    let set_completed = matches!(
        record.state,
        TaskState::Completed | TaskState::Failed | TaskState::Cancelled
    );
    let set_rec_started = matches!(record.state, TaskState::Recovering);
    let set_rec_completed =
        prev_state == TaskState::Recovering && record.state != TaskState::Recovering;

    let result = sqlx::query(
        "UPDATE tasks
         SET status = ?1,
             attempt_epoch = ?2,
             updated_at = ?3,
             queued_at = CASE WHEN ?6 THEN COALESCE(queued_at, ?3) ELSE queued_at END,
             started_at = CASE WHEN ?7 THEN COALESCE(started_at, ?3) ELSE started_at END,
             completed_at = CASE WHEN ?8 THEN ?3 ELSE completed_at END,
             last_recovery_started_at = CASE WHEN ?9 THEN ?3 ELSE last_recovery_started_at END,
             last_recovery_completed_at = CASE WHEN ?10 THEN ?3 ELSE last_recovery_completed_at END
         WHERE task_id = ?4 AND attempt_epoch = ?5",
    )
    .bind(new_status)
    .bind(record.attempt_epoch.as_u64() as i64)
    .bind(&updated_str)
    .bind(task_id.as_uuid().to_string())
    .bind(prev_epoch.as_u64() as i64)
    .bind(set_queued)
    .bind(set_started)
    .bind(set_completed)
    .bind(set_rec_started)
    .bind(set_rec_completed)
    .execute(&mut **tx)
    .await?;

    if result.rows_affected() == 0 {
        return Err(CoreError::StaleEpoch {
            expected: prev_epoch,
            presented: presented_epoch.unwrap_or(prev_epoch),
        }
        .into());
    }

    append_event(
        tx,
        NewEvent {
            ts: now,
            workflow_id: record.workflow_id,
            task_id: Some(task_id),
            attempt_epoch: Some(record.attempt_epoch),
            execution_mode,
            kind: EventKind::TaskStateChanged,
            detail: serde_json::json!({
                "from": prev_state,
                "to": record.state,
                "reason": record.last_transition_reason,
            }),
        },
    )
    .await?;

    Ok(record)
}

fn row_to_tool(row: &SqliteRow) -> Result<ToolSpec, StateError> {
    let tool_id = ToolId::from_uuid(parse_uuid(row.try_get("tool_id")?)?);
    let kind_str: String = row.try_get("kind")?;
    let trust_str: String = row.try_get("trust_level")?;
    let se_str: String = row.try_get("side_effect_class")?;
    let rp_str: String = row.try_get("default_replay_policy")?;
    let digest_str: String = row.try_get("pinned_definition_digest")?;
    let quarantined_i64: i64 = row.try_get("quarantined")?;
    let timeout_i64: i64 = row.try_get("timeout_ms")?;
    let created_str: String = row.try_get("created_at")?;
    let sandbox_policy = row
        .try_get::<Option<String>, _>("sandbox_policy_json")
        .ok()
        .flatten()
        .map(|s| serde_json::from_str(&s))
        .transpose()?;
    let wasm_artifact_ref = row
        .try_get::<Option<String>, _>("wasm_artifact_ref_json")
        .ok()
        .flatten()
        .map(|s| serde_json::from_str(&s))
        .transpose()?;

    Ok(ToolSpec {
        tool_id,
        name: row.try_get("name")?,
        kind: enum_from_wire::<ToolKind>(&kind_str)?,
        description: row.try_get("description")?,
        input_schema_json: row.try_get("input_schema_json")?,
        pinned_definition_digest: ContentDigest::new(digest_str)?,
        trust_level: enum_from_wire::<ToolTrustLevel>(&trust_str)?,
        side_effect_class: enum_from_wire::<ToolSideEffectClass>(&se_str)?,
        default_replay_policy: enum_from_wire::<ToolReplayPolicy>(&rp_str)?,
        endpoint_url: row.try_get("endpoint_url")?,
        root_dir: row.try_get("root_dir")?,
        quarantined: quarantined_i64 != 0,
        timeout_ms: timeout_i64 as u64,
        sandbox_policy,
        wasm_artifact_ref,
        created_at: parse_ts(&created_str)?,
    })
}

fn row_to_effect(row: &SqliteRow) -> Result<EffectRecord, StateError> {
    let effect_id = EffectId::from_uuid(parse_uuid(row.try_get("effect_id")?)?);
    let task_id = TaskId::from_uuid(parse_uuid(row.try_get("task_id")?)?);
    let epoch_i64: i64 = row.try_get("attempt_epoch")?;
    let cap_str: String = row.try_get("capability_json")?;
    let idem_str: String = row.try_get("idempotency_key")?;
    let digest_str: String = row.try_get("request_digest")?;
    let status_str: String = row.try_get("status")?;
    let receipt_str: Option<String> = row.try_get("receipt_ref_json")?;
    let res_str: Option<String> = row.try_get("resolution_json")?;
    let updated_str: String = row.try_get("updated_at")?;

    let capability: Capability = serde_json::from_str(&cap_str)?;
    let status: EffectStatus = enum_from_wire(&status_str)?;
    let receipt_ref: Option<PayloadRef> =
        receipt_str.map(|s| serde_json::from_str(&s)).transpose()?;
    let resolution_source: Option<EffectResolutionSource> =
        res_str.map(|s| serde_json::from_str(&s)).transpose()?;

    Ok(EffectRecord {
        effect_id,
        task_id,
        attempt_epoch: AttemptEpoch::new(epoch_i64 as u64),
        capability,
        idempotency_key: IdempotencyKey::new(idem_str)?,
        request_digest: ContentDigest::new(digest_str)?,
        status,
        receipt_ref,
        resolution_source,
        updated_at: parse_ts(&updated_str)?,
    })
}

#[async_trait::async_trait]
impl StateStore for SqliteStore {
    fn set_mailbox_rate_limit(&self, max_messages: usize, window_secs: i64) {
        SqliteStore::set_mailbox_rate_limit(self, max_messages, window_secs);
    }

    async fn check_health(&self, artifacts: &dyn ArtifactStore) -> StorageHealth {
        SqliteStore::check_health(self, artifacts).await
    }

    async fn register_agent(&self, spec: &AgentSpec) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        let existing_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .fetch_optional(&mut *tx)
        .await?;

        let existing = existing_row.as_ref().map(row_to_agent).transpose()?;
        validate_registration(existing.as_ref(), spec)?;

        if existing.is_some() {
            // Identical re-registration is idempotent.
            tx.commit().await?;
            return Ok(());
        }

        let cap_json = serde_json::to_string(&spec.capability_ceiling)?;
        let budget_json = serde_json::to_string(&spec.default_budget)?;
        let status_str = enum_to_wire(&spec.status)?;
        let created_str = fmt_ts(spec.created_at)?;

        sqlx::query(
            "INSERT INTO agents (agent_id, version, name, runtime, entrypoint,
                                 capability_ceiling_json, default_budget_json,
                                 checkpoint_schema_version, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .bind(&spec.name)
        .bind(&spec.runtime)
        .bind(&spec.entrypoint)
        .bind(cap_json)
        .bind(budget_json)
        .bind(i64::from(spec.checkpoint_schema_version))
        .bind(status_str)
        .bind(created_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: spec.created_at,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::AgentRegistered,
                detail: serde_json::json!({
                    "agent_id": spec.agent_id,
                    "version": spec.version,
                    "runtime": spec.runtime,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn get_agent(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError> {
        let row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(agent_id.as_uuid().to_string())
        .bind(version)
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_agent).transpose()
    }

    async fn get_agents_by_id(&self, agent_id: AgentId) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 ORDER BY created_at ASC",
        )
        .bind(agent_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_agent).collect()
    }

    async fn list_agents(&self) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_agent).collect()
    }

    async fn ensure_workflow(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        limits.validate()?;
        let ts_str = fmt_ts(now)?;
        sqlx::query(
            "INSERT OR IGNORE INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'active', ?4, ?5)",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    async fn submit_task(&self, params: SubmitTaskParams) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        // Check idempotency key on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        // Validate registered agent status and capability ceiling
        let agent_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!(
                "agent {}@{} not registered",
                params.agent_id, params.agent_version
            ))
        })?;

        let agent_spec = row_to_agent(&agent_row)?;
        validate_task_admission(&agent_spec, &params.requested_caps, params.now)?;
        params.budget_limits.validate()?;

        let record = TaskRecord::new(
            params.task_id,
            params.workflow_id,
            params.agent_id,
            params.now,
        );
        let status_str = enum_to_wire(&record.state)?;
        let ts_str = fmt_ts(params.now)?;
        let deadline_str = params.deadline_at.map(fmt_ts).transpose()?;
        let tags_json = serde_json::to_string(&params.required_tags)?;

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                deadline_at, required_tags_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(status_str)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(deadline_str.as_deref())
        .bind(&tags_json)
        .execute(&mut *tx)
        .await?;

        for grant in params.requested_caps.grants() {
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            )
            .bind(grant.id.as_uuid().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(serde_json::to_string(&grant.capability)?)
            .bind(fmt_ts(grant.expires_at)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": null,
                    "to": TaskState::Created,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredTask {
            record,
            agent_version: params.agent_version,
            priority: params.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json: params.input_json,
            output_json: None,
            budget_limits: params.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: ExecutionMode::Live,
            source_task_id: None,
            fork_after_step: None,
            taint_state: TaintState::Clean,
            traceparent: None,
            deadline_at: params.deadline_at,
            required_tags: params.required_tags,
            parent_task_id: None,
            dag_node_key: None,
            dag_failure_policy: DagFailurePolicy::FailFast,
            supervision_restarts: 0,
        })
    }

    async fn create_replay_task(
        &self,
        params: crate::store::CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        let source_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.source_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("source task {} not found", params.source_task_id))
        })?;
        let source = row_to_stored_task(&source_row)?;

        // Idempotency check on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(source.record.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        if params.mode == ExecutionMode::HybridFork {
            let step_key = params.fork_after_step.as_deref().unwrap_or("");
            if step_key.is_empty() {
                return Err(CoreError::ReplayForkPointNotFound {
                    step_key: step_key.to_string(),
                }
                .into());
            }
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM checkpoints WHERE task_id = ?1 AND step_key = ?2 LIMIT 1",
            )
            .bind(params.source_task_id.as_uuid().to_string())
            .bind(step_key)
            .fetch_optional(&mut *tx)
            .await?;
            if exists.is_none() {
                return Err(CoreError::ReplayForkPointNotFound {
                    step_key: step_key.to_string(),
                }
                .into());
            }
        }

        let record = TaskRecord::new(
            params.replay_task_id,
            source.record.workflow_id,
            source.record.agent_id,
            params.now,
        );
        let status_str = enum_to_wire(&record.state)?;
        let mode_str = enum_to_wire(&params.mode)?;
        let ts_str = fmt_ts(params.now)?;
        let input_json = params.input_override.unwrap_or(source.input_json);

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                execution_mode, source_task_id, fork_after_step)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&source.agent_version)
        .bind(status_str)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&source.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&input_json)?)
        .bind(serde_json::to_string(&source.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(mode_str)
        .bind(params.source_task_id.as_uuid().to_string())
        .bind(params.fork_after_step.as_deref())
        .execute(&mut *tx)
        .await?;

        // Copy active capability grants from source task so hybrid-fork live steps can execute
        let grant_rows = sqlx::query(
            "SELECT capability_json, expires_at FROM capability_grants
             WHERE task_id = ?1 AND revoked_at IS NULL",
        )
        .bind(params.source_task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;

        for row in grant_rows {
            let cap_json: String = row.try_get("capability_json")?;
            let expires_at: String = row.try_get("expires_at")?;
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(cap_json)
            .bind(expires_at)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: params.mode,
                kind: EventKind::ReplayStarted,
                detail: serde_json::json!({
                    "source_task_id": params.source_task_id,
                    "mode": params.mode,
                    "fork_after_step": params.fork_after_step,
                }),
            },
        )
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: params.mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": null,
                    "to": TaskState::Created,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredTask {
            record,
            agent_version: source.agent_version,
            priority: source.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json,
            output_json: None,
            budget_limits: source.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: params.mode,
            source_task_id: Some(params.source_task_id),
            fork_after_step: params.fork_after_step,
            taint_state: TaintState::Clean,
            traceparent: None,
            deadline_at: None,
            required_tags: source.required_tags,
            parent_task_id: None,
            dag_node_key: None,
            dag_failure_policy: DagFailurePolicy::FailFast,
            supervision_restarts: 0,
        })
    }

    async fn get_task(&self, task_id: TaskId) -> Result<Option<StoredTask>, StateError> {
        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_stored_task).transpose()
    }

    async fn list_tasks_by_state(&self, state: TaskState) -> Result<Vec<StoredTask>, StateError> {
        let status_str = enum_to_wire(&state)?;
        let rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE status = ?1 ORDER BY created_at ASC",
        )
        .bind(status_str)
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_stored_task).collect()
    }

    async fn list_tasks(&self, state: Option<TaskState>) -> Result<Vec<StoredTask>, StateError> {
        match state {
            Some(s) => self.list_tasks_by_state(s).await,
            None => {
                let rows = sqlx::query(
                    "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                            priority, idempotency_key, request_digest, input_json, output_json,
                            budget_limits_json, budget_usage_json, created_at, updated_at,
                            execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
                     FROM tasks ORDER BY created_at DESC",
                )
                .fetch_all(&self.reader_pool)
                .await?;
                rows.iter().map(row_to_stored_task).collect()
            }
        }
    }

    async fn transition_task(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let stored = row_to_stored_task(&row)?;
        let execution_mode = stored.execution_mode;
        let mut record = stored.record;
        let prev_state = record.state;
        let prev_epoch = record.attempt_epoch;

        let res = match presented_epoch {
            Some(epoch) => record.transition_fenced(trigger, epoch, now),
            None => record.transition(trigger, now),
        };

        if let Err(err) = res {
            if matches!(
                err,
                CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
            ) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(prev_epoch),
                        execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": prev_epoch,
                            "presented_epoch": presented_epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let new_status = enum_to_wire(&record.state)?;
        let updated_str = fmt_ts(now)?;

        let set_queued = matches!(record.state, TaskState::Queued);
        let set_started = matches!(record.state, TaskState::Running);
        let set_completed = matches!(
            record.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        );
        let set_rec_started = matches!(record.state, TaskState::Recovering);
        let set_rec_completed =
            prev_state == TaskState::Recovering && record.state != TaskState::Recovering;

        let result = sqlx::query(
            "UPDATE tasks
             SET status = ?1,
                 attempt_epoch = ?2,
                 updated_at = ?3,
                 queued_at = CASE WHEN ?6 THEN COALESCE(queued_at, ?3) ELSE queued_at END,
                 started_at = CASE WHEN ?7 THEN COALESCE(started_at, ?3) ELSE started_at END,
                 completed_at = CASE WHEN ?8 THEN ?3 ELSE completed_at END,
                 last_recovery_started_at = CASE WHEN ?9 THEN ?3 ELSE last_recovery_started_at END,
                 last_recovery_completed_at = CASE WHEN ?10 THEN ?3 ELSE last_recovery_completed_at END
             WHERE task_id = ?4 AND attempt_epoch = ?5",
        )
        .bind(new_status)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&updated_str)
        .bind(task_id.as_uuid().to_string())
        .bind(prev_epoch.as_u64() as i64)
        .bind(set_queued)
        .bind(set_started)
        .bind(set_completed)
        .bind(set_rec_started)
        .bind(set_rec_completed)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            return Err(CoreError::StaleEpoch {
                expected: prev_epoch,
                presented: presented_epoch.unwrap_or(prev_epoch),
            }
            .into());
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(record.attempt_epoch),
                execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": record.state,
                    "reason": record.last_transition_reason,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    async fn complete_task_fenced(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let stored = row_to_stored_task(&row)?;
        let execution_mode = stored.execution_mode;
        let mut record = stored.record;
        let prev_state = record.state;
        let prev_epoch = record.attempt_epoch;

        if let Err(err) =
            record.transition_fenced(TaskTransitionTrigger::Completed, presented_epoch, now)
        {
            if matches!(
                err,
                CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
            ) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(prev_epoch),
                        execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": prev_epoch,
                            "presented_epoch": presented_epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let result = sqlx::query(
            "UPDATE tasks
             SET status = ?1, output_json = ?2, updated_at = ?3, completed_at = ?3
             WHERE task_id = ?4 AND attempt_epoch = ?5",
        )
        .bind(enum_to_wire(&record.state)?)
        .bind(serde_json::to_string(&output_json)?)
        .bind(fmt_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(prev_epoch.as_u64() as i64)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            return Err(CoreError::StaleEpoch {
                expected: prev_epoch,
                presented: presented_epoch,
            }
            .into());
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(record.attempt_epoch),
                execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": record.state,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    async fn commit_checkpoint(
        &self,
        checkpoint: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(checkpoint.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {} not found", checkpoint.task_id)))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;
        current_epoch.verify(checkpoint.attempt_epoch)?;

        sqlx::query(
            "INSERT OR REPLACE INTO checkpoints
                (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(checkpoint.task_id.as_uuid().to_string())
        .bind(checkpoint.step_key.as_str())
        .bind(checkpoint.attempt_epoch.as_u64() as i64)
        .bind(i64::from(checkpoint.schema_version))
        .bind(enum_to_wire(&checkpoint.kind)?)
        .bind(serde_json::to_string(&checkpoint.payload_ref)?)
        .bind(checkpoint.payload_digest.as_str())
        .bind(checkpoint.request_digest.as_ref().map(|d| d.as_str()))
        .bind(checkpoint.cost_nano_usd.as_u64() as i64)
        .bind(fmt_ts(checkpoint.created_at)?)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(checkpoint.task_id),
                attempt_epoch: Some(checkpoint.attempt_epoch),
                execution_mode,
                kind: EventKind::CheckpointCommitted,
                detail: serde_json::json!({
                    "step_key": checkpoint.step_key,
                    "schema_version": checkpoint.schema_version,
                    "digest": checkpoint.payload_digest,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn list_checkpoints(&self, task_id: TaskId) -> Result<Vec<CheckpointRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT task_id, step_key, attempt_epoch, schema_version, kind,
                    payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at
             FROM checkpoints WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let kind_str: String = row.try_get("kind")?;
            let payload_ref_str: String = row.try_get("payload_ref_json")?;
            let digest_str: String = row.try_get("payload_digest")?;
            let req_digest_str: Option<String> = row.try_get("request_digest")?;
            let created_str: String = row.try_get("created_at")?;
            out.push(CheckpointRecord {
                task_id,
                step_key: StepKey::new(row.try_get::<String, _>("step_key")?)?,
                attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
                schema_version: row.try_get::<i64, _>("schema_version")? as u32,
                kind: enum_from_wire::<CheckpointKind>(&kind_str)?,
                payload_ref: serde_json::from_str(&payload_ref_str)?,
                payload_digest: ContentDigest::new(digest_str)?,
                request_digest: req_digest_str.map(ContentDigest::new).transpose()?,
                cost_nano_usd: NanoUsd::try_from_u64(
                    row.try_get::<i64, _>("cost_nano_usd")? as u64
                )?,
                created_at: parse_ts(&created_str)?,
            });
        }
        Ok(out)
    }

    async fn begin_effect(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        // Check idempotency key first
        let existing_row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE idempotency_key = ?1",
        )
        .bind(effect.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_effect(&row)?;
            verify_idempotent_lookup(&existing, &effect.request_digest)?;
            tx.commit().await?;
            return Ok(existing);
        }

        // Verify task fencing epoch
        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(effect.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {} not found", effect.task_id)))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;
        current_epoch.verify(effect.attempt_epoch)?;

        // Durable-First: transition Pending -> InFlight BEFORE persisting and before external call leaves gateway
        let mut in_flight = effect.clone();
        in_flight.transition(EffectTransition::MarkInFlight, now)?;

        sqlx::query(
            "INSERT INTO effects (effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                                  request_digest, status, receipt_ref_json, resolution_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8)",
        )
        .bind(in_flight.effect_id.as_uuid().to_string())
        .bind(in_flight.task_id.as_uuid().to_string())
        .bind(in_flight.attempt_epoch.as_u64() as i64)
        .bind(serde_json::to_string(&in_flight.capability)?)
        .bind(in_flight.idempotency_key.as_str())
        .bind(in_flight.request_digest.as_str())
        .bind(enum_to_wire(&in_flight.status)?)
        .bind(fmt_ts(now)?)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(in_flight.task_id),
                attempt_epoch: Some(in_flight.attempt_epoch),
                execution_mode,
                kind: EventKind::EffectStateChanged,
                detail: serde_json::json!({
                    "effect_id": in_flight.effect_id,
                    "from": EffectStatus::Pending,
                    "to": in_flight.status,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(in_flight)
    }

    async fn transition_effect(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE effect_id = ?1",
        )
        .bind(effect_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("effect {effect_id} not found")))?;

        let mut record = row_to_effect(&row)?;
        let prev_status = record.status;

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(record.task_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;

        if let Some(epoch) = presented_epoch {
            current_epoch.verify(epoch)?;
        }

        record.transition(trigger, now)?;

        let receipt_json = record
            .receipt_ref
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let resolution_json = record
            .resolution_source
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        sqlx::query(
            "UPDATE effects
             SET status = ?1, receipt_ref_json = ?2, resolution_json = ?3, updated_at = ?4
             WHERE effect_id = ?5",
        )
        .bind(enum_to_wire(&record.status)?)
        .bind(receipt_json)
        .bind(resolution_json)
        .bind(fmt_ts(now)?)
        .bind(effect_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(record.task_id),
                attempt_epoch: Some(current_epoch),
                execution_mode,
                kind: EventKind::EffectStateChanged,
                detail: serde_json::json!({
                    "effect_id": effect_id,
                    "from": prev_status,
                    "to": record.status,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    async fn get_effect(&self, effect_id: EffectId) -> Result<Option<EffectRecord>, StateError> {
        let row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE effect_id = ?1",
        )
        .bind(effect_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_effect).transpose()
    }

    async fn list_effects_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE task_id = ?1 ORDER BY updated_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_effect).collect()
    }

    async fn list_events_for_task(&self, task_id: TaskId) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
             FROM events WHERE task_id = ?1 ORDER BY seq_id ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq_id")?;
            let ts_str: String = row.try_get("ts")?;
            let wf_str: String = row.try_get("workflow_id")?;
            let t_str: Option<String> = row.try_get("task_id")?;
            let ep_i64: Option<i64> = row.try_get("attempt_epoch")?;
            let mode_str: String = row.try_get("execution_mode")?;
            let kind_str: String = row.try_get("event_kind")?;
            let detail_json: String = row.try_get("detail_json")?;

            out.push(EventRecord {
                seq_id: EventSeq::new(seq as u64),
                ts: parse_ts(&ts_str)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(&wf_str)?),
                task_id: t_str
                    .map(|s| parse_uuid(&s).map(TaskId::from_uuid))
                    .transpose()?,
                attempt_epoch: ep_i64.map(|e| AttemptEpoch::new(e as u64)),
                execution_mode: enum_from_wire(&mode_str)?,
                kind: enum_from_wire(&kind_str)?,
                detail_json,
            });
        }
        Ok(out)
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
        let ts_str = fmt_ts(now)?;
        let tags_json = serde_json::to_string(capabilities_tags)?;
        sqlx::query(
            "INSERT INTO workers (worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(worker_id) DO UPDATE SET
                runtime = excluded.runtime,
                pid = excluded.pid,
                status = excluded.status,
                capabilities_tags_json = excluded.capabilities_tags_json,
                last_heartbeat_at = excluded.last_heartbeat_at",
        )
        .bind(worker_id.to_string())
        .bind(runtime)
        .bind(i64::from(pid))
        .bind(status)
        .bind(tags_json)
        .bind(&ts_str)
        .bind(&ts_str)
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    async fn heartbeat_worker(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(now)?;
        sqlx::query("UPDATE workers SET last_heartbeat_at = ?1 WHERE worker_id = ?2")
            .bind(ts_str)
            .bind(worker_id.to_string())
            .execute(&self.writer_pool)
            .await?;
        Ok(())
    }

    async fn list_workers(&self) -> Result<Vec<StoredWorker>, StateError> {
        let rows = sqlx::query(
            "SELECT worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                    is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             FROM workers ORDER BY registered_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let wid = parse_uuid(row.try_get("worker_id")?)?;
            let runtime: String = row.try_get("runtime")?;
            let pid: i64 = row.try_get("pid")?;
            let status: String = row.try_get("status")?;
            let tags_str: String = row.try_get("capabilities_tags_json")?;
            let hb: String = row.try_get("last_heartbeat_at")?;
            let reg: String = row.try_get("registered_at")?;
            let is_remote: i64 = row.try_get("is_remote").unwrap_or(0);
            let hostname: Option<String> = row.try_get("hostname").unwrap_or(None);
            let labels_str: String = row
                .try_get("labels_json")
                .unwrap_or_else(|_| "{}".to_string());
            let max_concurrency: i64 = row.try_get("max_concurrency").unwrap_or(1);
            let active_tasks: i64 = row.try_get("active_tasks").unwrap_or(0);
            let cpu_load_pct: Option<f64> = row.try_get("cpu_load_pct").unwrap_or(None);
            let memory_rss_bytes: Option<i64> = row.try_get("memory_rss_bytes").unwrap_or(None);
            let draining: i64 = row.try_get("draining").unwrap_or(0);
            out.push(StoredWorker {
                worker_id: wid,
                runtime,
                pid: pid as u32,
                status,
                capabilities_tags: serde_json::from_str(&tags_str)?,
                last_heartbeat_at: parse_ts(&hb)?,
                registered_at: parse_ts(&reg)?,
                is_remote: is_remote != 0,
                hostname,
                labels: serde_json::from_str(&labels_str).unwrap_or_default(),
                max_concurrency: max_concurrency.max(1) as u32,
                active_tasks: active_tasks.max(0) as u32,
                cpu_load_pct: cpu_load_pct.map(|v| v as f32),
                memory_rss_bytes: memory_rss_bytes.and_then(|v| u64::try_from(v).ok()),
                draining: draining != 0,
            });
        }
        Ok(out)
    }

    async fn upsert_worker_full(
        &self,
        params: &crate::store::WorkerRegistrationParams,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(params.now)?;
        let tags_json = serde_json::to_string(&params.capabilities_tags)?;
        let labels_json = serde_json::to_string(&params.labels)?;
        let cpu_f64: Option<f64> = params.cpu_load_pct.map(f64::from);
        let mem_i64: Option<i64> = params.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "INSERT INTO workers (
                worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(worker_id) DO UPDATE SET
                runtime = excluded.runtime,
                pid = excluded.pid,
                status = excluded.status,
                capabilities_tags_json = excluded.capabilities_tags_json,
                last_heartbeat_at = excluded.last_heartbeat_at,
                is_remote = excluded.is_remote,
                hostname = excluded.hostname,
                labels_json = excluded.labels_json,
                max_concurrency = excluded.max_concurrency,
                active_tasks = excluded.active_tasks,
                cpu_load_pct = excluded.cpu_load_pct,
                memory_rss_bytes = excluded.memory_rss_bytes,
                draining = excluded.draining",
        )
        .bind(params.worker_id.to_string())
        .bind(&params.runtime)
        .bind(i64::from(params.pid))
        .bind(&params.status)
        .bind(tags_json)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(i64::from(params.is_remote))
        .bind(&params.hostname)
        .bind(labels_json)
        .bind(i64::from(params.max_concurrency.max(1)))
        .bind(i64::from(params.active_tasks))
        .bind(cpu_f64)
        .bind(mem_i64)
        .bind(i64::from(params.draining))
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    async fn update_worker_heartbeat(
        &self,
        worker_id: Uuid,
        telemetry: &crate::store::WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(now)?;
        let cpu_f64: Option<f64> = telemetry.cpu_load_pct.map(f64::from);
        let mem_i64: Option<i64> = telemetry.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "UPDATE workers
             SET last_heartbeat_at = ?1, active_tasks = ?2, cpu_load_pct = ?3, memory_rss_bytes = ?4
             WHERE worker_id = ?5",
        )
        .bind(ts_str)
        .bind(i64::from(telemetry.active_tasks))
        .bind(cpu_f64)
        .bind(mem_i64)
        .bind(worker_id.to_string())
        .execute(&self.writer_pool)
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
        let res = sqlx::query("UPDATE workers SET draining = ?1 WHERE worker_id = ?2")
            .bind(i64::from(draining))
            .bind(&wid_str)
            .execute(&self.writer_pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "worker {worker_id} not found"
            )));
        }
        let detail = serde_json::json!({ "worker_id": wid_str, "draining": draining });
        let mut tx = self.begin_immediate().await?;
        append_event(
            &mut tx,
            NewEvent {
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
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_one(&self.reader_pool)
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
        let mut tx = self.begin_immediate().await?;
        let tid_str = task_id.as_uuid().to_string();

        let inflight: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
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
             FROM tasks WHERE task_id = ?1",
        )
        .bind(&tid_str)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let mut rec = TaskRecord {
            id: TaskId::from_uuid(parse_uuid(row.try_get("task_id")?)?),
            workflow_id: WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?),
            agent_id: AgentId::from_uuid(parse_uuid(row.try_get("agent_id")?)?),
            state: enum_from_wire(&row.try_get::<String, _>("status")?)?,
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
            "UPDATE tasks SET status = ?1, attempt_epoch = ?2, updated_at = ?3
             WHERE task_id = ?4",
        )
        .bind(enum_to_wire(&rec.state)?)
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(fmt_ts(now)?)
        .bind(&tid_str)
        .execute(&mut *tx)
        .await?;

        let detail = serde_json::json!({
            "from": "running",
            "to": "queued",
            "attempt_epoch": rec.attempt_epoch.as_u64(),
            "reason": reason,
        });
        append_event(
            &mut tx,
            NewEvent {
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
        let rows = sqlx::query(
            "SELECT grant_id, capability_json, expires_at, revoked_at
             FROM capability_grants WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut set = CapabilitySet::new();
        for row in rows {
            let gid = GrantId::from_uuid(parse_uuid(row.try_get("grant_id")?)?);
            let cap_json: String = row.try_get("capability_json")?;
            let exp_str: String = row.try_get("expires_at")?;
            let revoked_at: Option<String> = row.try_get("revoked_at")?;
            set.insert(CapabilityGrant {
                id: gid,
                capability: serde_json::from_str(&cap_json)?,
                expires_at: parse_ts(&exp_str)?,
                revoked: revoked_at.is_some(),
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
        let mut tx = self.begin_immediate().await?;
        let task_row =
            sqlx::query("SELECT workflow_id, attempt_epoch FROM tasks WHERE task_id = ?1")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;
        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);

        let res = sqlx::query(
            "UPDATE capability_grants SET revoked_at = ?1 WHERE task_id = ?2 AND grant_id = ?3",
        )
        .bind(fmt_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(grant_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "capability grant {grant_id} not found on task {task_id}"
            )));
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::CapabilityRevoked,
                detail: serde_json::json!({ "grant_id": grant_id }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn get_workflow_limits(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError> {
        let row = sqlx::query("SELECT budget_limits_json FROM workflows WHERE workflow_id = ?1")
            .bind(workflow_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;

        match row {
            Some(r) => {
                let s: String = r.try_get("budget_limits_json")?;
                Ok(Some(serde_json::from_str(&s)?))
            }
            None => Ok(None),
        }
    }

    async fn record_event(&self, params: RecordEventParams) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        append_event(
            &mut tx,
            NewEvent {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: params.task_id,
                attempt_epoch: params.attempt_epoch,
                execution_mode: params.execution_mode,
                kind: params.kind,
                detail: params.detail,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn reconcile_on_startup(
        &self,
        now: OffsetDateTime,
    ) -> Result<StartupReconciliationReport, StateError> {
        let mut tx = self.begin_immediate().await?;
        let mut report = StartupReconciliationReport::default();
        let ts_str = fmt_ts(now)?;

        // 1. Transition in_flight effects -> outcome_unknown and pause their owning non-terminal tasks
        let in_flight_rows = sqlx::query(
            "SELECT e.effect_id, e.task_id, e.attempt_epoch, t.workflow_id, t.status AS task_status
             FROM effects e
             JOIN tasks t ON e.task_id = t.task_id
             WHERE e.status = 'in_flight'",
        )
        .fetch_all(&mut *tx)
        .await?;

        for row in in_flight_rows {
            let eff_id_str: String = row.try_get("effect_id")?;
            let task_id_str: String = row.try_get("task_id")?;
            let wf_id_str: String = row.try_get("workflow_id")?;
            let eff_epoch: i64 = row.try_get("attempt_epoch")?;
            let task_status_str: String = row.try_get("task_status")?;

            let eff_id = EffectId::from_uuid(parse_uuid(&eff_id_str)?);
            let task_id = TaskId::from_uuid(parse_uuid(&task_id_str)?);
            let wf_id = WorkflowId::from_uuid(parse_uuid(&wf_id_str)?);
            let task_state: TaskState = enum_from_wire(&task_status_str)?;

            sqlx::query("UPDATE effects SET status = 'outcome_unknown', updated_at = ?1 WHERE effect_id = ?2")
                .bind(&ts_str)
                .bind(&eff_id_str)
                .execute(&mut *tx)
                .await?;
            report.effects_marked_unknown += 1;

            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(AttemptEpoch::new(eff_epoch as u64)),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::EffectStateChanged,
                    detail: serde_json::json!({
                        "effect_id": eff_id,
                        "from": EffectStatus::InFlight,
                        "to": EffectStatus::OutcomeUnknown,
                        "reason": "startup reconciliation",
                    }),
                },
            )
            .await?;

            if !task_state.is_terminal() && task_state != TaskState::Paused {
                sqlx::query(
                    "UPDATE tasks SET status = 'paused', updated_at = ?1 WHERE task_id = ?2",
                )
                .bind(&ts_str)
                .bind(&task_id_str)
                .execute(&mut *tx)
                .await?;
                report.tasks_paused_for_unknown_effect += 1;

                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(AttemptEpoch::new(eff_epoch as u64)),
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::TaskStateChanged,
                        detail: serde_json::json!({
                            "from": task_state,
                            "to": TaskState::Paused,
                            "reason": "in_flight effect became outcome_unknown on startup",
                        }),
                    },
                )
                .await?;
            }
        }

        // 2. Transition remaining running tasks -> recovering
        let running_rows = sqlx::query(
            "SELECT task_id, workflow_id, attempt_epoch FROM tasks WHERE status = 'running'",
        )
        .fetch_all(&mut *tx)
        .await?;

        for row in running_rows {
            let task_id_str: String = row.try_get("task_id")?;
            let wf_id_str: String = row.try_get("workflow_id")?;
            let epoch_i64: i64 = row.try_get("attempt_epoch")?;
            let task_id = TaskId::from_uuid(parse_uuid(&task_id_str)?);
            let wf_id = WorkflowId::from_uuid(parse_uuid(&wf_id_str)?);
            let epoch = AttemptEpoch::new(epoch_i64 as u64);

            sqlx::query(
                "UPDATE tasks SET status = 'recovering', updated_at = ?1 WHERE task_id = ?2",
            )
            .bind(&ts_str)
            .bind(&task_id_str)
            .execute(&mut *tx)
            .await?;
            report.tasks_marked_recovering += 1;

            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::RecoveryInitiated,
                    detail: serde_json::json!({ "reason": "startup reconciliation" }),
                },
            )
            .await?;

            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::TaskStateChanged,
                    detail: serde_json::json!({
                        "from": TaskState::Running,
                        "to": TaskState::Recovering,
                        "reason": "startup reconciliation",
                    }),
                },
            )
            .await?;
        }

        // 3. Release orphaned budget_reservations whose owning task is no longer running
        let orphan_rows = sqlx::query(
            "SELECT br.reservation_id, br.workflow_id, br.task_id
             FROM budget_reservations br
             JOIN tasks t ON br.task_id = t.task_id
             WHERE t.status != 'running'",
        )
        .fetch_all(&mut *tx)
        .await?;

        for row in orphan_rows {
            let res_id_str: String = row.try_get("reservation_id")?;
            let wf_id_str: String = row.try_get("workflow_id")?;
            let task_id_str: String = row.try_get("task_id")?;
            let wf_id = WorkflowId::from_uuid(parse_uuid(&wf_id_str)?);
            let task_id = TaskId::from_uuid(parse_uuid(&task_id_str)?);

            sqlx::query("DELETE FROM budget_reservations WHERE reservation_id = ?1")
                .bind(&res_id_str)
                .execute(&mut *tx)
                .await?;
            report.orphaned_reservations_released += 1;

            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(task_id),
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::BudgetReleased,
                    detail: serde_json::json!({
                        "reservation_id": res_id_str,
                        "reason": "orphaned reservation released on startup",
                    }),
                },
            )
            .await?;
        }

        // 4. Mark previously active workers offline
        let worker_res =
            sqlx::query("UPDATE workers SET status = 'offline' WHERE status != 'offline'")
                .execute(&mut *tx)
                .await?;
        report.workers_marked_offline = worker_res.rows_affected() as usize;

        tx.commit().await?;
        Ok(report)
    }

    async fn register_tool(&self, spec: &ToolSpec) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let existing = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE name = ?1",
        )
        .bind(&spec.name)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing {
            let ex = row_to_tool(&row)?;
            if ex.pinned_definition_digest == spec.pinned_definition_digest && ex.kind == spec.kind
            {
                tx.commit().await?;
                return Ok(());
            }
            return Err(CoreError::ToolDefinitionDrift {
                tool_name: spec.name.clone(),
                expected: ex.pinned_definition_digest.to_string(),
                observed: spec.pinned_definition_digest.to_string(),
            }
            .into());
        }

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
            "INSERT INTO tools (tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                                trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                                quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .bind(spec.tool_id.as_uuid().to_string())
        .bind(&spec.name)
        .bind(enum_to_wire(&spec.kind)?)
        .bind(&spec.description)
        .bind(&spec.input_schema_json)
        .bind(spec.pinned_definition_digest.as_str())
        .bind(enum_to_wire(&spec.trust_level)?)
        .bind(enum_to_wire(&spec.side_effect_class)?)
        .bind(enum_to_wire(&spec.default_replay_policy)?)
        .bind(spec.endpoint_url.as_deref())
        .bind(spec.root_dir.as_deref())
        .bind(if spec.quarantined { 1_i64 } else { 0_i64 })
        .bind(spec.timeout_ms as i64)
        .bind(policy_json)
        .bind(wasm_ref_json)
        .bind(fmt_ts(spec.created_at)?)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn get_tool_by_name(&self, name: &str) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE name = ?1",
        )
        .bind(name)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    async fn get_tool_by_id(&self, tool_id: ToolId) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE tool_id = ?1",
        )
        .bind(tool_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    async fn list_tools(&self) -> Result<Vec<ToolSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools ORDER BY created_at DESC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tool).collect()
    }

    async fn quarantine_tool(
        &self,
        tool_id: ToolId,
        _now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query("UPDATE tools SET quarantined = 1 WHERE tool_id = ?1")
            .bind(tool_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("tool {tool_id} not found")));
        }
        tx.commit().await?;
        Ok(())
    }

    async fn approve_tool_pin(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        _now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError> {
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query(
            "UPDATE tools SET pinned_definition_digest = ?1, quarantined = 0 WHERE tool_id = ?2",
        )
        .bind(new_digest.as_str())
        .bind(tool_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("tool {tool_id} not found")));
        }
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, created_at
             FROM tools WHERE tool_id = ?1",
        )
        .bind(tool_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let spec = row_to_tool(&row)?;
        tx.commit().await?;
        Ok(spec)
    }

    async fn update_task_taint(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?);
        let epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        let exec_mode: ExecutionMode =
            enum_from_wire(&row.try_get::<String, _>("execution_mode")?)?;
        let taint_json = serde_json::to_string(taint)?;

        sqlx::query("UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3")
            .bind(&taint_json)
            .bind(fmt_ts(now)?)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: exec_mode,
                kind: EventKind::TaskTainted,
                detail: serde_json::json!({ "taint": taint }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn set_task_traceparent(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tasks SET traceparent = ?1 WHERE task_id = ?2")
            .bind(traceparent)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn record_usage(&self, params: UsageRecordParams) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO usage_records
                (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider,
                 target_name, usage_source, input_tokens, output_tokens, cost_nano_usd,
                 replayed, kernel_overhead_us, upstream_latency_ms, cache_hit, fallback_used, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(params.record_id.to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(&params.operation_kind)
        .bind(&params.provider)
        .bind(&params.target_name)
        .bind(enum_to_wire(&params.usage_source)?)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.cost_nano_usd.as_u64() as i64)
        .bind(if params.replayed { 1_i64 } else { 0_i64 })
        .bind(params.kernel_overhead_us as i64)
        .bind(params.upstream_latency_ms as i64)
        .bind(if params.cache_hit { 1_i64 } else { 0_i64 })
        .bind(if params.fallback_used { 1_i64 } else { 0_i64 })
        .bind(fmt_ts(params.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn record_events_batch(&self, events: Vec<RecordEventParams>) -> Result<(), StateError> {
        if events.is_empty() {
            return Ok(());
        }
        let mut tx = self.begin_immediate().await?;
        for ev in events {
            append_event(
                &mut tx,
                NewEvent {
                    ts: ev.ts,
                    workflow_id: ev.workflow_id,
                    task_id: ev.task_id,
                    attempt_epoch: ev.attempt_epoch,
                    execution_mode: ev.execution_mode,
                    kind: ev.kind,
                    detail: ev.detail,
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn settle_llm_call_atomic(&self, params: SettleLlmCallParams) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        // 1. Fence check + task budget_usage update
        let row =
            sqlx::query("SELECT attempt_epoch, budget_usage_json FROM tasks WHERE task_id = ?1")
                .bind(params.task_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    StateError::NotFound(format!("task {} not found", params.task_id))
                })?;

        let current_epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(params.attempt_epoch)?;

        let prev_usage_str: String = row.try_get("budget_usage_json")?;
        let prev_usage: BudgetDelta = serde_json::from_str(&prev_usage_str)?;
        let next_usage = prev_usage.checked_add(params.actual_delta)?;
        let ts_str = fmt_ts(params.ts)?;

        sqlx::query(
            "UPDATE tasks SET budget_usage_json = ?1, updated_at = ?2 WHERE task_id = ?3 AND attempt_epoch = ?4",
        )
        .bind(serde_json::to_string(&next_usage)?)
        .bind(&ts_str)
        .bind(params.task_id.as_uuid().to_string())
        .bind(current_epoch.as_u64() as i64)
        .execute(&mut *tx)
        .await?;

        // 2. Insert usage record
        sqlx::query(
            "INSERT INTO usage_records
                (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider,
                 target_name, usage_source, input_tokens, output_tokens, cost_nano_usd,
                 replayed, kernel_overhead_us, upstream_latency_ms, cache_hit, fallback_used, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(params.usage.record_id.to_string())
        .bind(params.usage.workflow_id.as_uuid().to_string())
        .bind(params.usage.task_id.as_uuid().to_string())
        .bind(params.usage.attempt_epoch.as_u64() as i64)
        .bind(&params.usage.operation_kind)
        .bind(&params.usage.provider)
        .bind(&params.usage.target_name)
        .bind(enum_to_wire(&params.usage.usage_source)?)
        .bind(params.usage.input_tokens as i64)
        .bind(params.usage.output_tokens as i64)
        .bind(params.usage.cost_nano_usd.as_u64() as i64)
        .bind(if params.usage.replayed { 1_i64 } else { 0_i64 })
        .bind(params.usage.kernel_overhead_us as i64)
        .bind(params.usage.upstream_latency_ms as i64)
        .bind(if params.usage.cache_hit { 1_i64 } else { 0_i64 })
        .bind(if params.usage.fallback_used { 1_i64 } else { 0_i64 })
        .bind(fmt_ts(params.usage.created_at)?)
        .execute(&mut *tx)
        .await?;

        // 3. Optional LlmResponse checkpoint + event
        if let Some(ref cp) = params.checkpoint {
            sqlx::query(
                "INSERT OR REPLACE INTO checkpoints
                    (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .bind(cp.task_id.as_uuid().to_string())
            .bind(cp.step_key.as_str())
            .bind(cp.attempt_epoch.as_u64() as i64)
            .bind(i64::from(cp.schema_version))
            .bind(enum_to_wire(&cp.kind)?)
            .bind(serde_json::to_string(&cp.payload_ref)?)
            .bind(cp.payload_digest.as_str())
            .bind(cp.request_digest.as_ref().map(|d| d.as_str()))
            .bind(cp.cost_nano_usd.as_u64() as i64)
            .bind(fmt_ts(cp.created_at)?)
            .execute(&mut *tx)
            .await?;

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.ts,
                    workflow_id: params.workflow_id,
                    task_id: Some(cp.task_id),
                    attempt_epoch: Some(cp.attempt_epoch),
                    execution_mode: params.execution_mode,
                    kind: EventKind::CheckpointCommitted,
                    detail: serde_json::json!({
                        "step_key": cp.step_key,
                        "schema_version": cp.schema_version,
                        "digest": cp.payload_digest,
                    }),
                },
            )
            .await?;
        }

        // 4. BudgetThresholdCrossed events
        for th in params.thresholds {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.ts,
                    workflow_id: params.workflow_id,
                    task_id: Some(params.task_id),
                    attempt_epoch: Some(params.attempt_epoch),
                    execution_mode: params.execution_mode,
                    kind: EventKind::BudgetThresholdCrossed,
                    detail: serde_json::to_value(th)?,
                },
            )
            .await?;
        }

        // 5. BudgetSettled event
        append_event(
            &mut tx,
            NewEvent {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: params.execution_mode,
                kind: EventKind::BudgetSettled,
                detail: serde_json::json!({
                    "reservation_id": params.reservation_id,
                    "usage": params.raw_usage,
                    "refunded_nano_usd": params.refunded_nano_usd,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn compute_metrics_snapshot(&self) -> Result<MetricsSnapshot, StateError> {
        let task_rows = sqlx::query(
            "SELECT status, priority, workflow_id, queued_at, started_at, completed_at,
                    last_recovery_started_at, last_recovery_completed_at
             FROM tasks",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut tasks_total = 0u64;
        let mut tasks_completed = 0u64;
        let mut tasks_failed = 0u64;
        let mut tasks_paused = 0u64;
        let mut queue_depth = 0u64;
        let mut per_priority_queued = PriorityCounts::default();
        let mut running_wfs = std::collections::HashSet::<String>::new();
        let mut recoveries_total = 0u64;
        let mut recoveries_succeeded = 0u64;
        let mut recovery_durations_ms = Vec::new();
        let mut queue_waits_ms = Vec::new();

        for row in task_rows {
            tasks_total += 1;
            let status: String = row.try_get("status")?;
            let priority: String = row.try_get("priority")?;
            let workflow_id: String = row.try_get("workflow_id")?;
            match status.as_str() {
                "completed" => tasks_completed += 1,
                "failed" => tasks_failed += 1,
                "paused" => tasks_paused += 1,
                "queued" => {
                    queue_depth += 1;
                    match priority.as_str() {
                        "low" => per_priority_queued.low += 1,
                        "high" => per_priority_queued.high += 1,
                        "critical" => per_priority_queued.critical += 1,
                        _ => per_priority_queued.normal += 1,
                    }
                }
                "running" => {
                    running_wfs.insert(workflow_id);
                }
                _ => {}
            }

            let queued_at: Option<String> = row.try_get("queued_at")?;
            let started_at: Option<String> = row.try_get("started_at")?;
            if let (Some(q), Some(s)) = (queued_at.as_deref(), started_at.as_deref()) {
                if let (Ok(qt), Ok(st)) = (parse_ts(q), parse_ts(s)) {
                    let ms = (st - qt).whole_milliseconds().max(0) as f64;
                    queue_waits_ms.push(ms);
                }
            }

            let rec_start: Option<String> = row.try_get("last_recovery_started_at")?;
            let completed_at: Option<String> = row.try_get("completed_at")?;
            if let Some(rs) = rec_start.as_deref() {
                recoveries_total += 1;
                if status == "completed" {
                    recoveries_succeeded += 1;
                    if let Some(ca) = completed_at.as_deref() {
                        if let (Ok(rt), Ok(ct)) = (parse_ts(rs), parse_ts(ca)) {
                            recovery_durations_ms
                                .push((ct - rt).whole_milliseconds().max(0) as f64);
                        }
                    }
                }
            }
        }

        let usage_rows = sqlx::query(
            "SELECT operation_kind, target_name, usage_source, input_tokens, output_tokens,
                    cost_nano_usd, replayed, kernel_overhead_us, upstream_latency_ms,
                    cache_hit, fallback_used
             FROM usage_records",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut measured_input_tokens = 0u64;
        let mut measured_output_tokens = 0u64;
        let mut measured_cost_nano_usd = 0u64;
        let mut estimated_input_tokens = 0u64;
        let mut estimated_output_tokens = 0u64;
        let mut estimated_cost_nano_usd = 0u64;
        let mut llm_calls_total = 0u64;
        let mut llm_calls_replayed = 0u64;
        let mut tool_calls_total = 0u64;
        let mut tool_calls_replayed = 0u64;
        let mut replay_avoided_cost_nano_usd = 0u64;
        let mut llm_cache_hits_total = 0u64;
        let mut cache_avoided_cost_nano_usd = 0u64;
        let mut model_fallbacks_total = 0u64;
        let mut overheads_us: Vec<u64> = Vec::new();

        let mut model_map: std::collections::BTreeMap<String, ModelMetrics> =
            std::collections::BTreeMap::new();
        let mut tool_acc: std::collections::BTreeMap<String, (u64, u64, u64)> =
            std::collections::BTreeMap::new();

        for row in usage_rows {
            let op_kind: String = row.try_get("operation_kind")?;
            let target_name: String = row.try_get("target_name")?;
            let usage_source: String = row.try_get("usage_source")?;
            let in_tok = row.try_get::<i64, _>("input_tokens")?.max(0) as u64;
            let out_tok = row.try_get::<i64, _>("output_tokens")?.max(0) as u64;
            let cost = row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64;
            let replayed = row.try_get::<i64, _>("replayed")? != 0;
            let cache_hit = row.try_get::<i64, _>("cache_hit")? != 0;
            let fallback_used = row.try_get::<i64, _>("fallback_used")? != 0;
            let overhead_us = row.try_get::<i64, _>("kernel_overhead_us")?.max(0) as u64;
            let latency_ms = row.try_get::<i64, _>("upstream_latency_ms")?.max(0) as u64;

            overheads_us.push(overhead_us);

            if op_kind == "llm" {
                llm_calls_total += 1;
                if fallback_used {
                    model_fallbacks_total += 1;
                }
                if cache_hit {
                    llm_cache_hits_total += 1;
                    cache_avoided_cost_nano_usd = cache_avoided_cost_nano_usd.saturating_add(cost);
                } else if replayed {
                    llm_calls_replayed += 1;
                    replay_avoided_cost_nano_usd =
                        replay_avoided_cost_nano_usd.saturating_add(cost);
                } else if usage_source == "measured" {
                    measured_input_tokens = measured_input_tokens.saturating_add(in_tok);
                    measured_output_tokens = measured_output_tokens.saturating_add(out_tok);
                    measured_cost_nano_usd = measured_cost_nano_usd.saturating_add(cost);
                } else {
                    estimated_input_tokens = estimated_input_tokens.saturating_add(in_tok);
                    estimated_output_tokens = estimated_output_tokens.saturating_add(out_tok);
                    estimated_cost_nano_usd = estimated_cost_nano_usd.saturating_add(cost);
                }

                let m = model_map
                    .entry(target_name.clone())
                    .or_insert(ModelMetrics {
                        model: target_name,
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
                } else if !cache_hit && usage_source == "measured" {
                    m.measured_input_tokens += in_tok;
                    m.measured_output_tokens += out_tok;
                    m.measured_cost_nano_usd += cost;
                } else if !cache_hit {
                    m.estimated_input_tokens += in_tok;
                    m.estimated_output_tokens += out_tok;
                    m.estimated_cost_nano_usd += cost;
                }
            } else if op_kind == "tool" {
                tool_calls_total += 1;
                if replayed {
                    tool_calls_replayed += 1;
                }
                let entry = tool_acc.entry(target_name).or_insert((0, 0, 0));
                entry.0 += 1;
                if replayed {
                    entry.1 += 1;
                }
                entry.2 += latency_ms;
            }
        }

        overheads_us.sort_unstable();
        let (gateway_overhead_median_ms, gateway_overhead_p95_ms) = if overheads_us.is_empty() {
            (0.0, 0.0)
        } else {
            let med = overheads_us[overheads_us.len() / 2] as f64 / 1000.0;
            let p95_idx = ((overheads_us.len() as f64) * 0.95).ceil() as usize;
            let p95 =
                overheads_us[p95_idx.saturating_sub(1).min(overheads_us.len() - 1)] as f64 / 1000.0;
            (med, p95)
        };

        let task_success_rate = if tasks_total > 0 {
            tasks_completed as f64 / tasks_total as f64
        } else {
            0.0
        };
        let recovery_success_rate = if recoveries_total > 0 {
            recoveries_succeeded as f64 / recoveries_total as f64
        } else {
            0.0
        };
        let mean_recovery_time_ms = if recovery_durations_ms.is_empty() {
            0.0
        } else {
            recovery_durations_ms.iter().sum::<f64>() / recovery_durations_ms.len() as f64
        };
        let mean_queue_wait_ms = if queue_waits_ms.is_empty() {
            0.0
        } else {
            queue_waits_ms.iter().sum::<f64>() / queue_waits_ms.len() as f64
        };
        let total_tokens = measured_input_tokens
            + measured_output_tokens
            + estimated_input_tokens
            + estimated_output_tokens;
        let total_cost = measured_cost_nano_usd + estimated_cost_nano_usd;
        let tokens_per_successful_task = if tasks_completed > 0 {
            total_tokens as f64 / tasks_completed as f64
        } else {
            0.0
        };
        let cost_per_successful_task_nano_usd = if tasks_completed > 0 {
            total_cost as f64 / tasks_completed as f64
        } else {
            0.0
        };
        let llm_calls_per_task = if tasks_total > 0 {
            llm_calls_total as f64 / tasks_total as f64
        } else {
            0.0
        };
        let tool_calls_per_task = if tasks_total > 0 {
            tool_calls_total as f64 / tasks_total as f64
        } else {
            0.0
        };

        let by_tool = tool_acc
            .into_iter()
            .map(|(tool_name, (total, replayed, sum_lat))| ToolMetrics {
                tool_name,
                calls_total: total,
                calls_replayed: replayed,
                mean_latency_ms: if total > 0 {
                    sum_lat as f64 / total as f64
                } else {
                    0.0
                },
            })
            .collect();

        let budget_tier_restrictions_total = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM events WHERE event_kind = 'budget_tier_restricted'",
        )
        .fetch_one(&self.reader_pool)
        .await?
        .max(0) as u64;

        Ok(MetricsSnapshot {
            tasks_total,
            tasks_completed,
            tasks_failed,
            tasks_paused,
            task_success_rate,
            recoveries_total,
            recovery_success_rate,
            mean_recovery_time_ms,
            mean_queue_wait_ms,
            measured_input_tokens,
            measured_output_tokens,
            measured_cost_nano_usd,
            estimated_input_tokens,
            estimated_output_tokens,
            estimated_cost_nano_usd,
            tokens_per_successful_task,
            cost_per_successful_task_nano_usd,
            llm_calls_total,
            llm_calls_replayed,
            tool_calls_total,
            tool_calls_replayed,
            llm_calls_per_task,
            tool_calls_per_task,
            replay_avoided_cost_nano_usd,
            gateway_overhead_median_ms,
            gateway_overhead_p95_ms,
            by_model: model_map.into_values().collect(),
            by_tool,
            queue_depth,
            active_workflows_running: running_wfs.len() as u64,
            per_priority_queued,
            llm_cache_hits_total,
            cache_avoided_cost_nano_usd,
            model_fallbacks_total,
            budget_tier_restrictions_total,
        })
    }

    async fn submit_dag(&self, params: SubmitDagParams) -> Result<SubmitDagResult, StateError> {
        let mut node_keys = Vec::with_capacity(params.nodes.len());
        let mut edges = Vec::new();
        for node in &params.nodes {
            node_keys.push(node.node_key.clone());
            for dep in &node.depends_on {
                edges.push((dep.clone(), node.node_key.clone()));
            }
        }
        let topo_order = validate_dag(&node_keys, &edges)?;

        let mut node_by_key: HashMap<String, _> = params
            .nodes
            .into_iter()
            .map(|n| (n.node_key.clone(), n))
            .collect();

        let mut tx = self.begin_immediate().await?;
        let ts_str = fmt_ts(params.now)?;

        // Ensure workflow exists
        let wf_exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM workflows WHERE workflow_id = ?1 LIMIT 1")
                .bind(params.workflow_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?;
        if wf_exists.is_none() {
            sqlx::query(
                "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?4)",
            )
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(serde_json::to_string(&BudgetLimits::default())?)
            .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        let mut task_ids_by_node: BTreeMap<String, TaskId> = BTreeMap::new();
        let mut root_task_ids = Vec::new();
        let mut waiting_task_ids = Vec::new();
        let policy_str = params.failure_policy.as_str();

        // Insert nodes in topological order so task_dependencies FKs always resolve
        for key in &topo_order {
            let node = node_by_key.remove(key).expect("validated node");

            // Check idempotency key inside workflow
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT request_digest FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
            )
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(node.idempotency_key.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(prev_digest) = existing {
                if prev_digest != node.request_digest.as_str() {
                    return Err(CoreError::IdempotencyConflict {
                        key: node.idempotency_key,
                    }
                    .into());
                }
            }

            let agent_row = sqlx::query(
                "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                        default_budget_json, checkpoint_schema_version, status, created_at
                 FROM agents WHERE agent_id = ?1 AND version = ?2",
            )
            .bind(node.agent_id.as_uuid().to_string())
            .bind(&node.agent_version)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!(
                    "agent {}@{} not registered",
                    node.agent_id, node.agent_version
                ))
            })?;
            let agent_spec = row_to_agent(&agent_row)?;
            validate_task_admission(&agent_spec, &node.requested_caps, params.now)?;
            node.budget_limits.validate()?;

            let is_root = node.depends_on.is_empty();
            let initial_state = if is_root {
                TaskState::Queued
            } else {
                TaskState::WaitingSync
            };
            let status_str = enum_to_wire(&initial_state)?;
            let deadline_str = node.deadline_at.map(fmt_ts).transpose()?;
            let tags_json = serde_json::to_string(&node.required_tags)?;

            sqlx::query(
                "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                    priority, idempotency_key, request_digest, input_json, output_json,
                                    budget_limits_json, budget_usage_json, created_at, updated_at,
                                    queued_at, traceparent, deadline_at, required_tags_json,
                                    parent_task_id, dag_node_key, dag_failure_policy)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, NULL, ?10, ?11, ?12, ?12, ?13, ?14, ?15, ?16, NULL, ?17, ?18)",
            )
            .bind(node.task_id.as_uuid().to_string())
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(node.agent_id.as_uuid().to_string())
            .bind(&node.agent_version)
            .bind(status_str)
            .bind(&node.priority)
            .bind(node.idempotency_key.as_str())
            .bind(node.request_digest.as_str())
            .bind(serde_json::to_string(&node.input_json)?)
            .bind(serde_json::to_string(&node.budget_limits)?)
            .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
            .bind(&ts_str)
            .bind(if is_root { Some(ts_str.as_str()) } else { None })
            .bind(params.traceparent.as_deref())
            .bind(deadline_str.as_deref())
            .bind(&tags_json)
            .bind(&node.node_key)
            .bind(policy_str)
            .execute(&mut *tx)
            .await?;

            for grant in node.requested_caps.grants() {
                sqlx::query(
                    "INSERT INTO capability_grants (grant_id, task_id, capability_json, expires_at, revoked_at, created_at)
                     VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
                )
                .bind(grant.id.as_uuid().to_string())
                .bind(node.task_id.as_uuid().to_string())
                .bind(serde_json::to_string(&grant.capability)?)
                .bind(fmt_ts(grant.expires_at)?)
                .bind(&ts_str)
                .execute(&mut *tx)
                .await?;
            }

            for dep_key in &node.depends_on {
                let dep_tid = task_ids_by_node[dep_key];
                sqlx::query(
                    "INSERT INTO task_dependencies (workflow_id, task_id, depends_on_task_id)
                     VALUES (?1, ?2, ?3)",
                )
                .bind(params.workflow_id.as_uuid().to_string())
                .bind(node.task_id.as_uuid().to_string())
                .bind(dep_tid.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            }

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: params.workflow_id,
                    task_id: Some(node.task_id),
                    attempt_epoch: Some(AttemptEpoch::ZERO),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::TaskStateChanged,
                    detail: serde_json::json!({
                        "from": serde_json::Value::Null,
                        "to": initial_state,
                        "dag_node_key": node.node_key,
                    }),
                },
            )
            .await?;

            if is_root {
                root_task_ids.push(node.task_id);
            } else {
                waiting_task_ids.push(node.task_id);
            }
            task_ids_by_node.insert(node.node_key, node.task_id);
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::DagSubmitted,
                detail: serde_json::json!({
                    "node_count": task_ids_by_node.len(),
                    "failure_policy": params.failure_policy,
                    "root_count": root_task_ids.len(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(SubmitDagResult {
            workflow_id: params.workflow_id,
            task_ids_by_node,
            root_task_ids,
            waiting_task_ids,
        })
    }

    async fn spawn_child_task(&self, params: SpawnChildParams) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        let parent_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.parent_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("parent task {} not found", params.parent_task_id))
        })?;
        let parent = row_to_stored_task(&parent_row)?;

        if parent.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: parent.record.state,
                to: TaskState::Running,
                reason: "spawning a child task requires parent task to be RUNNING".to_string(),
            }
            .into());
        }

        if let Err(err) = parent.record.verify_epoch(params.parent_epoch) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: parent.record.workflow_id,
                    task_id: Some(parent.record.id),
                    attempt_epoch: Some(parent.record.attempt_epoch),
                    execution_mode: parent.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": parent.record.attempt_epoch,
                        "presented_epoch": params.parent_epoch,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        // Idempotency check on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(parent.record.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        // Load parent active capability grants and enforce attenuated child delegation (`INV-06`)
        let grant_rows = sqlx::query(
            "SELECT grant_id, capability_json, expires_at, revoked_at
             FROM capability_grants WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(parent.record.id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let mut parent_caps = CapabilitySet::new();
        for r in grant_rows {
            let gid = GrantId::from_uuid(parse_uuid(r.try_get("grant_id")?)?);
            let cap: Capability = serde_json::from_str(r.try_get("capability_json")?)?;
            let exp = parse_ts(r.try_get("expires_at")?)?;
            let rev: Option<String> = r.try_get("revoked_at")?;
            parent_caps.insert(CapabilityGrant {
                id: gid,
                capability: cap,
                expires_at: exp,
                revoked: rev.is_some(),
            })?;
        }

        let mut child_caps = CapabilitySet::new();
        for (gid, cap, exp) in &params.requested_grant_specs {
            let delegated = parent_caps
                .delegate(&[(*gid, cap.clone())], *exp, params.now)
                .map_err(|e| match e {
                    CoreError::CapabilityEscalation { reason } => {
                        CoreError::CapabilityEscalationDenied { reason }
                    }
                    other => other,
                })?;
            for g in delegated.grants() {
                child_caps.insert(g.clone())?;
            }
        }

        // Also validate child agent blueprint status and ceiling
        let agent_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!(
                "agent {}@{} not registered",
                params.agent_id, params.agent_version
            ))
        })?;
        let agent_spec = row_to_agent(&agent_row)?;
        validate_task_admission(&agent_spec, &child_caps, params.now)?;
        params.budget_limits.validate()?;

        // Inherit parent taint state monotonically (anti-laundering rule)
        let child_taint = parent.taint_state.clone();
        let taint_json = serde_json::to_string(&child_taint)?;
        let ts_str = fmt_ts(params.now)?;
        let deadline_str = params.deadline_at.map(fmt_ts).transpose()?;
        let tags_json = serde_json::to_string(&params.required_tags)?;

        let mut record = TaskRecord::new(
            params.child_task_id,
            parent.record.workflow_id,
            params.agent_id,
            params.now,
        );
        record.transition(TaskTransitionTrigger::Admitted, params.now)?;
        let status_str = enum_to_wire(&record.state)?;

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                queued_at, taint_state_json, traceparent, deadline_at, required_tags_json,
                                parent_task_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, NULL, ?10, ?11, ?12, ?12, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(status_str)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&taint_json)
        .bind(params.traceparent.as_deref())
        .bind(deadline_str.as_deref())
        .bind(&tags_json)
        .bind(parent.record.id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        for grant in child_caps.grants() {
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            )
            .bind(grant.id.as_uuid().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(serde_json::to_string(&grant.capability)?)
            .bind(fmt_ts(grant.expires_at)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: parent.record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::ChildTaskSpawned,
                detail: serde_json::json!({
                    "parent_task_id": parent.record.id,
                    "parent_epoch": parent.record.attempt_epoch,
                    "taint_inherited": !matches!(child_taint, TaintState::Clean),
                }),
            },
        )
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: parent.record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": TaskState::Created,
                    "to": TaskState::Queued,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredTask {
            record,
            agent_version: params.agent_version,
            priority: params.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json: params.input_json,
            output_json: None,
            budget_limits: params.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: ExecutionMode::Live,
            source_task_id: None,
            fork_after_step: None,
            taint_state: child_taint,
            traceparent: params.traceparent,
            deadline_at: params.deadline_at,
            required_tags: params.required_tags,
            parent_task_id: Some(parent.record.id),
            dag_node_key: None,
            dag_failure_policy: parent.dag_failure_policy,
            supervision_restarts: 0,
        })
    }

    async fn create_barrier(
        &self,
        params: CreateBarrierParams,
    ) -> Result<StoredBarrier, StateError> {
        let mut tx = self.begin_immediate().await?;

        let owner_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.owner_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("owner task {} not found", params.owner_task_id))
        })?;
        let owner = row_to_stored_task(&owner_row)?;

        if let Some(ref bkey) = params.barrier_key {
            let existing = sqlx::query(
                "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                        quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
                 FROM barriers WHERE owner_task_id = ?1 AND barrier_key = ?2 LIMIT 1",
            )
            .bind(params.owner_task_id.as_uuid().to_string())
            .bind(bkey)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                let stored = row_to_barrier(&row)?;
                tx.commit().await?;
                return Ok(stored);
            }
        }

        if owner.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: owner.record.state,
                to: TaskState::WaitingSync,
                reason: "barrier creation requires owner task to be RUNNING".to_string(),
            }
            .into());
        }
        if let Err(err) = owner.record.verify_epoch(params.owner_epoch) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: owner.record.workflow_id,
                    task_id: Some(owner.record.id),
                    attempt_epoch: Some(owner.record.attempt_epoch),
                    execution_mode: owner.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": owner.record.attempt_epoch,
                        "presented_epoch": params.owner_epoch,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        let spec = BarrierSpec {
            barrier_id: params.barrier_id,
            workflow_id: owner.record.workflow_id,
            owner_task_id: owner.record.id,
            watched_task_ids: params.watched_task_ids.clone(),
            quorum_count: params.quorum_count,
            on_timeout: params.on_timeout,
            timeout_at: params.timeout_at,
        };
        spec.validate()?;

        let mut states = HashMap::new();
        let mut outputs = HashMap::new();
        for &wtid in &spec.watched_task_ids {
            let row = sqlx::query("SELECT status, output_json FROM tasks WHERE task_id = ?1")
                .bind(wtid.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?;
            if let Some(r) = row {
                let st: TaskState = enum_from_wire(&r.try_get::<String, _>("status")?)?;
                states.insert(wtid, st);
                let out_str: Option<String> = r.try_get("output_json")?;
                if let Some(os) = out_str {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&os) {
                        outputs.insert(wtid, v);
                    }
                }
            }
        }

        let decision = evaluate_barrier(&spec, &states, params.now);
        let ts_str = fmt_ts(params.now)?;
        let watched_uuids: Vec<Uuid> = spec.watched_task_ids.iter().map(|t| t.as_uuid()).collect();
        let watched_json = serde_json::to_string(&watched_uuids)?;
        let timeout_str = spec.timeout_at.map(fmt_ts).transpose()?;

        let (status, result_json, resolved_at, ev_opt) = match decision {
            BarrierDecision::Waiting => (BarrierStatus::Waiting, None, None, None),
            BarrierDecision::Satisfied {
                completed_ids,
                failed_ids,
            } => {
                let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                    .iter()
                    .map(|id| {
                        (
                            id.to_string(),
                            outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                        )
                    })
                    .collect();
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "satisfied",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "completed": completed_map,
                });
                (
                    BarrierStatus::Satisfied,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierSatisfied),
                )
            }
            BarrierDecision::TimedOutProceed {
                completed_ids,
                failed_ids,
            } => {
                let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                    .iter()
                    .map(|id| {
                        (
                            id.to_string(),
                            outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                        )
                    })
                    .collect();
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "timed_out",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "completed": completed_map,
                });
                (
                    BarrierStatus::TimedOut,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierTimedOut),
                )
            }
            BarrierDecision::Failed {
                completed_ids,
                failed_ids,
                reason,
            } => {
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "failed",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "reason": reason,
                });
                (
                    BarrierStatus::Failed,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierTimedOut),
                )
            }
        };

        let status_str = enum_to_wire(&status)?;
        let res_str = result_json
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let resolved_str = resolved_at.map(fmt_ts).transpose()?;

        sqlx::query(
            "INSERT INTO barriers (barrier_id, workflow_id, owner_task_id, barrier_key,
                                   watched_task_ids_json, quorum_count, on_timeout, timeout_at,
                                   status, result_json, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )
        .bind(spec.barrier_id.as_uuid().to_string())
        .bind(spec.workflow_id.as_uuid().to_string())
        .bind(spec.owner_task_id.as_uuid().to_string())
        .bind(params.barrier_key.as_deref())
        .bind(watched_json)
        .bind(i64::from(spec.quorum_count))
        .bind(spec.on_timeout.as_str())
        .bind(timeout_str.as_deref())
        .bind(status_str)
        .bind(res_str.as_deref())
        .bind(&ts_str)
        .bind(resolved_str.as_deref())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: spec.workflow_id,
                task_id: Some(spec.owner_task_id),
                attempt_epoch: Some(owner.record.attempt_epoch),
                execution_mode: owner.execution_mode,
                kind: EventKind::BarrierCreated,
                detail: serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "watched_count": spec.watched_task_ids.len(),
                    "quorum_count": spec.quorum_count,
                }),
            },
        )
        .await?;

        if let Some(ev_kind) = ev_opt {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: spec.workflow_id,
                    task_id: Some(spec.owner_task_id),
                    attempt_epoch: Some(owner.record.attempt_epoch),
                    execution_mode: owner.execution_mode,
                    kind: ev_kind,
                    detail: result_json.clone().unwrap_or(serde_json::Value::Null),
                },
            )
            .await?;
        }

        if status == BarrierStatus::Waiting {
            transition_task_in_tx(
                &mut tx,
                spec.owner_task_id,
                TaskTransitionTrigger::BlockedOnSync {
                    reason: format!("waiting on barrier {}", spec.barrier_id),
                },
                Some(params.owner_epoch),
                params.now,
            )
            .await?;
        }

        tx.commit().await?;
        Ok(StoredBarrier {
            barrier_id: spec.barrier_id,
            workflow_id: spec.workflow_id,
            owner_task_id: spec.owner_task_id,
            barrier_key: params.barrier_key,
            watched_task_ids: spec.watched_task_ids,
            quorum_count: spec.quorum_count,
            on_timeout: spec.on_timeout,
            timeout_at: spec.timeout_at,
            status,
            result_json,
            created_at: params.now,
            resolved_at,
        })
    }

    async fn get_barrier(
        &self,
        barrier_id: BarrierId,
    ) -> Result<Option<StoredBarrier>, StateError> {
        let row = sqlx::query(
            "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                    quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
             FROM barriers WHERE barrier_id = ?1",
        )
        .bind(barrier_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_barrier).transpose()
    }

    async fn get_workflow_summary(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError> {
        let wf_sup_json: Option<String> = sqlx::query_scalar(
            "SELECT supervision_policy_json FROM workflows WHERE workflow_id = ?1 LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        let Some(wf_sup_str) = wf_sup_json else {
            return Ok(None);
        };
        let supervision_policy: SupervisionPolicy = serde_json::from_str(&wf_sup_str)?;

        let task_rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE workflow_id = ?1 ORDER BY created_at ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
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
            "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE workflow_id = ?1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut dependencies = Vec::with_capacity(dep_rows.len());
        for r in dep_rows {
            dependencies.push(DagEdge {
                task_id: TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?),
                depends_on_task_id: TaskId::from_uuid(parse_uuid(
                    r.try_get("depends_on_task_id")?,
                )?),
            });
        }

        let barrier_rows = sqlx::query(
            "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                    quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
             FROM barriers WHERE workflow_id = ?1 ORDER BY created_at ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let barriers = barrier_rows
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
            "SELECT t.dag_node_key, t.status, t.output_json
             FROM task_dependencies d
             JOIN tasks t ON d.depends_on_task_id = t.task_id
             WHERE d.task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut map = serde_json::Map::new();
        for r in rows {
            let Some(key) = r.try_get::<Option<String>, _>("dag_node_key")? else {
                continue;
            };
            let out_str: Option<String> = r.try_get("output_json")?;
            let val = match out_str {
                Some(s) => serde_json::from_str(&s).unwrap_or(serde_json::Value::Null),
                None => serde_json::Value::Null,
            };
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    async fn get_barrier_results_for_task(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let rows = sqlx::query(
            "SELECT barrier_id, barrier_key, status, result_json
             FROM barriers WHERE owner_task_id = ?1 AND status != 'waiting'
             ORDER BY created_at ASC",
        )
        .bind(owner_task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut map = serde_json::Map::new();
        for r in rows {
            let bid: String = r.try_get("barrier_id")?;
            let bkey: Option<String> = r.try_get("barrier_key")?;
            let res_str: Option<String> = r.try_get("result_json")?;
            let key = bkey.unwrap_or(bid);
            let val = match res_str {
                Some(s) => serde_json::from_str(&s).unwrap_or(serde_json::Value::Null),
                None => serde_json::Value::Null,
            };
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    async fn reconcile_dag_and_barriers(
        &self,
        now: OffsetDateTime,
    ) -> Result<SyncReconcileReport, StateError> {
        let mut tx = self.begin_immediate().await?;
        let mut report = SyncReconcileReport::default();

        // 1. Evaluate active Waiting barriers
        let waiting_barriers = sqlx::query(
            "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                    quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
             FROM barriers WHERE status = 'waiting'",
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut active_barrier_owners: HashSet<TaskId> = HashSet::new();

        for brow in waiting_barriers {
            let b = row_to_barrier(&brow)?;
            let spec = BarrierSpec {
                barrier_id: b.barrier_id,
                workflow_id: b.workflow_id,
                owner_task_id: b.owner_task_id,
                watched_task_ids: b.watched_task_ids.clone(),
                quorum_count: b.quorum_count,
                on_timeout: b.on_timeout,
                timeout_at: b.timeout_at,
            };

            let mut states = HashMap::new();
            let mut outputs = HashMap::new();
            for &wtid in &b.watched_task_ids {
                if let Some(tr) =
                    sqlx::query("SELECT status, output_json FROM tasks WHERE task_id = ?1")
                        .bind(wtid.as_uuid().to_string())
                        .fetch_optional(&mut *tx)
                        .await?
                {
                    let st: TaskState = enum_from_wire(&tr.try_get::<String, _>("status")?)?;
                    states.insert(wtid, st);
                    if let Some(os) = tr.try_get::<Option<String>, _>("output_json")? {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&os) {
                            outputs.insert(wtid, v);
                        }
                    }
                }
            }

            let decision = evaluate_barrier(&spec, &states, now);
            match decision {
                BarrierDecision::Waiting => {
                    active_barrier_owners.insert(b.owner_task_id);
                }
                BarrierDecision::Satisfied {
                    completed_ids,
                    failed_ids,
                } => {
                    let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                        .iter()
                        .map(|id| {
                            (
                                id.to_string(),
                                outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                            )
                        })
                        .collect();
                    let res = serde_json::json!({
                        "barrier_id": b.barrier_id,
                        "barrier_key": b.barrier_key,
                        "status": "satisfied",
                        "completed_ids": completed_ids,
                        "failed_ids": failed_ids,
                        "completed": completed_map,
                    });
                    sqlx::query(
                        "UPDATE barriers SET status = 'satisfied', result_json = ?1, resolved_at = ?2
                         WHERE barrier_id = ?3",
                    )
                    .bind(serde_json::to_string(&res)?)
                    .bind(fmt_ts(now)?)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;

                    append_event(
                        &mut tx,
                        NewEvent {
                            ts: now,
                            workflow_id: b.workflow_id,
                            task_id: Some(b.owner_task_id),
                            attempt_epoch: None,
                            execution_mode: ExecutionMode::Live,
                            kind: EventKind::BarrierSatisfied,
                            detail: res,
                        },
                    )
                    .await?;

                    let owner_st_str: Option<String> =
                        sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?1")
                            .bind(b.owner_task_id.as_uuid().to_string())
                            .fetch_optional(&mut *tx)
                            .await?;
                    if owner_st_str.as_deref() == Some("waiting_sync") {
                        transition_task_in_tx(
                            &mut tx,
                            b.owner_task_id,
                            TaskTransitionTrigger::SyncReady,
                            None,
                            now,
                        )
                        .await?;
                        report.tasks_unblocked += 1;
                    }
                }
                BarrierDecision::TimedOutProceed {
                    completed_ids,
                    failed_ids,
                } => {
                    let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                        .iter()
                        .map(|id| {
                            (
                                id.to_string(),
                                outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                            )
                        })
                        .collect();
                    let res = serde_json::json!({
                        "barrier_id": b.barrier_id,
                        "barrier_key": b.barrier_key,
                        "status": "timed_out",
                        "completed_ids": completed_ids,
                        "failed_ids": failed_ids,
                        "completed": completed_map,
                    });
                    sqlx::query(
                        "UPDATE barriers SET status = 'timed_out', result_json = ?1, resolved_at = ?2
                         WHERE barrier_id = ?3",
                    )
                    .bind(serde_json::to_string(&res)?)
                    .bind(fmt_ts(now)?)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;

                    append_event(
                        &mut tx,
                        NewEvent {
                            ts: now,
                            workflow_id: b.workflow_id,
                            task_id: Some(b.owner_task_id),
                            attempt_epoch: None,
                            execution_mode: ExecutionMode::Live,
                            kind: EventKind::BarrierTimedOut,
                            detail: res,
                        },
                    )
                    .await?;

                    let owner_st_str: Option<String> =
                        sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?1")
                            .bind(b.owner_task_id.as_uuid().to_string())
                            .fetch_optional(&mut *tx)
                            .await?;
                    if owner_st_str.as_deref() == Some("waiting_sync") {
                        transition_task_in_tx(
                            &mut tx,
                            b.owner_task_id,
                            TaskTransitionTrigger::SyncReady,
                            None,
                            now,
                        )
                        .await?;
                        report.tasks_unblocked += 1;
                    }
                }
                BarrierDecision::Failed {
                    completed_ids,
                    failed_ids,
                    reason,
                } => {
                    let res = serde_json::json!({
                        "barrier_id": b.barrier_id,
                        "barrier_key": b.barrier_key,
                        "status": "failed",
                        "completed_ids": completed_ids,
                        "failed_ids": failed_ids,
                        "reason": reason,
                    });
                    sqlx::query(
                        "UPDATE barriers SET status = 'failed', result_json = ?1, resolved_at = ?2
                         WHERE barrier_id = ?3",
                    )
                    .bind(serde_json::to_string(&res)?)
                    .bind(fmt_ts(now)?)
                    .bind(b.barrier_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.barriers_resolved += 1;

                    append_event(
                        &mut tx,
                        NewEvent {
                            ts: now,
                            workflow_id: b.workflow_id,
                            task_id: Some(b.owner_task_id),
                            attempt_epoch: None,
                            execution_mode: ExecutionMode::Live,
                            kind: EventKind::BarrierTimedOut,
                            detail: res,
                        },
                    )
                    .await?;

                    let owner_st_str: Option<String> =
                        sqlx::query_scalar("SELECT status FROM tasks WHERE task_id = ?1")
                            .bind(b.owner_task_id.as_uuid().to_string())
                            .fetch_optional(&mut *tx)
                            .await?;
                    if owner_st_str.as_deref() == Some("waiting_sync") {
                        transition_task_in_tx(
                            &mut tx,
                            b.owner_task_id,
                            TaskTransitionTrigger::Failed { reason },
                            None,
                            now,
                        )
                        .await?;
                    }
                }
            }
        }

        // 2. Reconcile DAG workflows that still have pending WaitingSync or Queued nodes
        let wf_rows = sqlx::query(
            "SELECT DISTINCT d.workflow_id
             FROM task_dependencies d
             JOIN tasks t ON d.workflow_id = t.workflow_id
             WHERE t.status IN ('waiting_sync', 'queued')",
        )
        .fetch_all(&mut *tx)
        .await?;

        for wfr in wf_rows {
            let wf_str: String = wfr.try_get("workflow_id")?;
            let wf_id = WorkflowId::from_uuid(parse_uuid(&wf_str)?);

            let node_rows = sqlx::query(
                "SELECT task_id, status, dag_failure_policy
                 FROM tasks WHERE workflow_id = ?1 AND dag_node_key IS NOT NULL
                 ORDER BY created_at ASC",
            )
            .bind(&wf_str)
            .fetch_all(&mut *tx)
            .await?;

            if node_rows.is_empty() {
                continue;
            }
            let policy = DagFailurePolicy::from_wire_str(
                &node_rows[0].try_get::<String, _>("dag_failure_policy")?,
            );

            let mut snapshots = Vec::with_capacity(node_rows.len());
            for nr in node_rows {
                let tid = TaskId::from_uuid(parse_uuid(nr.try_get("task_id")?)?);
                let st: TaskState = enum_from_wire(&nr.try_get::<String, _>("status")?)?;
                snapshots.push(DagNodeSnapshot {
                    task_id: tid,
                    state: st,
                    blocked_on_barrier: active_barrier_owners.contains(&tid),
                });
            }

            let dep_rows = sqlx::query(
                "SELECT depends_on_task_id, task_id FROM task_dependencies WHERE workflow_id = ?1",
            )
            .bind(&wf_str)
            .fetch_all(&mut *tx)
            .await?;
            let mut edges = Vec::with_capacity(dep_rows.len());
            for dr in dep_rows {
                let up = TaskId::from_uuid(parse_uuid(dr.try_get("depends_on_task_id")?)?);
                let down = TaskId::from_uuid(parse_uuid(dr.try_get("task_id")?)?);
                edges.push((up, down));
            }

            let actions = evaluate_dag_readiness(&snapshots, &edges, policy);
            for ready_tid in actions.ready_to_queue {
                transition_task_in_tx(
                    &mut tx,
                    ready_tid,
                    TaskTransitionTrigger::SyncReady,
                    None,
                    now,
                )
                .await?;
                report.tasks_unblocked += 1;
            }
            for (cancel_tid, reason) in actions.cancel_tasks {
                transition_task_in_tx(
                    &mut tx,
                    cancel_tid,
                    TaskTransitionTrigger::Cancelled {
                        reason: reason.clone(),
                    },
                    None,
                    now,
                )
                .await?;
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(cancel_tid),
                        attempt_epoch: None,
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::DownstreamCancelled,
                        detail: serde_json::json!({ "reason": reason }),
                    },
                )
                .await?;
                report.tasks_cancelled += 1;
            }
        }

        tx.commit().await?;
        Ok(report)
    }

    async fn read_shared_state(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError> {
        let (_ns, read_cap, _write_cap) =
            validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;

        let row_opt = sqlx::query(
            "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                    payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at
             FROM shared_state
             WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
        )
        .bind(params.scope.as_str())
        .bind(&params.scope_id)
        .bind(&params.key)
        .fetch_optional(&self.reader_pool)
        .await?;

        let mut reader_principals: Vec<String> = params.caller.principals.clone();
        let mut caller_task: Option<StoredTask> = None;
        if let Some(tid) = params.caller.task_id {
            let task = self
                .get_task(tid)
                .await?
                .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;
            if let Some(epoch) = params.caller.attempt_epoch {
                task.record.verify_epoch(epoch)?;
            }
            let grants = self.list_capability_grants(tid).await?;
            match grants.authorize(&read_cap, params.now) {
                AuthorizationDecision::Allowed { .. } => {}
                AuthorizationDecision::Denied { code, reason } => {
                    return Err(map_cap_denial(&code, reason).into());
                }
            }
            reader_principals.push(tid.to_string());
            reader_principals.push(task.record.agent_id.to_string());
            caller_task = Some(task);
        }

        let Some(row) = row_opt else {
            return Ok(None);
        };
        let entry = row_to_stored_state(&row, &self.default_artifacts)?;
        if let Some(exp) = entry.expires_at {
            if exp <= params.now {
                return Ok(None);
            }
        }

        if let Some(task) = caller_task {
            let principal_refs: Vec<&str> = reader_principals.iter().map(String::as_str).collect();
            authorize_state_read_any(&entry.acl, &principal_refs)?;

            // Anti-taint-laundering: reading a tainted blackboard entry taints the reader task!
            if entry.taint_state != TaintState::Clean {
                let merged = task.taint_state.merge_from(&entry.taint_state);
                if merged != task.taint_state {
                    let mut tx = self.begin_immediate().await?;
                    let taint_json = serde_json::to_string(&merged)?;
                    let now_str = fmt_ts(params.now)?;
                    sqlx::query(
                        "UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3",
                    )
                    .bind(&taint_json)
                    .bind(&now_str)
                    .bind(task.record.id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    append_event(
                        &mut tx,
                        NewEvent {
                            ts: params.now,
                            workflow_id: task.record.workflow_id,
                            task_id: Some(task.record.id),
                            attempt_epoch: Some(task.record.attempt_epoch),
                            execution_mode: task.execution_mode,
                            kind: EventKind::TaskTainted,
                            detail: serde_json::json!({
                                "via": "shared_state_read",
                                "scope": entry.scope,
                                "scope_id": entry.scope_id,
                                "key": entry.key,
                                "taint_state": merged,
                            }),
                        },
                    )
                    .await?;
                    tx.commit().await?;
                }
            }
        }

        Ok(Some(entry))
    }

    async fn list_shared_state(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let scope_str = scope.map(|s| s.as_str().to_string());
        let rows = sqlx::query(
            "SELECT scope_kind, scope_id, state_key, version, conflict_policy,
                    payload_ref_json, expires_at, updated_at
             FROM shared_state
             WHERE (?1 IS NULL OR scope_kind = ?1)
               AND (?2 IS NULL OR scope_id = ?2)
             ORDER BY scope_kind ASC, scope_id ASC, state_key ASC",
        )
        .bind(scope_str)
        .bind(scope_id)
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::new();
        for r in rows {
            let exp_str: Option<String> = r.try_get("expires_at")?;
            let expires_at = exp_str.as_deref().map(parse_ts).transpose()?;
            if let Some(exp) = expires_at {
                if exp <= now {
                    continue;
                }
            }
            let scope = StateScope::parse(&r.try_get::<String, _>("scope_kind")?)?;
            let policy: ConflictPolicy =
                enum_from_wire(&r.try_get::<String, _>("conflict_policy")?)?;
            let payload_ref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            let ver_i64: i64 = r.try_get("version")?;
            out.push(StoredStateSummary {
                scope,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                version: ver_i64 as u64,
                conflict_policy: policy,
                offloaded: matches!(payload_ref, PayloadRef::Blob { .. }),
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
        let (_ns, _read_cap, _write_cap) =
            validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;

        let existing_policy = self
            .peek_state_policy(params.scope, &params.scope_id, &params.key)
            .await?;
        let use_queue_lock = params.conflict_policy == Some(ConflictPolicy::SerializeQueue)
            || (params.conflict_policy.is_none()
                && existing_policy == Some(ConflictPolicy::SerializeQueue));

        let mut _queue_guard = None;
        let mut queue_contended = false;
        if use_queue_lock {
            let lock = self
                .queue_lock_for((params.scope, params.scope_id.clone(), params.key.clone()))
                .await;
            if let Ok(g) = lock.clone().try_lock_owned() {
                _queue_guard = Some(g);
            } else {
                queue_contended = true;
                _queue_guard = Some(lock.lock_owned().await);
            }
        }

        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        let outcome = apply_state_put_in_tx(
            &mut tx,
            &self.default_artifacts,
            StatePutSpec {
                scope: params.scope,
                scope_id: &params.scope_id,
                key: &params.key,
                value: &params.value,
                expected_version: params.expected_version,
                conflict_policy: params.conflict_policy,
                acl: params.acl.as_ref(),
                base_value: params.base_value.as_ref(),
                ttl_seconds: params.ttl_seconds,
                queue_contended,
            },
            &auth,
            params.now,
        )
        .await?;

        match outcome {
            StateWriteTxOutcome::Applied(entry) => {
                tx.commit().await?;
                Ok(*entry)
            }
            StateWriteTxOutcome::Conflict {
                err,
                conflict_row,
                escalate,
            } => {
                if let Some(c) = conflict_row {
                    persist_conflict_and_event_in_tx(&mut tx, c, escalate, params.now).await?;
                }
                tx.commit().await?;
                Err(err)
            }
        }
    }

    async fn delete_shared_state(&self, params: DeleteStateParams) -> Result<(), StateError> {
        validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;
        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        match apply_state_delete_in_tx(
            &mut tx,
            &self.default_artifacts,
            params.scope,
            &params.scope_id,
            &params.key,
            params.expected_version,
            &auth,
            params.now,
        )
        .await?
        {
            StateDeleteTxOutcome::Deleted => {
                tx.commit().await?;
                Ok(())
            }
            StateDeleteTxOutcome::Conflict { err, conflict_row } => {
                if let Some(c) = conflict_row {
                    persist_conflict_and_event_in_tx(&mut tx, c, false, params.now).await?;
                }
                tx.commit().await?;
                Err(err)
            }
        }
    }

    async fn commit_state_transaction(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError> {
        let mut lock_keys: Vec<QueueLockKey> = Vec::new();
        for op in &params.operations {
            match op {
                StateTxOperation::Put {
                    scope,
                    scope_id,
                    key,
                    conflict_policy,
                    ..
                } => {
                    validate_state_key_and_namespace(*scope, scope_id, key)?;
                    if *conflict_policy == Some(ConflictPolicy::SerializeQueue) {
                        lock_keys.push((*scope, scope_id.clone(), key.clone()));
                    }
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    ..
                } => {
                    validate_state_key_and_namespace(*scope, scope_id, key)?;
                }
            }
        }
        lock_keys.sort();
        lock_keys.dedup();
        let mut _guards = Vec::with_capacity(lock_keys.len());
        for lk in lock_keys {
            let lock = self.queue_lock_for(lk).await;
            _guards.push(lock.lock_owned().await);
        }

        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        let mut results = Vec::new();
        let mut deleted_keys = Vec::new();

        for op in &params.operations {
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
                    match apply_state_put_in_tx(
                        &mut tx,
                        &self.default_artifacts,
                        StatePutSpec {
                            scope: *scope,
                            scope_id,
                            key,
                            value,
                            expected_version: *expected_version,
                            conflict_policy: *conflict_policy,
                            acl: acl.as_ref(),
                            base_value: base_value.as_ref(),
                            ttl_seconds: *ttl_seconds,
                            queue_contended: false,
                        },
                        &auth,
                        params.now,
                    )
                    .await
                    {
                        Ok(StateWriteTxOutcome::Applied(entry)) => results.push(*entry),
                        Ok(StateWriteTxOutcome::Conflict { err, .. }) => {
                            tx.rollback().await?;
                            return Err(err);
                        }
                        Err(e) => {
                            tx.rollback().await?;
                            return Err(e);
                        }
                    }
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    expected_version,
                } => {
                    match apply_state_delete_in_tx(
                        &mut tx,
                        &self.default_artifacts,
                        *scope,
                        scope_id,
                        key,
                        *expected_version,
                        &auth,
                        params.now,
                    )
                    .await
                    {
                        Ok(StateDeleteTxOutcome::Deleted) => deleted_keys.push(key.clone()),
                        Ok(StateDeleteTxOutcome::Conflict { err, .. }) => {
                            tx.rollback().await?;
                            return Err(err);
                        }
                        Err(e) => {
                            tx.rollback().await?;
                            return Err(e);
                        }
                    }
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
        scope: Option<StateScope>,
        scope_id: Option<String>,
        key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        let wf_str = workflow_id.map(|w| w.as_uuid().to_string());
        let scope_str = scope.map(|s| s.as_str().to_string());
        let rows = sqlx::query(
            "SELECT conflict_id, workflow_id, task_id, attempt_epoch, scope_kind, scope_id,
                    state_key, policy, expected_version, current_version, resolution_status,
                    detail_json, created_at
             FROM state_conflicts
             WHERE (?1 IS NULL OR workflow_id = ?1)
               AND (?2 IS NULL OR scope_kind = ?2)
               AND (?3 IS NULL OR scope_id = ?3)
               AND (?4 IS NULL OR state_key = ?4)
             ORDER BY created_at ASC",
        )
        .bind(wf_str)
        .bind(scope_str)
        .bind(scope_id)
        .bind(key)
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let epoch_i64: i64 = r.try_get("attempt_epoch")?;
            let exp_i64: i64 = r.try_get("expected_version")?;
            let cur_i64: i64 = r.try_get("current_version")?;
            out.push(StoredStateConflict {
                conflict_id: parse_uuid(r.try_get("conflict_id")?)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?),
                task_id: TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?),
                attempt_epoch: AttemptEpoch::new(epoch_i64 as u64),
                scope: StateScope::parse(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                policy: enum_from_wire(&r.try_get::<String, _>("policy")?)?,
                expected_version: exp_i64 as u64,
                current_version: cur_i64 as u64,
                resolution_status: r.try_get("resolution_status")?,
                detail: serde_json::from_str(&r.try_get::<String, _>("detail_json")?)?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn acquire_lease(&self, params: AcquireLeaseParams) -> Result<StoredLease, StateError> {
        if params.resource_key.trim().is_empty() || params.ttl_seconds == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "lease resource_key must be non-empty and ttl_seconds > 0".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may acquire a lease".into(),
            }
            .into());
        }
        if let Some((_, _, write_cap)) = parse_state_lease_capability(&params.resource_key)? {
            authorize_cap_in_tx(&auth, &write_cap, params.now)?;
        }

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        let candidate_token = can_acquire_lease(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let prev_max_opt: Option<i64> = sqlx::query_scalar(
            "SELECT last_fencing_token FROM lease_tokens WHERE resource_key = ?1",
        )
        .bind(&params.resource_key)
        .fetch_optional(&mut *tx)
        .await?;
        let new_token = prev_max_opt.map_or(candidate_token, |prev| {
            candidate_token.max((prev as u64).saturating_add(1))
        });
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        let now_str = fmt_ts(params.now)?;
        let exp_str = fmt_ts(expires_at)?;
        sqlx::query(
            "INSERT INTO lease_tokens (resource_key, last_fencing_token)
             VALUES (?1, ?2)
             ON CONFLICT(resource_key) DO UPDATE SET
                last_fencing_token = excluded.last_fencing_token",
        )
        .bind(&params.resource_key)
        .bind(new_token as i64)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO leases
                (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(resource_key) DO UPDATE SET
                workflow_id = excluded.workflow_id,
                holder_task_id = excluded.holder_task_id,
                attempt_epoch = excluded.attempt_epoch,
                fencing_token = excluded.fencing_token,
                acquired_at = excluded.acquired_at,
                expires_at = excluded.expires_at",
        )
        .bind(&params.resource_key)
        .bind(task.record.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(new_token as i64)
        .bind(&now_str)
        .bind(&exp_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: task.record.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseAcquired,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": new_token,
                    "ttl_seconds": params.ttl_seconds,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredLease {
            resource_key: params.resource_key,
            workflow_id: task.record.workflow_id,
            holder_task_id: params.task_id,
            attempt_epoch: params.attempt_epoch,
            fencing_token: new_token,
            acquired_at: params.now,
            expires_at,
        })
    }

    async fn renew_lease(&self, params: RenewLeaseParams) -> Result<StoredLease, StateError> {
        if params.ttl_seconds == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "lease ttl_seconds must be > 0".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may renew a lease".into(),
            }
            .into());
        }

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        validate_lease_owner(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let mut lease = existing.expect("validated above");
        lease.expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        sqlx::query("UPDATE leases SET expires_at = ?1 WHERE resource_key = ?2")
            .bind(fmt_ts(lease.expires_at)?)
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: lease.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseRenewed,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": lease.fencing_token,
                    "ttl_seconds": params.ttl_seconds,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(lease)
    }

    async fn release_lease(&self, params: ReleaseLeaseParams) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        validate_lease_owner(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let lease = existing.expect("validated above");

        sqlx::query("DELETE FROM leases WHERE resource_key = ?1")
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: lease.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseReleased,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": lease.fencing_token,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn list_leases(&self) -> Result<Vec<StoredLease>, StateError> {
        let rows = sqlx::query(
            "SELECT resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token,
                    acquired_at, expires_at
             FROM leases
             ORDER BY acquired_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_lease).collect()
    }

    async fn reap_expired_and_dead_leases(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        let mut tx = self.begin_immediate().await?;
        let rows = sqlx::query(
            "SELECT l.resource_key, l.workflow_id, l.holder_task_id, l.attempt_epoch AS lease_epoch,
                    l.fencing_token, l.expires_at, t.status AS task_status, t.attempt_epoch AS task_epoch
             FROM leases l
             JOIN tasks t ON l.holder_task_id = t.task_id",
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut reaped = 0usize;
        for r in rows {
            let resource_key: String = r.try_get("resource_key")?;
            let wf_id = WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?);
            let holder_id = TaskId::from_uuid(parse_uuid(r.try_get("holder_task_id")?)?);
            let lease_epoch = r.try_get::<i64, _>("lease_epoch")? as u64;
            let task_epoch = r.try_get::<i64, _>("task_epoch")? as u64;
            let fencing_token = r.try_get::<i64, _>("fencing_token")? as u64;
            let expires_at = parse_ts(&r.try_get::<String, _>("expires_at")?)?;
            let task_state: TaskState = enum_from_wire(&r.try_get::<String, _>("task_status")?)?;

            let reason = if expires_at <= now {
                Some("ttl_expired")
            } else if task_state.is_terminal()
                || matches!(task_state, TaskState::Recovering | TaskState::Paused)
                || lease_epoch != task_epoch
            {
                Some("holder_inactive_or_epoch_changed")
            } else {
                None
            };

            if let Some(reason_str) = reason {
                sqlx::query("DELETE FROM leases WHERE resource_key = ?1")
                    .bind(&resource_key)
                    .execute(&mut *tx)
                    .await?;
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(holder_id),
                        attempt_epoch: Some(AttemptEpoch::new(lease_epoch)),
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::LeaseExpired,
                        detail: serde_json::json!({
                            "resource_key": resource_key,
                            "fencing_token": fencing_token,
                            "reason": reason_str,
                        }),
                    },
                )
                .await?;
                reaped += 1;
            }
        }

        tx.commit().await?;
        Ok(reaped)
    }

    async fn send_mailbox_message(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError> {
        validate_mailbox_or_topic_name(&params.recipient_mailbox, "mailbox")?;
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        if params.message_type.trim().is_empty() || params.max_deliveries == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "message_type must be non-empty and max_deliveries > 0".into(),
            }
            .into());
        }

        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.sender_task_id),
            attempt_epoch: Some(params.sender_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let sender = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.sender_task_id))
        })?;
        if sender.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: sender.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may send mailbox messages".into(),
            }
            .into());
        }

        if let Some(ref idem) = params.idempotency_key {
            let existing = sqlx::query(
                "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                        message_type, schema_version, payload_ref_json, taint_state_json,
                        delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                        expires_at, acked_at
                 FROM mailbox_messages
                 WHERE workflow_id = ?1 AND sender_task_id = ?2 AND idempotency_key = ?3",
            )
            .bind(sender.record.workflow_id.as_uuid().to_string())
            .bind(params.sender_task_id.as_uuid().to_string())
            .bind(idem.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                let msg = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
                if msg.recipient_mailbox != params.recipient_mailbox
                    || msg.message_type != params.message_type
                    || msg.schema_version != params.schema_version
                    || msg.payload != params.payload
                {
                    return Err(CoreError::IdempotencyConflict { key: idem.clone() }.into());
                }
                tx.commit().await?;
                return Ok(msg);
            }
        }

        enforce_mailbox_rate_limit_in_tx(
            &mut tx,
            sender.record.workflow_id,
            &params.recipient_mailbox,
            self.mailbox_rate_limit_max.load(AtomicOrdering::Relaxed),
            self.mailbox_rate_limit_window_secs
                .load(AtomicOrdering::Relaxed),
            params.now,
        )
        .await?;

        let (payload_ref, offloaded) =
            encode_state_payload(&params.payload, &self.default_artifacts)?;
        let payload_ref_json = serde_json::to_string(&payload_ref)?;
        let taint_json = serde_json::to_string(&sender.taint_state)?;
        let message_id = MessageId::from_uuid(Uuid::new_v4());
        let expires_at = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64));
        let created_str = fmt_ts(params.now)?;
        let exp_str = expires_at.map(fmt_ts).transpose()?;

        sqlx::query(
            "INSERT INTO mailbox_messages
                (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type,
                 schema_version, payload_ref_json, taint_state_json, idempotency_key,
                 delivery_attempts, max_deliveries, status, dlq_reason, created_at, expires_at, acked_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, 0, ?10, 'pending', NULL, ?11, ?12, NULL)",
        )
        .bind(message_id.as_uuid().to_string())
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(params.sender_task_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(&params.message_type)
        .bind(params.schema_version as i64)
        .bind(&payload_ref_json)
        .bind(&taint_json)
        .bind(params.idempotency_key.as_ref().map(|k| k.as_str().to_string()))
        .bind(params.max_deliveries as i64)
        .bind(&created_str)
        .bind(&exp_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: sender.record.workflow_id,
                task_id: Some(params.sender_task_id),
                attempt_epoch: Some(params.sender_epoch),
                execution_mode: sender.execution_mode,
                kind: EventKind::MessageSent,
                detail: serde_json::json!({
                    "message_id": message_id,
                    "recipient_mailbox": params.recipient_mailbox,
                    "message_type": params.message_type,
                    "schema_version": params.schema_version,
                    "offloaded": offloaded,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredMailboxMessage {
            message_id,
            workflow_id: sender.record.workflow_id,
            sender_task_id: params.sender_task_id,
            recipient_mailbox: params.recipient_mailbox,
            topic: None,
            message_type: params.message_type,
            schema_version: params.schema_version,
            payload: params.payload,
            taint_state: sender.taint_state.clone(),
            offloaded,
            delivery_attempts: 0,
            max_deliveries: params.max_deliveries,
            status: MessageStatus::Pending,
            dlq_reason: None,
            created_at: params.now,
            expires_at,
            acked_at: None,
        })
    }

    async fn subscribe_topic(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;

        let mut tx = self.begin_immediate().await?;
        let workflow_id = if let Some(tid) = params.task_id {
            let caller = StateCallerContext {
                task_id: Some(tid),
                attempt_epoch: params.attempt_epoch,
                principals: Vec::new(),
            };
            let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
                Ok(a) => a,
                Err(e) => {
                    if matches!(
                        e,
                        StateError::Core(
                            CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
                        )
                    ) {
                        let _ = tx.commit().await;
                    }
                    return Err(e);
                }
            };
            let t = auth
                .task
                .as_ref()
                .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;
            params.workflow_id.unwrap_or(t.record.workflow_id)
        } else {
            params.workflow_id.ok_or_else(|| {
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "workflow_id or X-Orbit-Task-Id is required to subscribe".into(),
                })
            })?
        };

        let wf_str = workflow_id.as_uuid().to_string();
        let created_str = fmt_ts(params.now)?;
        sqlx::query(
            "INSERT INTO topic_subscriptions (workflow_id, topic, mailbox_id, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(workflow_id, topic, mailbox_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id,
                task_id: params.task_id,
                attempt_epoch: params.attempt_epoch,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TopicSubscribed,
                detail: serde_json::json!({
                    "topic": params.topic,
                    "mailbox_id": params.mailbox_id,
                }),
            },
        )
        .await?;

        let actual_created_str: String = sqlx::query_scalar(
            "SELECT created_at FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 AND mailbox_id = ?3",
        )
        .bind(&wf_str)
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(StoredTopicSubscription {
            workflow_id,
            topic: params.topic,
            mailbox_id: params.mailbox_id,
            created_at: parse_ts(&actual_created_str)?,
        })
    }

    async fn unsubscribe_topic(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError> {
        validate_mailbox_or_topic_name(&topic, "topic")?;
        validate_mailbox_or_topic_name(&mailbox_id, "mailbox")?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "DELETE FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 AND mailbox_id = ?3",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(&topic)
        .bind(&mailbox_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn list_topic_subscriptions(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError> {
        let rows = sqlx::query(
            "SELECT workflow_id, topic, mailbox_id, created_at
             FROM topic_subscriptions WHERE workflow_id = ?1 ORDER BY topic ASC, mailbox_id ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredTopicSubscription {
                workflow_id: WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?),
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
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        if params.message_type.trim().is_empty() || params.max_deliveries == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "message_type must be non-empty and max_deliveries > 0".into(),
            }
            .into());
        }

        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.sender_task_id),
            attempt_epoch: Some(params.sender_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let sender = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.sender_task_id))
        })?;
        if sender.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: sender.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may publish topic messages".into(),
            }
            .into());
        }

        let subs: Vec<String> = sqlx::query_scalar(
            "SELECT mailbox_id FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 ORDER BY mailbox_id ASC",
        )
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(&params.topic)
        .fetch_all(&mut *tx)
        .await?;

        let (payload_ref, offloaded) =
            encode_state_payload(&params.payload, &self.default_artifacts)?;
        let payload_ref_json = serde_json::to_string(&payload_ref)?;
        let taint_json = serde_json::to_string(&sender.taint_state)?;
        let created_str = fmt_ts(params.now)?;
        let exp_str = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64))
            .map(fmt_ts)
            .transpose()?;

        let rl_max = self.mailbox_rate_limit_max.load(AtomicOrdering::Relaxed);
        let rl_win = self
            .mailbox_rate_limit_window_secs
            .load(AtomicOrdering::Relaxed);

        let mut message_ids = Vec::with_capacity(subs.len());
        for mailbox_id in &subs {
            enforce_mailbox_rate_limit_in_tx(
                &mut tx,
                sender.record.workflow_id,
                mailbox_id,
                rl_max,
                rl_win,
                params.now,
            )
            .await?;

            let mid = MessageId::from_uuid(Uuid::new_v4());
            sqlx::query(
                "INSERT INTO mailbox_messages
                    (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type,
                     schema_version, payload_ref_json, taint_state_json, idempotency_key,
                     delivery_attempts, max_deliveries, status, dlq_reason, created_at, expires_at, acked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 0, ?10, 'pending', NULL, ?11, ?12, NULL)",
            )
            .bind(mid.as_uuid().to_string())
            .bind(sender.record.workflow_id.as_uuid().to_string())
            .bind(params.sender_task_id.as_uuid().to_string())
            .bind(mailbox_id)
            .bind(&params.topic)
            .bind(&params.message_type)
            .bind(params.schema_version as i64)
            .bind(&payload_ref_json)
            .bind(&taint_json)
            .bind(params.max_deliveries as i64)
            .bind(&created_str)
            .bind(&exp_str)
            .execute(&mut *tx)
            .await?;
            message_ids.push(mid);
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: sender.record.workflow_id,
                task_id: Some(params.sender_task_id),
                attempt_epoch: Some(params.sender_epoch),
                execution_mode: sender.execution_mode,
                kind: EventKind::MessagePublished,
                detail: serde_json::json!({
                    "topic": params.topic,
                    "message_type": params.message_type,
                    "published_count": message_ids.len(),
                    "message_ids": message_ids,
                    "offloaded": offloaded,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(message_ids)
    }

    async fn receive_mailbox_messages(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.reader_task_id),
            attempt_epoch: Some(params.reader_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let reader = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.reader_task_id))
        })?;
        if reader.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: reader.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may receive mailbox messages".into(),
            }
            .into());
        }

        let _ = reap_expired_messages_in_tx(&mut tx, params.now).await?;
        let wf_id = params.workflow_id.unwrap_or(reader.record.workflow_id);
        let limit = params.limit.clamp(1, 200) as i64;

        let rows = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages
             WHERE workflow_id = ?1 AND recipient_mailbox = ?2 AND status = 'pending'
             ORDER BY created_at ASC, rowid ASC
             LIMIT ?3",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.mailbox_id)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut delivered = Vec::with_capacity(rows.len());
        let mut next_taint = reader.taint_state.clone();
        for r in &rows {
            let mut stored = row_to_stored_mailbox_message(r, &self.default_artifacts)?;
            let mut env = MessageEnvelope {
                message_id: stored.message_id,
                workflow_id: stored.workflow_id,
                sender_task_id: stored.sender_task_id,
                recipient_mailbox: stored.recipient_mailbox.clone(),
                topic: stored.topic.clone(),
                message_type: stored.message_type.clone(),
                schema_version: stored.schema_version,
                payload_schema_json: None,
                idempotency_key: None,
                taint_state: stored.taint_state.clone(),
                delivery_attempts: stored.delivery_attempts,
                max_deliveries: stored.max_deliveries,
                status: stored.status,
                dlq_reason: stored.dlq_reason.clone(),
                created_at: stored.created_at,
                expires_at: stored.expires_at,
            };
            if env.mark_delivered(params.now).is_err() {
                continue;
            }
            stored.delivery_attempts = env.delivery_attempts;
            stored.status = env.status;

            sqlx::query(
                "UPDATE mailbox_messages
                 SET status = 'delivered', delivery_attempts = ?1
                 WHERE message_id = ?2",
            )
            .bind(env.delivery_attempts as i64)
            .bind(stored.message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: stored.workflow_id,
                    task_id: Some(params.reader_task_id),
                    attempt_epoch: Some(params.reader_epoch),
                    execution_mode: reader.execution_mode,
                    kind: EventKind::MessageDelivered,
                    detail: serde_json::json!({
                        "message_id": stored.message_id,
                        "mailbox_id": params.mailbox_id,
                        "delivery_attempt": stored.delivery_attempts,
                    }),
                },
            )
            .await?;

            next_taint = next_taint.merge_from(&stored.taint_state);
            delivered.push(stored);
        }

        if next_taint != reader.taint_state {
            let taint_json = serde_json::to_string(&next_taint)?;
            let now_str = fmt_ts(params.now)?;
            sqlx::query(
                "UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3",
            )
            .bind(&taint_json)
            .bind(&now_str)
            .bind(params.reader_task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: reader.record.workflow_id,
                    task_id: Some(params.reader_task_id),
                    attempt_epoch: Some(params.reader_epoch),
                    execution_mode: reader.execution_mode,
                    kind: EventKind::TaskTainted,
                    detail: serde_json::json!({
                        "via": "mailbox_receive",
                        "mailbox_id": params.mailbox_id,
                        "taint_state": next_taint,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok(delivered)
    }

    async fn ack_mailbox_message(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(task_id),
            attempt_epoch: Some(attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let caller_task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let row = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages WHERE message_id = ?1",
        )
        .bind(message_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CoreError::MessageNotFound { message_id })?;

        let mut stored = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
        let mut env = stored_to_envelope(&stored);
        if let Err(err) = env.ack(now) {
            if env.status == MessageStatus::Expired {
                sqlx::query(
                    "UPDATE mailbox_messages SET status = 'expired', dlq_reason = ?1 WHERE message_id = ?2",
                )
                .bind(&env.dlq_reason)
                .bind(message_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let now_str = fmt_ts(now)?;
        sqlx::query(
            "UPDATE mailbox_messages SET status = 'acked', acked_at = ?1 WHERE message_id = ?2",
        )
        .bind(&now_str)
        .bind(message_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: stored.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(attempt_epoch),
                execution_mode: caller_task.execution_mode,
                kind: EventKind::MessageAcked,
                detail: serde_json::json!({
                    "message_id": message_id,
                    "mailbox_id": stored.recipient_mailbox,
                }),
            },
        )
        .await?;

        stored.status = MessageStatus::Acked;
        stored.acked_at = Some(now);
        tx.commit().await?;
        Ok(stored)
    }

    async fn nack_mailbox_message(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(task_id),
            attempt_epoch: Some(attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let caller_task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let row = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages WHERE message_id = ?1",
        )
        .bind(message_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CoreError::MessageNotFound { message_id })?;

        let mut stored = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
        let mut env = stored_to_envelope(&stored);
        let new_status = env.nack(&reason, now)?;

        sqlx::query(
            "UPDATE mailbox_messages SET status = ?1, dlq_reason = ?2 WHERE message_id = ?3",
        )
        .bind(new_status.as_str())
        .bind(&env.dlq_reason)
        .bind(message_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if matches!(
            new_status,
            MessageStatus::DeadLettered | MessageStatus::Expired
        ) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: stored.workflow_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(attempt_epoch),
                    execution_mode: caller_task.execution_mode,
                    kind: EventKind::MessageDeadLettered,
                    detail: serde_json::json!({
                        "message_id": message_id,
                        "mailbox_id": stored.recipient_mailbox,
                        "dlq_reason": env.dlq_reason,
                        "nack_reason": reason,
                        "delivery_attempts": stored.delivery_attempts,
                    }),
                },
            )
            .await?;
        }

        stored.status = new_status;
        stored.dlq_reason = env.dlq_reason;
        tx.commit().await?;
        Ok(stored)
    }

    async fn list_dlq_messages(
        &self,
        workflow_id: Option<WorkflowId>,
        mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let wf_str = workflow_id.map(|w| w.as_uuid().to_string());
        let rows = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages
             WHERE status IN ('dead_lettered', 'expired')
               AND (?1 IS NULL OR workflow_id = ?1)
               AND (?2 IS NULL OR recipient_mailbox = ?2)
             ORDER BY created_at ASC",
        )
        .bind(wf_str)
        .bind(mailbox_id)
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter()
            .map(|r| row_to_stored_mailbox_message(r, &self.default_artifacts))
            .collect()
    }

    async fn reap_expired_messages(&self, now: OffsetDateTime) -> Result<usize, StateError> {
        let mut tx = self.begin_immediate().await?;
        let reaped = reap_expired_messages_in_tx(&mut tx, now).await?;
        tx.commit().await?;
        Ok(reaped)
    }

    async fn set_workflow_supervision_policy(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let wf_str = workflow_id.as_uuid().to_string();
        let policy_json = serde_json::to_string(&policy)?;
        let now_str = fmt_ts(now)?;

        let res = sqlx::query(
            "UPDATE workflows SET supervision_policy_json = ?1, updated_at = ?2 WHERE workflow_id = ?3",
        )
        .bind(&policy_json)
        .bind(&now_str)
        .bind(&wf_str)
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() == 0 {
            let limits_json = serde_json::to_string(&BudgetLimits::default())?;
            let usage_json = serde_json::to_string(&BudgetDelta::ZERO)?;
            sqlx::query(
                "INSERT INTO workflows
                    (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at, supervision_policy_json)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?4, ?5)",
            )
            .bind(&wf_str)
            .bind(&limits_json)
            .bind(&usage_json)
            .bind(&now_str)
            .bind(&policy_json)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    async fn apply_task_failure_supervision(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        let mut tx = self.begin_immediate().await?;

        let failed_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE task_id = ?1",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {failed_task_id} not found")))?;

        let failed_task = row_to_stored_task(&failed_row)?;
        if let Some(epoch) = presented_epoch {
            if let Err(err) = failed_task.record.verify_epoch(epoch) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: failed_task.record.workflow_id,
                        task_id: Some(failed_task_id),
                        attempt_epoch: Some(failed_task.record.attempt_epoch),
                        execution_mode: failed_task.execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": failed_task.record.attempt_epoch,
                            "presented_epoch": epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                return Err(err.into());
            }
        }

        if failed_task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: failed_task.record.state,
                to: TaskState::Failed,
                reason: "task failure supervision requires task in Running state".into(),
            }
            .into());
        }

        let wf_id = failed_task.record.workflow_id;
        let wf_str = wf_id.as_uuid().to_string();
        let sup_json: String = sqlx::query_scalar(
            "SELECT supervision_policy_json FROM workflows WHERE workflow_id = ?1",
        )
        .bind(&wf_str)
        .fetch_one(&mut *tx)
        .await?;
        let policy: SupervisionPolicy = serde_json::from_str(&sup_json)?;

        // Check for unresolved IN_FLIGHT or OUTCOME_UNKNOWN external effects (INV-05).
        let in_flight_ids: Vec<String> = sqlx::query_scalar(
            "SELECT effect_id FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let now_str = fmt_ts(now)?;
        for eid_str in &in_flight_ids {
            sqlx::query(
                "UPDATE effects SET status = 'outcome_unknown', updated_at = ?1 WHERE effect_id = ?2",
            )
            .bind(&now_str)
            .bind(eid_str)
            .execute(&mut *tx)
            .await?;
        }

        let unknown_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'outcome_unknown'",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let has_outcome_unknown = unknown_count > 0;

        // Collect workflow task graph (parent_task_id + task_dependencies) for subtree/workflow scope.
        let wf_task_rows =
            sqlx::query("SELECT task_id, status, parent_task_id FROM tasks WHERE workflow_id = ?1")
                .bind(&wf_str)
                .fetch_all(&mut *tx)
                .await?;

        let mut task_states_map: HashMap<TaskId, TaskState> = HashMap::new();
        let mut parent_children: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
        let mut non_terminal_ids = Vec::new();
        for r in wf_task_rows {
            let tid = TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?);
            let st: TaskState = enum_from_wire(&r.try_get::<String, _>("status")?)?;
            task_states_map.insert(tid, st);
            if !st.is_terminal() {
                non_terminal_ids.push(tid);
            }
            let p_opt: Option<String> = r.try_get("parent_task_id")?;
            if let Some(p_str) = p_opt {
                let p = TaskId::from_uuid(parse_uuid(&p_str)?);
                parent_children.entry(p).or_default().push(tid);
            }
        }

        let dep_rows = sqlx::query(
            "SELECT depends_on_task_id, task_id FROM task_dependencies WHERE workflow_id = ?1",
        )
        .bind(&wf_str)
        .fetch_all(&mut *tx)
        .await?;
        let mut all_edges: HashMap<TaskId, Vec<TaskId>> = parent_children.clone();
        for r in dep_rows {
            let up = TaskId::from_uuid(parse_uuid(r.try_get("depends_on_task_id")?)?);
            let down = TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?);
            all_edges.entry(up).or_default().push(down);
        }

        let subtree_all = bfs_descendants(failed_task_id, &all_edges, &task_states_map);
        let dynamic_children_only =
            bfs_descendants(failed_task_id, &parent_children, &task_states_map);

        let decision = evaluate_supervision(
            policy,
            failed_task_id,
            has_outcome_unknown,
            failed_task.supervision_restarts,
            &subtree_all,
            &non_terminal_ids,
        );

        let task_final_state = match &decision {
            SupervisionDecision::EscalatePaused { reason, .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Paused {
                        reason: format!("{failure_reason}: {reason}"),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::RestartTasks {
                next_restart_count, ..
            } => {
                sqlx::query("UPDATE tasks SET supervision_restarts = ?1 WHERE task_id = ?2")
                    .bind(*next_restart_count as i64)
                    .bind(failed_task_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                let _ = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::RecoveryTriggered {
                        reason: format!(
                            "supervision restart #{next_restart_count}: {failure_reason}"
                        ),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::RecoveryReadyToRequeue,
                    None,
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::EscalateFailed { reason, .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: format!("{failure_reason} ({reason})"),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    &dynamic_children_only,
                    &task_states_map,
                    "parent subtree failed after supervision restarts exhausted",
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::IsolateFailedBranch { .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: failure_reason,
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                // Dynamic parent_task_id children (not managed by DAG task_dependencies) get isolated;
                // DAG dependency cancellation continues cleanly inside reconcile_dag_and_barriers.
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    &dynamic_children_only,
                    &task_states_map,
                    "isolated failed parent branch",
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::FailWorkflow {
                cancel_task_ids, ..
            } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: failure_reason,
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    cancel_task_ids,
                    &task_states_map,
                    "workflow supervision policy FailWorkflow triggered",
                    now,
                )
                .await?;
                sqlx::query(
                    "UPDATE workflows SET status = 'failed', updated_at = ?1 WHERE workflow_id = ?2",
                )
                .bind(&now_str)
                .bind(&wf_str)
                .execute(&mut *tx)
                .await?;
                rec.state
            }
        };

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(failed_task_id),
                attempt_epoch: Some(failed_task.record.attempt_epoch),
                execution_mode: failed_task.execution_mode,
                kind: EventKind::SupervisionActionApplied,
                detail: serde_json::to_value(&decision)?,
            },
        )
        .await?;

        tx.commit().await?;
        Ok(SupervisionOutcome {
            decision,
            workflow_id: wf_id,
            task_final_state,
        })
    }

    async fn register_model(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        if spec.model_id.trim().is_empty() || spec.provider.trim().is_empty() {
            return Err(CoreError::InvalidIdentifier {
                reason: "model_id and provider must be non-empty".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(now)?;
        let caps_json = serde_json::to_string(&spec.capabilities)?;
        let cost_tier_str = enum_to_wire(&spec.cost_tier)?;
        let health_str = enum_to_wire(&spec.health)?;
        sqlx::query(
            "INSERT INTO models
                (model_id, provider, display_name, capabilities_json, context_window_tokens,
                 cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                 expected_latency_ms, health, enabled, upstream_model_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(model_id) DO UPDATE SET
                provider = excluded.provider,
                display_name = excluded.display_name,
                capabilities_json = excluded.capabilities_json,
                context_window_tokens = excluded.context_window_tokens,
                cost_tier = excluded.cost_tier,
                input_nano_usd_per_token = excluded.input_nano_usd_per_token,
                output_nano_usd_per_token = excluded.output_nano_usd_per_token,
                expected_latency_ms = excluded.expected_latency_ms,
                health = excluded.health,
                enabled = excluded.enabled,
                upstream_model_id = excluded.upstream_model_id,
                updated_at = excluded.updated_at",
        )
        .bind(&spec.model_id)
        .bind(&spec.provider)
        .bind(&spec.display_name)
        .bind(&caps_json)
        .bind(i64::from(spec.context_window_tokens))
        .bind(&cost_tier_str)
        .bind(spec.input_nano_usd_per_token as i64)
        .bind(spec.output_nano_usd_per_token as i64)
        .bind(i64::from(spec.expected_latency_ms))
        .bind(&health_str)
        .bind(if spec.enabled { 1_i64 } else { 0_i64 })
        .bind(&spec.upstream_model_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredModel {
            spec: spec.clone(),
            updated_at: now,
        })
    }

    async fn list_models(&self) -> Result<Vec<StoredModel>, StateError> {
        let rows = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, upstream_model_id, updated_at
             FROM models
             ORDER BY model_id ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_model).collect()
    }

    async fn get_model(&self, model_id: &str) -> Result<Option<StoredModel>, StateError> {
        let row = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, upstream_model_id, updated_at
             FROM models
             WHERE model_id = ?1",
        )
        .bind(model_id)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_model).transpose()
    }

    async fn set_model_health(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(now)?;
        let health_str = enum_to_wire(&health)?;
        let res = sqlx::query("UPDATE models SET health = ?1, updated_at = ?2 WHERE model_id = ?3")
            .bind(&health_str)
            .bind(&now_str)
            .bind(model_id)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(CoreError::ModelNotFound {
                model_id: model_id.to_string(),
            }
            .into());
        }
        let row = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, updated_at
             FROM models
             WHERE model_id = ?1",
        )
        .bind(model_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_stored_model(&row)
    }

    async fn get_cached_llm_response(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "SELECT cache_key, model_id, provider, response_json, input_tokens, output_tokens,
                    saved_cost_nano_usd, hit_count, created_at, expires_at
             FROM llm_response_cache
             WHERE cache_key = ?1",
        )
        .bind(cache_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let expires_at = parse_ts(&row.try_get::<String, _>("expires_at")?)?;
        if expires_at <= now {
            sqlx::query("DELETE FROM llm_response_cache WHERE cache_key = ?1")
                .bind(cache_key.as_str())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(None);
        }

        let next_hits = row.try_get::<i64, _>("hit_count")?.max(0) + 1;
        sqlx::query("UPDATE llm_response_cache SET hit_count = ?1 WHERE cache_key = ?2")
            .bind(next_hits)
            .bind(cache_key.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        Ok(Some(CachedLlmResponse {
            cache_key: ContentDigest::new(row.try_get::<String, _>("cache_key")?)?,
            model_id: row.try_get("model_id")?,
            provider: row.try_get("provider")?,
            response_json: serde_json::from_str(&row.try_get::<String, _>("response_json")?)?,
            input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
            output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
            saved_cost_nano_usd: row.try_get::<i64, _>("saved_cost_nano_usd")?.max(0) as u64,
            hit_count: next_hits as u64,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            expires_at,
        }))
    }

    async fn put_cached_llm_response(&self, params: PutCachedLlmParams) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let created_str = fmt_ts(params.now)?;
        let expires_str =
            fmt_ts(params.now + TimeDuration::seconds(params.ttl_seconds.max(1) as i64))?;
        let resp_str = serde_json::to_string(&params.response_json)?;
        sqlx::query(
            "INSERT INTO llm_response_cache
                (cache_key, model_id, provider, response_json, input_tokens, output_tokens,
                 saved_cost_nano_usd, hit_count, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                response_json = excluded.response_json,
                input_tokens = excluded.input_tokens,
                output_tokens = excluded.output_tokens,
                saved_cost_nano_usd = excluded.saved_cost_nano_usd,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at",
        )
        .bind(params.cache_key.as_str())
        .bind(&params.model_id)
        .bind(&params.provider)
        .bind(&resp_str)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.saved_cost_nano_usd as i64)
        .bind(&created_str)
        .bind(&expires_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn save_execution_plan(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let cfg_json = serde_json::to_string(&params.planner_config)?;
        let ceil_json = serde_json::to_string(&params.capability_ceiling)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.plan.status)?;
        sqlx::query(
            "INSERT INTO execution_plans
                (plan_id, workflow_id, goal, plan_version, schema_version, planner_model_id,
                 planner_config_json, capability_ceiling_json, plan_json, status, replan_count,
                 rejection_reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .bind(params.plan.workflow_id.as_uuid().to_string())
        .bind(&params.plan.goal)
        .bind(i64::from(params.plan.plan_version))
        .bind(i64::from(params.plan.schema_version))
        .bind(&params.plan.planner_model_id)
        .bind(&cfg_json)
        .bind(&ceil_json)
        .bind(&plan_json)
        .bind(&status_str)
        .bind(i64::from(params.plan.replan_count))
        .bind(&params.plan.rejection_reason)
        .bind(fmt_ts(params.plan.created_at)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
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
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.status)?;
        sqlx::query(
            "INSERT INTO plan_revisions
                (revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(params.revision_id.to_string())
        .bind(params.plan_id.as_uuid().to_string())
        .bind(i64::from(params.plan_version))
        .bind(&params.planner_model_id)
        .bind(&status_str)
        .bind(&plan_json)
        .bind(&params.reason)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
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
        let row = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans WHERE plan_id = ?1",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_plan).transpose()
    }

    async fn list_execution_plans(&self) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let rows = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans ORDER BY created_at DESC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_plan).collect()
    }

    async fn update_execution_plan(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.plan.status)?;
        let res = sqlx::query(
            "UPDATE execution_plans
             SET plan_version = ?1, planner_model_id = ?2, plan_json = ?3, status = ?4,
                 replan_count = ?5, rejection_reason = ?6, updated_at = ?7
             WHERE plan_id = ?8",
        )
        .bind(i64::from(params.plan.plan_version))
        .bind(&params.plan.planner_model_id)
        .bind(&plan_json)
        .bind(&status_str)
        .bind(i64::from(params.plan.replan_count))
        .bind(&params.plan.rejection_reason)
        .bind(&now_str)
        .bind(params.plan.plan_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(CoreError::PlanNotFound {
                plan_id: params.plan.plan_id,
            }
            .into());
        }
        let row = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans WHERE plan_id = ?1",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_stored_plan(&row)
    }

    async fn list_plan_revisions(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError> {
        let rows = sqlx::query(
            "SELECT revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at
             FROM plan_revisions WHERE plan_id = ?1 ORDER BY plan_version ASC, created_at ASC",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(StoredPlanRevision {
                revision_id: parse_uuid(row.try_get("revision_id")?)?,
                plan_id: PlanId::from_uuid(parse_uuid(row.try_get("plan_id")?)?),
                plan_version: row.try_get::<i64, _>("plan_version")?.max(0) as u32,
                planner_model_id: row.try_get("planner_model_id")?,
                status: enum_from_wire(&row.try_get::<String, _>("status")?)?,
                plan: serde_json::from_str(&row.try_get::<String, _>("plan_json")?)?,
                reason: row.try_get("reason")?,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    async fn workflow_outcome_unknown_effect(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError> {
        let row = sqlx::query(
            "SELECT e.effect_id
             FROM effects e
             JOIN tasks t ON e.task_id = t.task_id
             WHERE t.workflow_id = ?1 AND e.status = 'outcome_unknown'
             LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        match row {
            Some(r) => Ok(Some(EffectId::from_uuid(parse_uuid(
                r.try_get("effect_id")?,
            )?))),
            None => Ok(None),
        }
    }

    async fn save_context_bundle(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError> {
        let mut tx = self.begin_immediate().await?;
        let b = &params.bundle;
        let bundle_json = serde_json::to_string(b)?;
        let taint_json = serde_json::to_string(&b.merged_taint)?;
        let created_str = fmt_ts(b.created_at)?;
        sqlx::query(
            "INSERT INTO context_bundles (
                bundle_id, workflow_id, target_task_id, target_model_id,
                context_digest, bundle_json, taint_state_json, inline_bytes, omitted_bytes, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(b.bundle_id.as_uuid().to_string())
        .bind(b.workflow_id.as_uuid().to_string())
        .bind(b.target_task_id.as_uuid().to_string())
        .bind(&b.target_model_id)
        .bind(b.context_digest.as_str())
        .bind(&bundle_json)
        .bind(&taint_json)
        .bind(b.total_inline_bytes as i64)
        .bind(b.omitted_raw_history_bytes as i64)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(params.bundle)
    }

    async fn get_context_bundle(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError> {
        let row = sqlx::query("SELECT bundle_json FROM context_bundles WHERE bundle_id = ?1")
            .bind(bundle_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;
        match row {
            Some(r) => Ok(Some(serde_json::from_str(
                &r.try_get::<String, _>("bundle_json")?,
            )?)),
            None => Ok(None),
        }
    }

    async fn list_context_bundles_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        let rows = sqlx::query(
            "SELECT bundle_json FROM context_bundles WHERE workflow_id = ?1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(serde_json::from_str(
                &r.try_get::<String, _>("bundle_json")?,
            )?);
        }
        Ok(out)
    }

    async fn record_verification(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError> {
        let mut tx = self.begin_immediate().await?;
        let verdict_str = enum_to_wire(&params.verdict)?;
        let policy_json = serde_json::to_string(&params.policy)?;
        let outcomes_json = serde_json::to_string(&params.outcomes)?;
        let created_str = fmt_ts(params.created_at)?;
        sqlx::query(
            "INSERT INTO verifications (
                verification_id, workflow_id, plan_id, task_id, verdict,
                policy_json, outcomes_json, remediation_count, verifier_model_id, detail, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(params.verification_id.as_uuid().to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.plan_id.map(|p| p.as_uuid().to_string()))
        .bind(params.task_id.map(|t| t.as_uuid().to_string()))
        .bind(&verdict_str)
        .bind(&policy_json)
        .bind(&outcomes_json)
        .bind(i64::from(params.remediation_count))
        .bind(&params.verifier_model_id)
        .bind(&params.detail)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredVerification {
            verification_id: params.verification_id,
            workflow_id: params.workflow_id,
            plan_id: params.plan_id,
            task_id: params.task_id,
            verdict: params.verdict,
            policy: params.policy,
            outcomes: params.outcomes,
            remediation_count: params.remediation_count,
            verifier_model_id: params.verifier_model_id,
            detail: params.detail,
            created_at: params.created_at,
        })
    }

    async fn get_verification(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<StoredVerification>, StateError> {
        let row = sqlx::query(
            "SELECT verification_id, workflow_id, plan_id, task_id, verdict, policy_json,
                    outcomes_json, remediation_count, verifier_model_id, detail, created_at
             FROM verifications WHERE verification_id = ?1",
        )
        .bind(verification_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_verification).transpose()
    }

    async fn list_verifications_for_workflow(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError> {
        let rows = sqlx::query(
            "SELECT verification_id, workflow_id, plan_id, task_id, verdict, policy_json,
                    outcomes_json, remediation_count, verifier_model_id, detail, created_at
             FROM verifications WHERE workflow_id = ?1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_verification).collect()
    }

    async fn create_tenant(
        &self,
        tenant: &orbit_core::TenantRecord,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.begin_immediate().await?;
        let status_str = enum_to_wire(&tenant.status)?;
        let quota_json = serde_json::to_string(&tenant.quota)?;
        let created_str = fmt_ts(tenant.created_at)?;
        sqlx::query(
            "INSERT INTO tenants (tenant_id, display_name, status, quota_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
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
             FROM tenants WHERE tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tenant).transpose()
    }

    async fn list_tenants(&self) -> Result<Vec<orbit_core::TenantRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at
             FROM tenants ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tenant).collect()
    }

    async fn update_tenant_status(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: orbit_core::TenantStatus,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.begin_immediate().await?;
        let status_str = enum_to_wire(&status)?;
        let res = sqlx::query("UPDATE tenants SET status = ?1 WHERE tenant_id = ?2")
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
        let mut tx = self.begin_immediate().await?;
        let roles_json = serde_json::to_string(&params.roles)?;
        let expires_str = params.expires_at.map(fmt_ts).transpose()?;
        let created_str = fmt_ts(params.created_at)?;
        sqlx::query(
            "INSERT INTO api_keys (
                key_id, tenant_id, name, key_prefix, key_hash_sha256,
                roles_json, expires_at, revoked_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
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
             FROM api_keys WHERE key_hash_sha256 = ?1",
        )
        .bind(key_hash_sha256)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_api_key).transpose()
    }

    async fn list_api_keys(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredApiKey>, StateError> {
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, key_prefix, key_hash_sha256,
                    roles_json, expires_at, revoked_at, created_at
             FROM api_keys WHERE tenant_id = ?1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_api_key).collect()
    }

    async fn revoke_api_key(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        revoked_at: OffsetDateTime,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.begin_immediate().await?;
        let revoked_str = fmt_ts(revoked_at)?;
        let res = sqlx::query(
            "UPDATE api_keys SET revoked_at = COALESCE(revoked_at, ?1)
             WHERE key_id = ?2 AND tenant_id = ?3",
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
             FROM api_keys WHERE key_id = ?1 AND tenant_id = ?2",
        )
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .fetch_one(&self.reader_pool)
        .await?;
        row_to_api_key(&row)
    }

    async fn set_agent_tenant(
        &self,
        agent_id: AgentId,
        version: &str,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE agents SET tenant_id = ?1 WHERE agent_id = ?2 AND version = ?3")
            .bind(tenant_id.as_str())
            .bind(agent_id.as_uuid().to_string())
            .bind(version)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_agent_tenant(
        &self,
        agent_id: AgentId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT tenant_id FROM agents WHERE agent_id = ?1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(agent_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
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
             FROM agents WHERE tenant_id = ?1 ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_agent).collect()
    }

    async fn set_workflow_tenant(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE workflows SET tenant_id = ?1 WHERE workflow_id = ?2")
            .bind(tenant_id.as_str())
            .bind(workflow_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn set_task_tenant(
        &self,
        task_id: TaskId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tasks SET tenant_id = ?1 WHERE task_id = ?2")
            .bind(tenant_id.as_str())
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_task_tenant(
        &self,
        task_id: TaskId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM tasks WHERE task_id = ?1")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&self.reader_pool)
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
            let status_str = enum_to_wire(&st)?;
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = ?1 AND status = ?2
                 ORDER BY created_at DESC LIMIT ?3",
            )
            .bind(tenant_id.as_str())
            .bind(status_str)
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        } else {
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = ?1
                 ORDER BY created_at DESC LIMIT ?2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        };
        rows.iter().map(row_to_stored_task).collect()
    }

    async fn set_plan_tenant(
        &self,
        plan_id: PlanId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE execution_plans SET tenant_id = ?1 WHERE plan_id = ?2")
            .bind(tenant_id.as_str())
            .bind(plan_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn set_tool_tenant(
        &self,
        tool_id: ToolId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tools SET tenant_id = ?1 WHERE tool_id = ?2")
            .bind(tenant_id.as_str())
            .bind(tool_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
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
             FROM tools WHERE tenant_id = ?1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tool).collect()
    }

    async fn record_tenant_event(
        &self,
        tenant_id: &orbit_core::TenantId,
        params: RecordEventParams,
    ) -> Result<(), StateError> {
        self.record_event(params).await?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "UPDATE events SET tenant_id = ?1 WHERE seq_id = (SELECT MAX(seq_id) FROM events)",
        )
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn export_audit_events(
        &self,
        tenant_id: &orbit_core::TenantId,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = if let Some(since_ts) = since {
            let since_str = fmt_ts(since_ts)?;
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = ?1 AND ts >= ?2
                 ORDER BY seq_id ASC LIMIT ?3",
            )
            .bind(tenant_id.as_str())
            .bind(since_str)
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        } else {
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = ?1
                 ORDER BY seq_id ASC LIMIT ?2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        };
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq_id")?;
            let ts_str: String = row.try_get("ts")?;
            let wf_str: String = row.try_get("workflow_id")?;
            let t_str: Option<String> = row.try_get("task_id")?;
            let ep_i64: Option<i64> = row.try_get("attempt_epoch")?;
            let mode_str: String = row.try_get("execution_mode")?;
            let kind_str: String = row.try_get("event_kind")?;
            let detail_json: String = row.try_get("detail_json")?;
            out.push(EventRecord {
                seq_id: EventSeq::new(seq as u64),
                ts: parse_ts(&ts_str)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(&wf_str)?),
                task_id: t_str
                    .map(|s| parse_uuid(&s).map(TaskId::from_uuid))
                    .transpose()?,
                attempt_epoch: ep_i64.map(|e| AttemptEpoch::new(e as u64)),
                execution_mode: enum_from_wire(&mode_str)?,
                kind: enum_from_wire(&kind_str)?,
                detail_json,
            });
        }
        Ok(out)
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
             WHERE tenant_id = ?1
               AND seq_id > ?2
               AND (?3 IS NULL OR workflow_id = ?3)
               AND (?4 IS NULL OR task_id = ?4)
             ORDER BY seq_id ASC
             LIMIT ?5",
        )
        .bind(tenant_id.as_str())
        .bind(after_seq_id)
        .bind(workflow_id.map(|w| w.as_uuid().to_string()))
        .bind(task_id.map(|t| t.as_uuid().to_string()))
        .bind(i64::from(limit))
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq_id")?;
            let ts_str: String = row.try_get("ts")?;
            let wf_str: String = row.try_get("workflow_id")?;
            let t_str: Option<String> = row.try_get("task_id")?;
            let ep_i64: Option<i64> = row.try_get("attempt_epoch")?;
            let mode_str: String = row.try_get("execution_mode")?;
            let kind_str: String = row.try_get("event_kind")?;
            let detail_json: String = row.try_get("detail_json")?;
            out.push(EventRecord {
                seq_id: EventSeq::new(seq as u64),
                ts: parse_ts(&ts_str)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(&wf_str)?),
                task_id: t_str
                    .map(|s| parse_uuid(&s).map(TaskId::from_uuid))
                    .transpose()?,
                attempt_epoch: ep_i64.map(|e| AttemptEpoch::new(e as u64)),
                execution_mode: enum_from_wire(&mode_str)?,
                kind: enum_from_wire(&kind_str)?,
                detail_json,
            });
        }
        Ok(out)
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
             WHERE t.tenant_id = ?1 AND e.status = 'outcome_unknown'
             ORDER BY e.updated_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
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
        let now_str = fmt_ts(now)?;
        let auth_json = serde_json::to_string(&spec.auth_scheme)?;
        let headers_json = serde_json::to_string(&spec.default_headers)?;
        let quirks_json = serde_json::to_string(&spec.quirks)?;
        let protocol_str = enum_to_wire(&spec.protocol)?;

        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO providers
                (provider_id, tenant_id, display_name, protocol, base_url,
                 auth_scheme_json, default_headers_json, quirks_json,
                 default_rpm, default_tpm, enabled, builtin, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(provider_id) DO UPDATE SET
                tenant_id = excluded.tenant_id,
                display_name = excluded.display_name,
                protocol = excluded.protocol,
                base_url = excluded.base_url,
                auth_scheme_json = excluded.auth_scheme_json,
                default_headers_json = excluded.default_headers_json,
                quirks_json = excluded.quirks_json,
                default_rpm = excluded.default_rpm,
                default_tpm = excluded.default_tpm,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
        )
        .bind(&spec.provider_id)
        .bind(tenant_id.as_str())
        .bind(&spec.display_name)
        .bind(&protocol_str)
        .bind(&spec.base_url)
        .bind(&auth_json)
        .bind(&headers_json)
        .bind(&quirks_json)
        .bind(spec.default_rpm.map(i64::from))
        .bind(spec.default_tpm.map(i64::from))
        .bind(if spec.enabled { 1_i64 } else { 0_i64 })
        .bind(if spec.builtin { 1_i64 } else { 0_i64 })
        .bind(&now_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_provider(&spec.provider_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("provider '{}' missing", spec.provider_id)))
    }

    async fn get_provider(
        &self,
        provider_id: &str,
    ) -> Result<Option<crate::store::StoredProvider>, StateError> {
        let row = sqlx::query(
            "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                    auth_scheme_json, default_headers_json, quirks_json,
                    default_rpm, default_tpm, enabled, builtin, created_at, updated_at
             FROM providers WHERE provider_id = ?1",
        )
        .bind(provider_id)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_provider).transpose()
    }

    async fn list_providers(
        &self,
        tenant_id: Option<&orbit_core::TenantId>,
    ) -> Result<Vec<crate::store::StoredProvider>, StateError> {
        let rows = match tenant_id {
            Some(tid) => {
                sqlx::query(
                    "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                            auth_scheme_json, default_headers_json, quirks_json,
                            default_rpm, default_tpm, enabled, builtin, created_at, updated_at
                     FROM providers WHERE tenant_id = ?1 ORDER BY provider_id ASC",
                )
                .bind(tid.as_str())
                .fetch_all(&self.reader_pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                            auth_scheme_json, default_headers_json, quirks_json,
                            default_rpm, default_tpm, enabled, builtin, created_at, updated_at
                     FROM providers ORDER BY provider_id ASC",
                )
                .fetch_all(&self.reader_pool)
                .await?
            }
        };
        rows.iter().map(row_to_stored_provider).collect()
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
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query("DELETE FROM providers WHERE provider_id = ?1 AND builtin = 0")
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_workflow_progress(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::WorkflowProgressRecord>, StateError> {
        let task_rows = sqlx::query(
            "SELECT t.task_id, t.workflow_id, t.agent_id, t.status, t.attempt_epoch,
                    t.created_at, t.updated_at,
                    (SELECT c.step_key FROM checkpoints c WHERE c.task_id = t.task_id
                     ORDER BY c.created_at DESC LIMIT 1) AS latest_step
             FROM tasks t
             WHERE t.tenant_id = ?1
             ORDER BY t.updated_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid(&row.try_get::<String, _>("agent_id")?)?),
                state: enum_from_wire(&row.try_get::<String, _>("status")?)?,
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
            "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name,
                    u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd,
                    u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at
             FROM usage_records u
             INNER JOIN tasks t ON t.task_id = u.task_id
             WHERE t.tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i64, _>("replayed")? != 0,
                cache_hit: row.try_get::<i64, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i64, _>("fallback_used")? != 0,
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
            "SELECT task_id, workflow_id, agent_id, status, attempt_epoch,
                    created_at, updated_at
             FROM tasks WHERE tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid(&row.try_get::<String, _>("agent_id")?)?),
                state: enum_from_wire(&row.try_get::<String, _>("status")?)?,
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
            "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name,
                    u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd,
                    u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at
             FROM usage_records u
             INNER JOIN tasks t ON t.task_id = u.task_id
             WHERE t.tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i64, _>("replayed")? != 0,
                cache_hit: row.try_get::<i64, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i64, _>("fallback_used")? != 0,
                upstream_latency_ms: row.try_get::<i64, _>("upstream_latency_ms")?.max(0) as u64,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }

        let event_rows =
            sqlx::query("SELECT event_kind, ts, detail_json FROM events WHERE tenant_id = ?1")
                .bind(tenant_id.as_str())
                .fetch_all(&self.reader_pool)
                .await?;
        let mut events = Vec::with_capacity(event_rows.len());
        for row in &event_rows {
            events.push(crate::analytics::RawEventRow {
                kind: enum_from_wire(&row.try_get::<String, _>("event_kind")?)?,
                ts: parse_ts(&row.try_get::<String, _>("ts")?)?,
                detail_json: row.try_get("detail_json")?,
            });
        }

        let cache_row = sqlx::query(
            "SELECT COALESCE(SUM(saved_cost_nano_usd * hit_count), 0) AS saved_cost,
                    COALESCE(SUM((input_tokens + output_tokens) * hit_count), 0) AS saved_tokens
             FROM llm_response_cache",
        )
        .fetch_one(&self.reader_pool)
        .await?;
        let cache_saved_nano_usd = cache_row.try_get::<i64, _>("saved_cost")?.max(0) as u64;
        let cache_saved_tokens = cache_row.try_get::<i64, _>("saved_tokens")?.max(0) as u64;

        let ctx_row = sqlx::query(
            "SELECT COALESCE(SUM(cb.omitted_bytes), 0) AS omitted
             FROM context_bundles cb
             INNER JOIN tasks t ON t.task_id = cb.target_task_id
             WHERE t.tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_one(&self.reader_pool)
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

fn row_to_stored_provider(row: &SqliteRow) -> Result<crate::store::StoredProvider, StateError> {
    let protocol: orbit_core::ProviderProtocol =
        enum_from_wire(&row.try_get::<String, _>("protocol")?)?;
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
                .try_get::<Option<i64>, _>("default_rpm")?
                .and_then(|v| u32::try_from(v).ok()),
            default_tpm: row
                .try_get::<Option<i64>, _>("default_tpm")?
                .and_then(|v| u32::try_from(v).ok()),
            enabled: row.try_get::<i64, _>("enabled")? != 0,
            builtin: row.try_get::<i64, _>("builtin")? != 0,
        },
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_tenant(row: &SqliteRow) -> Result<orbit_core::TenantRecord, StateError> {
    Ok(orbit_core::TenantRecord {
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        display_name: row.try_get("display_name")?,
        status: enum_from_wire(&row.try_get::<String, _>("status")?)?,
        quota: serde_json::from_str(&row.try_get::<String, _>("quota_json")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_api_key(row: &SqliteRow) -> Result<crate::store::StoredApiKey, StateError> {
    let expires_str: Option<String> = row.try_get("expires_at")?;
    let revoked_str: Option<String> = row.try_get("revoked_at")?;
    Ok(crate::store::StoredApiKey {
        key_id: parse_uuid(row.try_get("key_id")?)?,
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        name: row.try_get("name")?,
        key_prefix: row.try_get("key_prefix")?,
        key_hash_sha256: row.try_get("key_hash_sha256")?,
        roles: serde_json::from_str(&row.try_get::<String, _>("roles_json")?)?,
        expires_at: expires_str.as_deref().map(parse_ts).transpose()?,
        revoked_at: revoked_str.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_stored_verification(row: &SqliteRow) -> Result<StoredVerification, StateError> {
    let plan_str: Option<String> = row.try_get("plan_id")?;
    let task_str: Option<String> = row.try_get("task_id")?;
    Ok(StoredVerification {
        verification_id: VerificationId::from_uuid(parse_uuid(row.try_get("verification_id")?)?),
        workflow_id: WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?),
        plan_id: plan_str
            .as_deref()
            .map(parse_uuid)
            .transpose()?
            .map(PlanId::from_uuid),
        task_id: task_str
            .as_deref()
            .map(parse_uuid)
            .transpose()?
            .map(TaskId::from_uuid),
        verdict: enum_from_wire(&row.try_get::<String, _>("verdict")?)?,
        policy: serde_json::from_str(&row.try_get::<String, _>("policy_json")?)?,
        outcomes: serde_json::from_str(&row.try_get::<String, _>("outcomes_json")?)?,
        remediation_count: row.try_get::<i64, _>("remediation_count")? as u32,
        verifier_model_id: row.try_get("verifier_model_id")?,
        detail: row.try_get("detail")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_stored_plan(row: &SqliteRow) -> Result<StoredExecutionPlan, StateError> {
    let plan: ExecutionPlan = serde_json::from_str(&row.try_get::<String, _>("plan_json")?)?;
    let planner_config: PlannerConfig =
        serde_json::from_str(&row.try_get::<String, _>("planner_config_json")?)?;
    let capability_ceiling =
        serde_json::from_str(&row.try_get::<String, _>("capability_ceiling_json")?)?;
    let updated_at = parse_ts(&row.try_get::<String, _>("updated_at")?)?;
    Ok(StoredExecutionPlan {
        plan,
        planner_config,
        capability_ceiling,
        updated_at,
    })
}

fn row_to_stored_model(row: &SqliteRow) -> Result<StoredModel, StateError> {
    let caps: Vec<ModelCapability> =
        serde_json::from_str(&row.try_get::<String, _>("capabilities_json")?)?;
    let cost_tier: ModelCostTier = enum_from_wire(&row.try_get::<String, _>("cost_tier")?)?;
    let health: ModelHealthStatus = enum_from_wire(&row.try_get::<String, _>("health")?)?;
    Ok(StoredModel {
        spec: ModelSpec {
            model_id: row.try_get("model_id")?,
            provider: row.try_get("provider")?,
            display_name: row.try_get("display_name")?,
            capabilities: caps,
            context_window_tokens: row.try_get::<i64, _>("context_window_tokens")?.max(0) as u32,
            cost_tier,
            input_nano_usd_per_token: row.try_get::<i64, _>("input_nano_usd_per_token")?.max(0)
                as u64,
            output_nano_usd_per_token: row.try_get::<i64, _>("output_nano_usd_per_token")?.max(0)
                as u64,
            expected_latency_ms: row.try_get::<i64, _>("expected_latency_ms")?.max(0) as u32,
            health,
            enabled: row.try_get::<i64, _>("enabled")? != 0,
            upstream_model_id: row
                .try_get::<Option<String>, _>("upstream_model_id")
                .ok()
                .flatten(),
        },
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

impl SqliteStore {
    async fn peek_state_policy(
        &self,
        scope: StateScope,
        scope_id: &str,
        key: &str,
    ) -> Result<Option<ConflictPolicy>, StateError> {
        let row_opt = sqlx::query(
            "SELECT conflict_policy FROM shared_state
             WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
        )
        .bind(scope.as_str())
        .bind(scope_id)
        .bind(key)
        .fetch_optional(&self.reader_pool)
        .await?;
        row_opt
            .map(|r| enum_from_wire(&r.try_get::<String, _>("conflict_policy")?))
            .transpose()
    }
}

struct ResolvedCaller {
    task: Option<StoredTask>,
    grants: CapabilitySet,
    principals: Vec<String>,
}

async fn resolve_caller_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    caller: &StateCallerContext,
    now: OffsetDateTime,
) -> Result<ResolvedCaller, StateError> {
    let mut principals = caller.principals.clone();
    let Some(tid) = caller.task_id else {
        return Ok(ResolvedCaller {
            task: None,
            grants: CapabilitySet::new(),
            principals,
        });
    };

    let row = sqlx::query(
        "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                priority, idempotency_key, request_digest, input_json, output_json,
                budget_limits_json, budget_usage_json, created_at, updated_at,
                execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
         FROM tasks WHERE task_id = ?1",
    )
    .bind(tid.as_uuid().to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;

    let task = row_to_stored_task(&row)?;
    if let Some(presented) = caller.attempt_epoch {
        if let Err(err) = task.record.verify_epoch(presented) {
            append_event(
                tx,
                NewEvent {
                    ts: now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(tid),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: task.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": task.record.attempt_epoch,
                        "presented_epoch": presented,
                    }),
                },
            )
            .await?;
            return Err(err.into());
        }
    }

    let grant_rows = sqlx::query(
        "SELECT grant_id, capability_json, expires_at, revoked_at
         FROM capability_grants WHERE task_id = ?1",
    )
    .bind(tid.as_uuid().to_string())
    .fetch_all(&mut **tx)
    .await?;

    let mut grants = CapabilitySet::new();
    for gr in grant_rows {
        let gid = GrantId::from_uuid(parse_uuid(gr.try_get("grant_id")?)?);
        let cap: Capability = serde_json::from_str(&gr.try_get::<String, _>("capability_json")?)?;
        let expires_at = parse_ts(&gr.try_get::<String, _>("expires_at")?)?;
        let revoked_at: Option<String> = gr.try_get("revoked_at")?;
        grants.insert(CapabilityGrant {
            id: gid,
            capability: cap,
            expires_at,
            revoked: revoked_at.is_some(),
        })?;
    }

    principals.push(tid.to_string());
    principals.push(task.record.agent_id.to_string());
    Ok(ResolvedCaller {
        task: Some(task),
        grants,
        principals,
    })
}

fn authorize_cap_in_tx(
    auth: &ResolvedCaller,
    cap: &Capability,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    if auth.task.is_none() {
        return Ok(());
    }
    match auth.grants.authorize(cap, now) {
        AuthorizationDecision::Allowed { .. } => Ok(()),
        AuthorizationDecision::Denied { code, reason } => Err(map_cap_denial(&code, reason).into()),
    }
}

fn map_cap_denial(code: &str, reason: String) -> CoreError {
    match code {
        "CAPABILITY_REVOKED" => CoreError::CapabilityRevoked {
            grant_id: GrantId::from_uuid(Uuid::nil()),
        },
        "CAPABILITY_EXPIRED" => CoreError::CapabilityExpired {
            grant_id: GrantId::from_uuid(Uuid::nil()),
        },
        _ => CoreError::CapabilityDenied { reason },
    }
}

fn parse_state_lease_capability(
    resource_key: &str,
) -> Result<Option<(String, Capability, Capability)>, StateError> {
    let Some(rest) = resource_key.strip_prefix("state:") else {
        return Ok(None);
    };
    let mut parts = rest.splitn(3, ':');
    let (Some(scope_raw), Some(scope_id), Some(key)) = (parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    let scope = StateScope::parse(scope_raw)?;
    Ok(Some(validate_state_key_and_namespace(
        scope, scope_id, key,
    )?))
}

struct StatePutSpec<'a> {
    scope: StateScope,
    scope_id: &'a str,
    key: &'a str,
    value: &'a serde_json::Value,
    expected_version: u64,
    conflict_policy: Option<ConflictPolicy>,
    acl: Option<&'a StateAcl>,
    base_value: Option<&'a serde_json::Value>,
    ttl_seconds: Option<u64>,
    queue_contended: bool,
}

struct ConflictAuditRow {
    workflow_id: WorkflowId,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    execution_mode: ExecutionMode,
    scope: StateScope,
    scope_id: String,
    key: String,
    policy: ConflictPolicy,
    expected_version: u64,
    current_version: u64,
    resolution_status: String,
    detail: serde_json::Value,
}

enum StateWriteTxOutcome {
    Applied(Box<StoredStateEntry>),
    Conflict {
        err: StateError,
        conflict_row: Option<Box<ConflictAuditRow>>,
        escalate: bool,
    },
}

enum StateDeleteTxOutcome {
    Deleted,
    Conflict {
        err: StateError,
        conflict_row: Option<Box<ConflictAuditRow>>,
    },
}

async fn persist_conflict_and_event_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    row: Box<ConflictAuditRow>,
    escalate: bool,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    let cid = Uuid::new_v4();
    let policy_str = enum_to_wire(&row.policy)?;
    let detail_str = serde_json::to_string(&row.detail)?;
    let now_str = fmt_ts(now)?;

    sqlx::query(
        "INSERT INTO state_conflicts
            (conflict_id, workflow_id, task_id, attempt_epoch, scope_kind, scope_id, state_key,
             policy, expected_version, current_version, resolution_status, detail_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )
    .bind(cid.to_string())
    .bind(row.workflow_id.as_uuid().to_string())
    .bind(row.task_id.as_uuid().to_string())
    .bind(row.attempt_epoch.as_u64() as i64)
    .bind(row.scope.as_str())
    .bind(&row.scope_id)
    .bind(&row.key)
    .bind(&policy_str)
    .bind(row.expected_version as i64)
    .bind(row.current_version as i64)
    .bind(&row.resolution_status)
    .bind(&detail_str)
    .bind(&now_str)
    .execute(&mut **tx)
    .await?;

    append_event(
        tx,
        NewEvent {
            ts: now,
            workflow_id: row.workflow_id,
            task_id: Some(row.task_id),
            attempt_epoch: Some(row.attempt_epoch),
            execution_mode: row.execution_mode,
            kind: EventKind::StateConflictDetected,
            detail: serde_json::json!({
                "conflict_id": cid,
                "scope": row.scope,
                "scope_id": row.scope_id,
                "key": row.key,
                "policy": row.policy,
                "expected_version": row.expected_version,
                "current_version": row.current_version,
                "resolution_status": row.resolution_status,
            }),
        },
    )
    .await?;

    if escalate {
        append_event(
            tx,
            NewEvent {
                ts: now,
                workflow_id: row.workflow_id,
                task_id: Some(row.task_id),
                attempt_epoch: Some(row.attempt_epoch),
                execution_mode: row.execution_mode,
                kind: EventKind::StateConflictEscalated,
                detail: serde_json::json!({
                    "conflict_id": cid,
                    "scope": row.scope,
                    "scope_id": row.scope_id,
                    "key": row.key,
                    "expected_version": row.expected_version,
                    "current_version": row.current_version,
                }),
            },
        )
        .await?;

        let _ = transition_task_in_tx(
            tx,
            row.task_id,
            TaskTransitionTrigger::Paused {
                reason: format!(
                    "state conflict escalated on '{}.{}.{}' (expected v{}, current v{})",
                    row.scope.as_str(),
                    row.scope_id,
                    row.key,
                    row.expected_version,
                    row.current_version
                ),
            },
            Some(row.attempt_epoch),
            now,
        )
        .await?;
    }

    Ok(())
}

async fn apply_state_put_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    artifacts: &LocalArtifactStore,
    spec: StatePutSpec<'_>,
    auth: &ResolvedCaller,
    now: OffsetDateTime,
) -> Result<StateWriteTxOutcome, StateError> {
    let (_ns, _read_cap, write_cap) =
        validate_state_key_and_namespace(spec.scope, spec.scope_id, spec.key)?;

    if let Some(task) = &auth.task {
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may mutate shared state".into(),
            }
            .into());
        }
        authorize_cap_in_tx(auth, &write_cap, now)?;
    }

    let existing_row = sqlx::query(
        "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at
         FROM shared_state
         WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
    )
    .bind(spec.scope.as_str())
    .bind(spec.scope_id)
    .bind(spec.key)
    .fetch_optional(&mut **tx)
    .await?;

    let mut active_existing: Option<StoredStateEntry> = match existing_row {
        Some(r) => Some(row_to_stored_state(&r, artifacts)?),
        None => None,
    };
    if let Some(ref e) = active_existing {
        if let Some(exp) = e.expires_at {
            if exp <= now {
                active_existing = None;
            }
        }
    }

    let principal_refs: Vec<&str> = auth.principals.iter().map(String::as_str).collect();
    if let Some(ref existing) = active_existing {
        authorize_state_write_any(&existing.acl, &principal_refs)?;
    }

    let effective_policy = match (&active_existing, spec.conflict_policy) {
        (Some(existing), _) if existing.conflict_policy == ConflictPolicy::ExclusiveLock => {
            ConflictPolicy::ExclusiveLock
        }
        (_, Some(explicit)) => explicit,
        (Some(existing), None) => existing.conflict_policy,
        (None, None) => ConflictPolicy::RejectStale,
    };

    let caller_has_active_lease = if effective_policy == ConflictPolicy::ExclusiveLock {
        if let Some(task) = &auth.task {
            let rk = exclusive_state_lease_key(spec.scope, spec.scope_id, spec.key);
            let lease_opt = fetch_lease_in_tx(tx, &rk).await?;
            lease_opt
                .map(|l| {
                    l.holder_task_id == task.record.id
                        && l.attempt_epoch == task.record.attempt_epoch
                        && l.expires_at > now
                })
                .unwrap_or(false)
        } else {
            false
        }
    } else {
        false
    };

    let current_version = active_existing.as_ref().map_or(0, |e| e.version);
    let current_value = active_existing.as_ref().map(|e| &e.value);

    let decision = evaluate_state_write(StateWriteEvaluationInput {
        scope: spec.scope,
        scope_id: spec.scope_id,
        key: spec.key,
        policy: effective_policy,
        expected_version: spec.expected_version,
        current_version,
        current_value,
        incoming_value: spec.value,
        base_value: spec.base_value,
        caller_has_active_lease,
    });

    match decision {
        StateConflictDecision::Apply {
            new_version,
            merged_value,
        } => {
            let acl = match (&active_existing, spec.acl) {
                (_, Some(explicit)) => explicit.clone(),
                (Some(existing), None) => existing.acl.clone(),
                (None, None) => {
                    let owner = auth
                        .principals
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "system".to_string());
                    StateAcl::default_for_scope(spec.scope, owner)
                }
            };

            let caller_taint = auth
                .task
                .as_ref()
                .map(|t| t.taint_state.clone())
                .unwrap_or_default();
            let entry_taint = active_existing.as_ref().map_or_else(
                || caller_taint.clone(),
                |e| e.taint_state.merge_from(&caller_taint),
            );

            let (payload_ref, offloaded) = encode_state_payload(&merged_value, artifacts)?;
            let expires_at = spec
                .ttl_seconds
                .map(|s| now + TimeDuration::seconds(s as i64));

            let acl_json = serde_json::to_string(&acl)?;
            let policy_str = enum_to_wire(&effective_policy)?;
            let payload_ref_json = serde_json::to_string(&payload_ref)?;
            let taint_json = serde_json::to_string(&entry_taint)?;
            let exp_str = expires_at.map(fmt_ts).transpose()?;
            let task_id_opt = auth.task.as_ref().map(|t| t.record.id);
            let task_id_str = task_id_opt.map(|id| id.as_uuid().to_string());
            let updated_str = fmt_ts(now)?;

            sqlx::query(
                "INSERT INTO shared_state
                    (scope_kind, scope_id, state_key, version, owner_principal, acl_json,
                     conflict_policy, payload_ref_json, taint_state_json, expires_at,
                     updated_by_task_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(scope_kind, scope_id, state_key) DO UPDATE SET
                    version = excluded.version,
                    owner_principal = excluded.owner_principal,
                    acl_json = excluded.acl_json,
                    conflict_policy = excluded.conflict_policy,
                    payload_ref_json = excluded.payload_ref_json,
                    taint_state_json = excluded.taint_state_json,
                    expires_at = excluded.expires_at,
                    updated_by_task_id = excluded.updated_by_task_id,
                    updated_at = excluded.updated_at",
            )
            .bind(spec.scope.as_str())
            .bind(spec.scope_id)
            .bind(spec.key)
            .bind(new_version as i64)
            .bind(&acl.owner)
            .bind(&acl_json)
            .bind(&policy_str)
            .bind(&payload_ref_json)
            .bind(&taint_json)
            .bind(&exp_str)
            .bind(&task_id_str)
            .bind(&updated_str)
            .execute(&mut **tx)
            .await?;

            if let Some(task) = &auth.task {
                if spec.queue_contended
                    || (effective_policy == ConflictPolicy::SerializeQueue
                        && spec.expected_version < current_version)
                {
                    append_event(
                        tx,
                        NewEvent {
                            ts: now,
                            workflow_id: task.record.workflow_id,
                            task_id: Some(task.record.id),
                            attempt_epoch: Some(task.record.attempt_epoch),
                            execution_mode: task.execution_mode,
                            kind: EventKind::StateConflictDetected,
                            detail: serde_json::json!({
                                "scope": spec.scope,
                                "scope_id": spec.scope_id,
                                "key": spec.key,
                                "policy": effective_policy,
                                "expected_version": spec.expected_version,
                                "current_version": current_version,
                                "resolution_status": "serialized_queue",
                            }),
                        },
                    )
                    .await?;
                }

                append_event(
                    tx,
                    NewEvent {
                        ts: now,
                        workflow_id: task.record.workflow_id,
                        task_id: Some(task.record.id),
                        attempt_epoch: Some(task.record.attempt_epoch),
                        execution_mode: task.execution_mode,
                        kind: EventKind::StateWritten,
                        detail: serde_json::json!({
                            "scope": spec.scope,
                            "scope_id": spec.scope_id,
                            "key": spec.key,
                            "version": new_version,
                            "policy": effective_policy,
                            "offloaded": offloaded,
                        }),
                    },
                )
                .await?;
            }

            Ok(StateWriteTxOutcome::Applied(Box::new(StoredStateEntry {
                scope: spec.scope,
                scope_id: spec.scope_id.to_string(),
                key: spec.key.to_string(),
                version: new_version,
                value: merged_value,
                acl,
                conflict_policy: effective_policy,
                taint_state: entry_taint,
                offloaded,
                payload_ref: if offloaded { Some(payload_ref) } else { None },
                expires_at,
                updated_by_task_id: task_id_opt,
                updated_at: now,
            })))
        }
        StateConflictDecision::RejectStale {
            expected_version,
            current_version,
        } => {
            let conflict_row = auth.task.as_ref().map(|t| ConflictAuditRow {
                workflow_id: t.record.workflow_id,
                task_id: t.record.id,
                attempt_epoch: t.record.attempt_epoch,
                execution_mode: t.execution_mode,
                scope: spec.scope,
                scope_id: spec.scope_id.to_string(),
                key: spec.key.to_string(),
                policy: effective_policy,
                expected_version,
                current_version,
                resolution_status: "rejected_stale".to_string(),
                detail: serde_json::json!({
                    "expected_version": expected_version,
                    "current_version": current_version,
                }),
            });
            Ok(StateWriteTxOutcome::Conflict {
                err: CoreError::StateConflict {
                    expected_version,
                    current_version,
                    reason: "optimistic CAS version mismatch or non-mergeable field collision"
                        .to_string(),
                }
                .into(),
                conflict_row: conflict_row.map(Box::new),
                escalate: false,
            })
        }
        StateConflictDecision::RequireLease { resource_key } => {
            let conflict_row = auth.task.as_ref().map(|t| ConflictAuditRow {
                workflow_id: t.record.workflow_id,
                task_id: t.record.id,
                attempt_epoch: t.record.attempt_epoch,
                execution_mode: t.execution_mode,
                scope: spec.scope,
                scope_id: spec.scope_id.to_string(),
                key: spec.key.to_string(),
                policy: effective_policy,
                expected_version: spec.expected_version,
                current_version,
                resolution_status: "lease_required".to_string(),
                detail: serde_json::json!({ "resource_key": resource_key }),
            });
            Ok(StateWriteTxOutcome::Conflict {
                err: CoreError::LeaseRequired { resource_key }.into(),
                conflict_row: conflict_row.map(Box::new),
                escalate: false,
            })
        }
        StateConflictDecision::Escalate {
            expected_version,
            current_version,
            reason,
        } => {
            let conflict_row = auth.task.as_ref().map(|t| ConflictAuditRow {
                workflow_id: t.record.workflow_id,
                task_id: t.record.id,
                attempt_epoch: t.record.attempt_epoch,
                execution_mode: t.execution_mode,
                scope: spec.scope,
                scope_id: spec.scope_id.to_string(),
                key: spec.key.to_string(),
                policy: effective_policy,
                expected_version,
                current_version,
                resolution_status: "escalated".to_string(),
                detail: serde_json::json!({ "reason": reason }),
            });
            Ok(StateWriteTxOutcome::Conflict {
                err: CoreError::StateConflict {
                    expected_version,
                    current_version,
                    reason,
                }
                .into(),
                conflict_row: conflict_row.map(Box::new),
                escalate: true,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_state_delete_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    artifacts: &LocalArtifactStore,
    scope: StateScope,
    scope_id: &str,
    key: &str,
    expected_version: Option<u64>,
    auth: &ResolvedCaller,
    now: OffsetDateTime,
) -> Result<StateDeleteTxOutcome, StateError> {
    let (_ns, _read_cap, write_cap) = validate_state_key_and_namespace(scope, scope_id, key)?;
    if let Some(task) = &auth.task {
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may delete shared state".into(),
            }
            .into());
        }
        authorize_cap_in_tx(auth, &write_cap, now)?;
    }

    let existing_row = sqlx::query(
        "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at
         FROM shared_state
         WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
    )
    .bind(scope.as_str())
    .bind(scope_id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| CoreError::StateNotFound {
        scope: format!("{}.{scope_id}", scope.as_str()),
        key: key.to_string(),
    })?;

    let existing = row_to_stored_state(&existing_row, artifacts)?;
    if let Some(exp) = existing.expires_at {
        if exp <= now {
            return Err(CoreError::StateNotFound {
                scope: format!("{}.{scope_id}", scope.as_str()),
                key: key.to_string(),
            }
            .into());
        }
    }

    let principal_refs: Vec<&str> = auth.principals.iter().map(String::as_str).collect();
    authorize_state_write_any(&existing.acl, &principal_refs)?;

    if existing.conflict_policy == ConflictPolicy::ExclusiveLock {
        let rk = exclusive_state_lease_key(scope, scope_id, key);
        let holds = if let Some(task) = &auth.task {
            fetch_lease_in_tx(tx, &rk)
                .await?
                .map(|l| {
                    l.holder_task_id == task.record.id
                        && l.attempt_epoch == task.record.attempt_epoch
                        && l.expires_at > now
                })
                .unwrap_or(false)
        } else {
            false
        };
        if !holds {
            return Ok(StateDeleteTxOutcome::Conflict {
                err: CoreError::LeaseRequired { resource_key: rk }.into(),
                conflict_row: None,
            });
        }
    }

    if let Some(exp_v) = expected_version {
        if exp_v != existing.version {
            let conflict_row = auth.task.as_ref().map(|t| ConflictAuditRow {
                workflow_id: t.record.workflow_id,
                task_id: t.record.id,
                attempt_epoch: t.record.attempt_epoch,
                execution_mode: t.execution_mode,
                scope,
                scope_id: scope_id.to_string(),
                key: key.to_string(),
                policy: existing.conflict_policy,
                expected_version: exp_v,
                current_version: existing.version,
                resolution_status: "rejected_stale".to_string(),
                detail: serde_json::json!({ "op": "delete" }),
            });
            return Ok(StateDeleteTxOutcome::Conflict {
                err: CoreError::StateConflict {
                    expected_version: exp_v,
                    current_version: existing.version,
                    reason: "delete expected_version mismatch".into(),
                }
                .into(),
                conflict_row: conflict_row.map(Box::new),
            });
        }
    }

    sqlx::query(
        "DELETE FROM shared_state WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
    )
    .bind(scope.as_str())
    .bind(scope_id)
    .bind(key)
    .execute(&mut **tx)
    .await?;

    if let Some(task) = &auth.task {
        append_event(
            tx,
            NewEvent {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task.record.id),
                attempt_epoch: Some(task.record.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::StateDeleted,
                detail: serde_json::json!({
                    "scope": scope,
                    "scope_id": scope_id,
                    "key": key,
                    "deleted_version": existing.version,
                }),
            },
        )
        .await?;
    }

    Ok(StateDeleteTxOutcome::Deleted)
}

fn encode_state_payload(
    value: &serde_json::Value,
    artifacts: &LocalArtifactStore,
) -> Result<(PayloadRef, bool), StateError> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > BLACKBOARD_INLINE_MAX_BYTES {
        let (digest, byte_len) = artifacts.put_bytes(&bytes)?;
        Ok((
            PayloadRef::Blob {
                digest,
                media_type: "application/json".to_string(),
                byte_len,
            },
            true,
        ))
    } else {
        let body = String::from_utf8(bytes).map_err(|e| {
            StateError::Serialization(serde_json::Error::io(std::io::Error::other(e)))
        })?;
        Ok((
            PayloadRef::Inline {
                media_type: "application/json".to_string(),
                body,
            },
            false,
        ))
    }
}

fn row_to_stored_state(
    row: &SqliteRow,
    artifacts: &LocalArtifactStore,
) -> Result<StoredStateEntry, StateError> {
    let scope = StateScope::parse(&row.try_get::<String, _>("scope_kind")?)?;
    let ver_i64: i64 = row.try_get("version")?;
    let acl: StateAcl = serde_json::from_str(&row.try_get::<String, _>("acl_json")?)?;
    let conflict_policy: ConflictPolicy =
        enum_from_wire(&row.try_get::<String, _>("conflict_policy")?)?;
    let payload_ref: PayloadRef =
        serde_json::from_str(&row.try_get::<String, _>("payload_ref_json")?)?;
    let taint_state: TaintState =
        serde_json::from_str(&row.try_get::<String, _>("taint_state_json")?)?;
    let exp_str: Option<String> = row.try_get("expires_at")?;
    let updated_by_str: Option<String> = row.try_get("updated_by_task_id")?;
    let updated_str: String = row.try_get("updated_at")?;

    let (value, offloaded, payload_ref_opt) = match &payload_ref {
        PayloadRef::Inline { body, .. } => (serde_json::from_str(body)?, false, None),
        PayloadRef::Blob { digest, .. } => {
            let bytes = artifacts.get_bytes(digest)?;
            (serde_json::from_slice(&bytes)?, true, Some(payload_ref))
        }
    };

    Ok(StoredStateEntry {
        scope,
        scope_id: row.try_get("scope_id")?,
        key: row.try_get("state_key")?,
        version: ver_i64 as u64,
        value,
        acl,
        conflict_policy,
        taint_state,
        offloaded,
        payload_ref: payload_ref_opt,
        expires_at: exp_str.as_deref().map(parse_ts).transpose()?,
        updated_by_task_id: updated_by_str
            .as_deref()
            .map(|s| parse_uuid(s).map(TaskId::from_uuid))
            .transpose()?,
        updated_at: parse_ts(&updated_str)?,
    })
}

async fn fetch_lease_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    resource_key: &str,
) -> Result<Option<StoredLease>, StateError> {
    let row_opt = sqlx::query(
        "SELECT resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token,
                acquired_at, expires_at
         FROM leases WHERE resource_key = ?1",
    )
    .bind(resource_key)
    .fetch_optional(&mut **tx)
    .await?;
    row_opt.as_ref().map(row_to_stored_lease).transpose()
}

fn row_to_stored_lease(row: &SqliteRow) -> Result<StoredLease, StateError> {
    Ok(StoredLease {
        resource_key: row.try_get("resource_key")?,
        workflow_id: WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?),
        holder_task_id: TaskId::from_uuid(parse_uuid(row.try_get("holder_task_id")?)?),
        attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
        fencing_token: row.try_get::<i64, _>("fencing_token")? as u64,
        acquired_at: parse_ts(&row.try_get::<String, _>("acquired_at")?)?,
        expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
    })
}

fn stored_to_core_lease(l: &StoredLease) -> LeaseRecord {
    LeaseRecord {
        resource_key: l.resource_key.clone(),
        workflow_id: l.workflow_id,
        holder_task_id: l.holder_task_id,
        attempt_epoch: l.attempt_epoch,
        fencing_token: l.fencing_token,
        acquired_at: l.acquired_at,
        expires_at: l.expires_at,
    }
}

fn bfs_descendants(
    root: TaskId,
    adj: &HashMap<TaskId, Vec<TaskId>>,
    states: &HashMap<TaskId, TaskState>,
) -> Vec<TaskId> {
    let mut visited = HashSet::new();
    let mut q = VecDeque::new();
    visited.insert(root);
    q.push_back(root);
    let mut out = Vec::new();
    while let Some(cur) = q.pop_front() {
        if cur != root {
            if let Some(st) = states.get(&cur) {
                if !st.is_terminal() {
                    out.push(cur);
                }
            }
        }
        if let Some(children) = adj.get(&cur) {
            for &ch in children {
                if visited.insert(ch) {
                    q.push_back(ch);
                }
            }
        }
    }
    out
}

async fn cancel_non_terminal_list_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_ids: &[TaskId],
    states: &HashMap<TaskId, TaskState>,
    reason: &str,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    for &tid in task_ids {
        let Some(&st) = states.get(&tid) else {
            continue;
        };
        if st.is_terminal() {
            continue;
        }
        let trigger = if st == TaskState::Recovering || st == TaskState::Created {
            TaskTransitionTrigger::Failed {
                reason: reason.to_string(),
            }
        } else {
            TaskTransitionTrigger::Cancelled {
                reason: reason.to_string(),
            }
        };
        let _ = transition_task_in_tx(tx, tid, trigger, None, now).await?;
    }
    Ok(())
}

async fn enforce_mailbox_rate_limit_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    workflow_id: WorkflowId,
    mailbox: &str,
    max_messages: usize,
    window_secs: i64,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    if max_messages == 0 || window_secs <= 0 {
        return Ok(());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT created_at FROM mailbox_messages
         WHERE workflow_id = ?1 AND recipient_mailbox = ?2
         ORDER BY created_at DESC LIMIT ?3",
    )
    .bind(workflow_id.as_uuid().to_string())
    .bind(mailbox)
    .bind((max_messages + 16) as i64)
    .fetch_all(&mut **tx)
    .await?;

    let mut timestamps = Vec::with_capacity(rows.len());
    for s in rows {
        timestamps.push(parse_ts(&s)?);
    }
    check_mailbox_rate_limit(mailbox, &timestamps, max_messages, window_secs, now)?;
    Ok(())
}

async fn reap_expired_messages_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    now: OffsetDateTime,
) -> Result<usize, StateError> {
    let rows = sqlx::query(
        "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, expires_at
         FROM mailbox_messages
         WHERE status IN ('pending', 'delivered') AND expires_at IS NOT NULL",
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut reaped = 0usize;
    for r in rows {
        let exp_str: String = r.try_get("expires_at")?;
        let exp = parse_ts(&exp_str)?;
        if exp <= now {
            let mid_str: String = r.try_get("message_id")?;
            let mid = MessageId::from_uuid(parse_uuid(&mid_str)?);
            let wf_id = WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?);
            let sender_id = TaskId::from_uuid(parse_uuid(r.try_get("sender_task_id")?)?);
            let mailbox: String = r.try_get("recipient_mailbox")?;

            sqlx::query(
                "UPDATE mailbox_messages
                 SET status = 'expired', dlq_reason = 'ttl_expired'
                 WHERE message_id = ?1",
            )
            .bind(&mid_str)
            .execute(&mut **tx)
            .await?;

            append_event(
                tx,
                NewEvent {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(sender_id),
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::MessageDeadLettered,
                    detail: serde_json::json!({
                        "message_id": mid,
                        "mailbox_id": mailbox,
                        "dlq_reason": "ttl_expired",
                    }),
                },
            )
            .await?;
            reaped += 1;
        }
    }
    Ok(reaped)
}

fn row_to_stored_mailbox_message(
    row: &SqliteRow,
    artifacts: &LocalArtifactStore,
) -> Result<StoredMailboxMessage, StateError> {
    let payload_ref: PayloadRef =
        serde_json::from_str(&row.try_get::<String, _>("payload_ref_json")?)?;
    let (payload, offloaded) = match &payload_ref {
        PayloadRef::Inline { body, .. } => (serde_json::from_str(body)?, false),
        PayloadRef::Blob { digest, .. } => {
            let bytes = artifacts.get_bytes(digest)?;
            (serde_json::from_slice(&bytes)?, true)
        }
    };
    let taint_state: TaintState =
        serde_json::from_str(&row.try_get::<String, _>("taint_state_json")?)?;
    let exp_str: Option<String> = row.try_get("expires_at")?;
    let ack_str: Option<String> = row.try_get("acked_at")?;

    Ok(StoredMailboxMessage {
        message_id: MessageId::from_uuid(parse_uuid(row.try_get("message_id")?)?),
        workflow_id: WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?),
        sender_task_id: TaskId::from_uuid(parse_uuid(row.try_get("sender_task_id")?)?),
        recipient_mailbox: row.try_get("recipient_mailbox")?,
        topic: row.try_get("topic")?,
        message_type: row.try_get("message_type")?,
        schema_version: row.try_get::<i64, _>("schema_version")? as u32,
        payload,
        taint_state,
        offloaded,
        delivery_attempts: row.try_get::<i64, _>("delivery_attempts")? as u32,
        max_deliveries: row.try_get::<i64, _>("max_deliveries")? as u32,
        status: enum_from_wire(&row.try_get::<String, _>("status")?)?,
        dlq_reason: row.try_get("dlq_reason")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        expires_at: exp_str.as_deref().map(parse_ts).transpose()?,
        acked_at: ack_str.as_deref().map(parse_ts).transpose()?,
    })
}

fn stored_to_envelope(m: &StoredMailboxMessage) -> MessageEnvelope {
    MessageEnvelope {
        message_id: m.message_id,
        workflow_id: m.workflow_id,
        sender_task_id: m.sender_task_id,
        recipient_mailbox: m.recipient_mailbox.clone(),
        topic: m.topic.clone(),
        message_type: m.message_type.clone(),
        schema_version: m.schema_version,
        payload_schema_json: None,
        idempotency_key: None,
        taint_state: m.taint_state.clone(),
        delivery_attempts: m.delivery_attempts,
        max_deliveries: m.max_deliveries,
        status: m.status,
        dlq_reason: m.dlq_reason.clone(),
        created_at: m.created_at,
        expires_at: m.expires_at,
    }
}
