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
    pub acquire_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    pub busy_timeout: Duration,
    pub enforce_min_sqlite_version: bool,
    pub min_sqlite_version: (u32, u32, u32),
    pub synchronous_mode: SqliteSynchronousMode,
    pub mailbox_rate_limit_max: usize,
    pub mailbox_rate_limit_window_secs: i64,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        let reader_max_connections = std::env::var("ORBIT_SQLITE_READER_MAX_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v: &u32| v > 0)
            .map(|v| v.min(32))
            .unwrap_or(6);
        let rl_max = std::env::var("ORBIT_MAILBOX_RATE_MAX")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50);
        let rl_win = std::env::var("ORBIT_MAILBOX_RATE_WINDOW_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        Self {
            reader_max_connections,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 300,
            max_lifetime_secs: 1800,
            busy_timeout: Duration::from_millis(5000),
            enforce_min_sqlite_version: true,
            min_sqlite_version: MIN_SQLITE_VERSION,
            synchronous_mode: SqliteSynchronousMode::Full,
            mailbox_rate_limit_max: rl_max,
            mailbox_rate_limit_window_secs: rl_win,
        }
    }
}

impl SqliteConfig {
    /// Validates bounded SQLite reader/writer pool settings, rejecting zero limits cleanly.
    pub fn validate(&self) -> Result<(), StateError> {
        if self.reader_max_connections == 0 {
            return Err(StateError::InvalidState(
                "SqliteConfig.reader_max_connections must be > 0".to_string(),
            ));
        }
        if self.acquire_timeout_secs == 0
            || self.idle_timeout_secs == 0
            || self.max_lifetime_secs == 0
        {
            return Err(StateError::InvalidState(
                "SqliteConfig pool timeouts/max_lifetime_secs must be > 0".to_string(),
            ));
        }
        Ok(())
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
    pub(super) writer_pool: SqlitePool,
    pub(super) reader_pool: SqlitePool,
    synchronous_mode: SqliteSynchronousMode,
    default_artifacts: LocalArtifactStore,
    state_queue_locks: Arc<tokio::sync::Mutex<HashMap<QueueLockKey, Arc<tokio::sync::Mutex<()>>>>>,
    health_cache: Arc<std::sync::Mutex<Option<(std::time::Instant, StorageHealth)>>>,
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
        config.validate()?;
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
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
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
            .max_connections(config.reader_max_connections.min(32))
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
            .idle_timeout(Duration::from_secs(config.idle_timeout_secs))
            .max_lifetime(Duration::from_secs(config.max_lifetime_secs))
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
            health_cache: Arc::new(std::sync::Mutex::new(None)),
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
    pub(super) async fn queue_lock_for(&self, key: QueueLockKey) -> Arc<tokio::sync::Mutex<()>> {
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

    /// Checks live `reader_pool` + `writer_pool` connectivity (`SELECT 1`), and caches the
    /// heavier `PRAGMA quick_check(1)` + [`ArtifactStore`] write probe for 5 seconds so health
    /// polling never stalls `writer_pool` under load. Only `"healthy"` results are cached so
    /// recovery after a transient failure is immediate.
    pub async fn check_health(&self, artifacts: &dyn ArtifactStore) -> StorageHealth {
        const PROBE_TTL: Duration = Duration::from_secs(5);

        let reader_live = sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.reader_pool)
            .await;
        let writer_live = sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.writer_pool)
            .await;

        if reader_live.is_ok() && writer_live.is_ok() {
            if let Ok(guard) = self.health_cache.lock() {
                if let Some((checked_at, ref cached)) = *guard {
                    if checked_at.elapsed() < PROBE_TTL && cached.status == "healthy" {
                        return cached.clone();
                    }
                }
            }
        }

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

        let health = StorageHealth {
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
        };

        if let Ok(mut guard) = self.health_cache.lock() {
            if health.status == "healthy" {
                *guard = Some((std::time::Instant::now(), health.clone()));
            } else {
                *guard = None;
            }
        }
        health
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

pub(super) fn version_meets_minimum(found: &str, min: (u32, u32, u32)) -> bool {
    let mut parts = found.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch) >= min
}

pub(super) fn fmt_ts(ts: OffsetDateTime) -> Result<String, StateError> {
    ts.format(&Rfc3339)
        .map_err(|e| StateError::Timestamp(e.to_string()))
}

pub(super) fn parse_ts(raw: &str) -> Result<OffsetDateTime, StateError> {
    OffsetDateTime::parse(raw, &Rfc3339).map_err(|e| StateError::Timestamp(e.to_string()))
}

pub(super) fn parse_uuid(raw: &str) -> Result<Uuid, StateError> {
    Uuid::from_str(raw).map_err(|e| {
        StateError::Core(CoreError::InvalidIdentifier {
            reason: format!("invalid uuid '{raw}': {e}"),
        })
    })
}

pub(super) fn enum_to_wire<T: serde::Serialize>(val: &T) -> Result<String, StateError> {
    let v = serde_json::to_value(val)?;
    Ok(v.as_str()
        .map(ToString::to_string)
        .unwrap_or_else(|| v.to_string()))
}

pub(super) fn enum_from_wire<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, StateError> {
    let quoted = serde_json::to_string(raw)?;
    Ok(serde_json::from_str(&quoted)?)
}

pub(super) struct NewEvent {
    ts: OffsetDateTime,
    workflow_id: WorkflowId,
    task_id: Option<TaskId>,
    attempt_epoch: Option<AttemptEpoch>,
    execution_mode: ExecutionMode,
    kind: EventKind,
    detail: serde_json::Value,
}

pub(super) async fn append_event(
    tx: &mut Transaction<'_, Sqlite>,
    ev: NewEvent,
) -> Result<(), StateError> {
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

pub(super) fn row_to_agent(row: &SqliteRow) -> Result<AgentSpec, StateError> {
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

pub(super) fn row_to_stored_task(row: &SqliteRow) -> Result<StoredTask, StateError> {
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
    let auto_steer_topics: Vec<String> = row
        .try_get::<String, _>("auto_steer_topics_json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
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
        auto_steer_topics,
        parent_task_id,
        dag_node_key,
        dag_failure_policy,
        supervision_restarts,
    })
}

pub(super) fn row_to_barrier(row: &SqliteRow) -> Result<StoredBarrier, StateError> {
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

pub(super) async fn transition_task_in_tx(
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

pub(super) fn row_to_tool(row: &SqliteRow) -> Result<ToolSpec, StateError> {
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

pub(super) fn row_to_effect(row: &SqliteRow) -> Result<EffectRecord, StateError> {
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

impl SqliteStore {
    pub(super) async fn check_health_impl(&self, artifacts: &dyn ArtifactStore) -> StorageHealth {
        SqliteStore::check_health(self, artifacts).await
    }

    pub(super) async fn reconcile_on_startup_impl(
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

    pub(super) async fn reconcile_dag_and_barriers_impl(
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

    pub(super) async fn purge_expired_shared_state_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = fmt_ts(now)?;
        let res = sqlx::query(
            "DELETE FROM shared_state WHERE expires_at IS NOT NULL AND expires_at <= ?1",
        )
        .bind(now_str)
        .execute(&self.writer_pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn purge_expired_llm_cache_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = fmt_ts(now)?;
        let res = sqlx::query("DELETE FROM llm_response_cache WHERE expires_at <= ?1")
            .bind(now_str)
            .execute(&self.writer_pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn purge_events_older_than_impl(
        &self,
        cutoff: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let cutoff_str = fmt_ts(cutoff)?;
        let res = sqlx::query("DELETE FROM events WHERE ts < ?1")
            .bind(cutoff_str)
            .execute(&self.writer_pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn list_referenced_artifact_digests_impl(
        &self,
    ) -> Result<std::collections::HashSet<String>, StateError> {
        const PAGE_SIZE: i64 = 1000;
        let mut out = std::collections::HashSet::new();

        let mut offset: i64 = 0;
        loop {
            let cp_rows = sqlx::query(
                "SELECT payload_ref_json, payload_digest FROM checkpoints ORDER BY rowid LIMIT ?1 OFFSET ?2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&self.reader_pool)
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

        let mut offset: i64 = 0;
        loop {
            let ss_rows = sqlx::query(
                "SELECT payload_ref_json FROM shared_state WHERE payload_ref_json IS NOT NULL ORDER BY rowid LIMIT ?1 OFFSET ?2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&self.reader_pool)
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

        let mut offset: i64 = 0;
        loop {
            let cb_rows = sqlx::query(
                "SELECT bundle_json FROM context_bundles ORDER BY rowid LIMIT ?1 OFFSET ?2",
            )
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(&self.reader_pool)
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

        let mut offset: i64 = 0;
        loop {
            let ev_rows =
                sqlx::query("SELECT detail_json FROM events ORDER BY seq_id LIMIT ?1 OFFSET ?2")
                    .bind(PAGE_SIZE)
                    .bind(offset)
                    .fetch_all(&self.reader_pool)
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

        Ok(out)
    }

    pub(super) async fn wal_checkpoint_passive_if_sqlite_impl(&self) -> Result<bool, StateError> {
        let _ = self.wal_checkpoint(WalCheckpointMode::Passive).await?;
        Ok(true)
    }

    pub(super) async fn get_clock_watermark_impl(
        &self,
    ) -> Result<Option<OffsetDateTime>, StateError> {
        let wm_unix: Option<i64> = sqlx::query_scalar(
            "SELECT high_water_unix_secs FROM license_clock_watermark WHERE id = 1",
        )
        .fetch_optional(&self.reader_pool)
        .await?;

        let event_max_ts: Option<String> =
            sqlx::query_scalar::<_, Option<String>>("SELECT MAX(ts) FROM events")
                .fetch_one(&self.reader_pool)
                .await?;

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

    pub(super) async fn advance_clock_watermark_impl(
        &self,
        now: OffsetDateTime,
        license_id: &str,
    ) -> Result<OffsetDateTime, StateError> {
        let now_unix = now.unix_timestamp();
        let now_str = fmt_ts(now)?;
        sqlx::query(
            "INSERT INTO license_clock_watermark (id, high_water_unix_secs, license_id, updated_at)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                 high_water_unix_secs = MAX(license_clock_watermark.high_water_unix_secs, excluded.high_water_unix_secs),
                 license_id = CASE
                     WHEN excluded.high_water_unix_secs >= license_clock_watermark.high_water_unix_secs
                     THEN excluded.license_id
                     ELSE license_clock_watermark.license_id
                 END,
                 updated_at = CASE
                     WHEN excluded.high_water_unix_secs >= license_clock_watermark.high_water_unix_secs
                     THEN excluded.updated_at
                     ELSE license_clock_watermark.updated_at
                 END",
        )
        .bind(now_unix)
        .bind(license_id)
        .bind(&now_str)
        .execute(&self.writer_pool)
        .await?;

        let stored_unix: i64 = sqlx::query_scalar(
            "SELECT high_water_unix_secs FROM license_clock_watermark WHERE id = 1",
        )
        .fetch_one(&self.writer_pool)
        .await?;
        OffsetDateTime::from_unix_timestamp(stored_unix)
            .map_err(|e| StateError::Timestamp(format!("invalid watermark timestamp: {e}")))
    }
}

#[async_trait::async_trait]
impl StateStore for SqliteStore {
    fn set_mailbox_rate_limit(&self, max_messages: usize, window_secs: i64) {
        SqliteStore::set_mailbox_rate_limit(self, max_messages, window_secs);
    }

    async fn check_health(&self, artifacts: &dyn ArtifactStore) -> StorageHealth {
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
        params: crate::store::CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        self.create_replay_task_impl(params).await
    }

    async fn get_task(&self, task_id: TaskId) -> Result<Option<StoredTask>, StateError> {
        self.get_task_impl(task_id).await
    }

    async fn list_tasks_by_state(&self, state: TaskState) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks_by_state_impl(state).await
    }

    async fn count_tasks_by_status(&self) -> Result<HashMap<TaskState, u64>, StateError> {
        let rows = sqlx::query("SELECT status, COUNT(*) AS cnt FROM tasks GROUP BY status")
            .fetch_all(&self.reader_pool)
            .await?;
        let mut out = HashMap::new();
        for r in rows {
            let st_raw: String = r.try_get("status")?;
            let cnt: i64 = r.try_get("cnt")?;
            if let Ok(st) = enum_from_wire::<TaskState>(&st_raw) {
                out.insert(st, cnt.max(0) as u64);
            }
        }
        Ok(out)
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
        checkpoint: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.commit_checkpoint_impl(checkpoint, now).await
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
        scope: Option<StateScope>,
        scope_id: Option<String>,
        key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        self.list_state_conflicts_impl(workflow_id, scope, scope_id, key)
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
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        self.ack_mailbox_message_impl(message_id, task_id, attempt_epoch, now)
            .await
    }

    async fn nack_mailbox_message(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        self.nack_mailbox_message_impl(message_id, task_id, attempt_epoch, reason, now)
            .await
    }

    async fn list_dlq_messages(
        &self,
        workflow_id: Option<WorkflowId>,
        mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        self.list_dlq_messages_impl(workflow_id, mailbox_id).await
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
        failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        self.apply_task_failure_supervision_impl(
            failed_task_id,
            presented_epoch,
            failure_reason,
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

    async fn wal_checkpoint_passive_if_sqlite(&self) -> Result<bool, StateError> {
        self.wal_checkpoint_passive_if_sqlite_impl().await
    }

    async fn get_clock_watermark(&self) -> Result<Option<OffsetDateTime>, StateError> {
        self.get_clock_watermark_impl().await
    }

    async fn advance_clock_watermark(
        &self,
        now: OffsetDateTime,
        license_id: &str,
    ) -> Result<OffsetDateTime, StateError> {
        self.advance_clock_watermark_impl(now, license_id).await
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

    async fn upsert_value_provenance(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        record: &orbit_core::ValueProvenance,
    ) -> Result<(), StateError> {
        let json = serde_json::to_string(record).map_err(StateError::Serialization)?;
        let now_str = fmt_ts(OffsetDateTime::now_utc())?;
        sqlx::query(
            "INSERT INTO value_provenance (tenant_id, task_id, value_ref, provenance_json, created_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(tenant_id, task_id, value_ref) DO UPDATE SET
                 provenance_json = excluded.provenance_json",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(&record.value_ref)
        .bind(json)
        .bind(now_str)
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    async fn list_value_provenance_for_task(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<Vec<orbit_core::ValueProvenance>, StateError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT provenance_json FROM value_provenance WHERE tenant_id = ? AND task_id = ? ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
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
        let mut tx = self.writer_pool.begin().await?;
        let row: Option<String> = sqlx::query_scalar(
            "SELECT provenance_json FROM value_provenance WHERE tenant_id = ? AND task_id = ? AND value_ref = ?",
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
            "UPDATE value_provenance SET provenance_json = ? WHERE tenant_id = ? AND task_id = ? AND value_ref = ?",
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

pub(super) fn row_to_stored_provider(
    row: &SqliteRow,
) -> Result<crate::store::StoredProvider, StateError> {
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

pub(super) fn row_to_tenant(row: &SqliteRow) -> Result<orbit_core::TenantRecord, StateError> {
    Ok(orbit_core::TenantRecord {
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        display_name: row.try_get("display_name")?,
        status: enum_from_wire(&row.try_get::<String, _>("status")?)?,
        quota: serde_json::from_str(&row.try_get::<String, _>("quota_json")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

pub(super) fn row_to_api_key(row: &SqliteRow) -> Result<crate::store::StoredApiKey, StateError> {
    let expires_str: Option<String> = row.try_get("expires_at")?;
    let revoked_str: Option<String> = row.try_get("revoked_at")?;
    let last_used_str: Option<String> = row.try_get("last_used_at").ok().flatten();
    Ok(crate::store::StoredApiKey {
        key_id: parse_uuid(row.try_get("key_id")?)?,
        tenant_id: orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        name: row.try_get("name")?,
        project_id: row.try_get("project_id").ok().flatten(),
        key_prefix: row.try_get("key_prefix")?,
        key_suffix: row.try_get("key_suffix").ok().flatten(),
        key_hash_sha256: row.try_get("key_hash_sha256")?,
        encrypted_secret_blob: row.try_get("encrypted_secret_blob").ok().flatten(),
        roles: serde_json::from_str(&row.try_get::<String, _>("roles_json")?)?,
        expires_at: expires_str.as_deref().map(parse_ts).transpose()?,
        revoked_at: revoked_str.as_deref().map(parse_ts).transpose()?,
        last_used_at: last_used_str.as_deref().map(parse_ts).transpose()?,
        total_requests: row.try_get("total_requests").unwrap_or(0),
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

pub(super) fn row_to_stored_verification(
    row: &SqliteRow,
) -> Result<StoredVerification, StateError> {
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

pub(super) fn row_to_stored_plan(row: &SqliteRow) -> Result<StoredExecutionPlan, StateError> {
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

pub(super) fn row_to_stored_model(row: &SqliteRow) -> Result<StoredModel, StateError> {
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

pub(super) struct ResolvedCaller {
    task: Option<StoredTask>,
    tenant_id: Option<String>,
    grants: CapabilitySet,
    principals: Vec<String>,
}

pub(super) async fn resolve_caller_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    caller: &StateCallerContext,
    now: OffsetDateTime,
) -> Result<ResolvedCaller, StateError> {
    let mut principals = caller.principals.clone();
    let Some(tid) = caller.task_id else {
        return Ok(ResolvedCaller {
            task: None,
            tenant_id: None,
            grants: CapabilitySet::new(),
            principals,
        });
    };

    let row = sqlx::query(
        "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                priority, idempotency_key, request_digest, input_json, output_json,
                budget_limits_json, budget_usage_json, created_at, updated_at,
                execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                tenant_id
         FROM tasks WHERE task_id = ?1",
    )
    .bind(tid.as_uuid().to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;

    let task_tenant_id: Option<String> = row.try_get("tenant_id").ok();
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
        "SELECT grant_id, capability_json, bound_params_json, expires_at, revoked_at
         FROM capability_grants WHERE task_id = ?1",
    )
    .bind(tid.as_uuid().to_string())
    .fetch_all(&mut **tx)
    .await?;

    let mut grants = CapabilitySet::new();
    for gr in grant_rows {
        let gid = GrantId::from_uuid(parse_uuid(gr.try_get("grant_id")?)?);
        let cap: Capability = serde_json::from_str(&gr.try_get::<String, _>("capability_json")?)?;
        let bound_json: Option<String> = gr.try_get("bound_params_json")?;
        let bound_params = match bound_json {
            Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
            _ => std::collections::BTreeMap::new(),
        };
        let expires_at = parse_ts(&gr.try_get::<String, _>("expires_at")?)?;
        let revoked_at: Option<String> = gr.try_get("revoked_at")?;
        grants.insert(CapabilityGrant {
            id: gid,
            capability: cap,
            expires_at,
            revoked: revoked_at.is_some(),
            bound_params,
        })?;
    }

    principals.push(tid.to_string());
    principals.push(task.record.agent_id.to_string());
    Ok(ResolvedCaller {
        task: Some(task),
        tenant_id: task_tenant_id,
        grants,
        principals,
    })
}

pub(super) fn authorize_cap_in_tx(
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

pub(super) fn strip_proj_storage_prefix(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("proj:")?;
    let colon = rest.find(':')?;
    let logical = &rest[colon + 1..];
    if logical.is_empty() {
        None
    } else {
        Some(logical)
    }
}

pub(super) fn authorize_state_cap_with_logical_fallback(
    grants: &CapabilitySet,
    scope: StateScope,
    scope_id: &str,
    stored_key: &str,
    is_write: bool,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    let (_ns, read_cap, write_cap) = validate_state_key_and_namespace(scope, scope_id, stored_key)?;
    let stored_cap = if is_write { &write_cap } else { &read_cap };
    let stored_decision = grants.authorize(stored_cap, now);
    if matches!(stored_decision, AuthorizationDecision::Allowed { .. }) {
        return Ok(());
    }
    if let Some(logical_key) = strip_proj_storage_prefix(stored_key) {
        if let Ok((_lns, logical_read, logical_write)) =
            validate_state_key_and_namespace(scope, scope_id, logical_key)
        {
            let logical_cap = if is_write {
                &logical_write
            } else {
                &logical_read
            };
            match grants.authorize(logical_cap, now) {
                AuthorizationDecision::Allowed { .. } => return Ok(()),
                AuthorizationDecision::Denied { code, reason } => {
                    return Err(map_cap_denial(&code, reason).into());
                }
            }
        }
    }
    match stored_decision {
        AuthorizationDecision::Allowed { .. } => Ok(()),
        AuthorizationDecision::Denied { code, reason } => Err(map_cap_denial(&code, reason).into()),
    }
}

pub(super) fn map_cap_denial(code: &str, reason: String) -> CoreError {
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

pub(super) fn parse_state_lease_capability(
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

pub(super) struct StatePutSpec<'a> {
    scope: StateScope,
    scope_id: &'a str,
    key: &'a str,
    value: &'a serde_json::Value,
    expected_version: u64,
    conflict_policy: Option<ConflictPolicy>,
    acl: Option<&'a StateAcl>,
    base_value: Option<&'a serde_json::Value>,
    ttl_seconds: Option<u64>,
    summary: Option<&'a str>,
    tags: &'a [String],
    embedding: Option<&'a [f32]>,
    embedding_model: Option<&'a str>,
    tenant_id: Option<&'a orbit_core::TenantId>,
    queue_contended: bool,
}

pub(super) struct ConflictAuditRow {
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

pub(super) enum StateWriteTxOutcome {
    Applied(Box<StoredStateEntry>),
    Conflict {
        err: StateError,
        conflict_row: Option<Box<ConflictAuditRow>>,
        escalate: bool,
    },
}

pub(super) enum StateDeleteTxOutcome {
    Deleted,
    Conflict {
        err: StateError,
        conflict_row: Option<Box<ConflictAuditRow>>,
    },
}

pub(super) async fn persist_conflict_and_event_in_tx(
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

pub(super) async fn apply_state_put_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    artifacts: &LocalArtifactStore,
    spec: StatePutSpec<'_>,
    auth: &ResolvedCaller,
    now: OffsetDateTime,
) -> Result<StateWriteTxOutcome, StateError> {
    let (_ns, _read_cap, _write_cap) =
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
        authorize_state_cap_with_logical_fallback(
            &auth.grants,
            spec.scope,
            spec.scope_id,
            spec.key,
            true,
            now,
        )?;
    }

    let existing_row = sqlx::query(
        "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at, tenant_id
         FROM shared_state
         WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
    )
    .bind(spec.scope.as_str())
    .bind(spec.scope_id)
    .bind(spec.key)
    .fetch_optional(&mut **tx)
    .await?;

    let mut active_existing: Option<StoredStateEntry> = match existing_row {
        Some(r) => {
            if let Some(caller_tid) = spec.tenant_id {
                let row_tid: String = r
                    .try_get("tenant_id")
                    .unwrap_or_else(|_| "default".to_string());
                if row_tid != caller_tid.as_str() {
                    return Err(CoreError::TenantAccessDenied {
                        principal_tenant: caller_tid.as_str().to_string(),
                        target_tenant: row_tid,
                    }
                    .into());
                }
            }
            Some(row_to_stored_state(&r, artifacts)?)
        }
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

            let (eff_summary, eff_tags, tags_json, tags_text, searchable_text) =
                crate::store::prepare_state_search_fields(
                    spec.key,
                    &merged_value,
                    spec.summary,
                    spec.tags,
                )?;
            let (emb_blob, emb_dim, emb_model) =
                crate::store::prepare_embedding_columns(spec.embedding, spec.embedding_model)?;
            let resolved_tenant = if let Some(tid) = spec.tenant_id {
                tid.as_str().to_string()
            } else if let Some(ref tid) = auth.tenant_id {
                tid.clone()
            } else {
                "default".to_string()
            };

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
                     updated_by_task_id, updated_at, tenant_id, summary, tags_json, tags_text, searchable_text,
                     embedding_blob, embedding_dim, embedding_model)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                 ON CONFLICT(scope_kind, scope_id, state_key) DO UPDATE SET
                    version = excluded.version,
                    owner_principal = excluded.owner_principal,
                    acl_json = excluded.acl_json,
                    conflict_policy = excluded.conflict_policy,
                    payload_ref_json = excluded.payload_ref_json,
                    taint_state_json = excluded.taint_state_json,
                    expires_at = excluded.expires_at,
                    updated_by_task_id = excluded.updated_by_task_id,
                    updated_at = excluded.updated_at,
                    tenant_id = excluded.tenant_id,
                    summary = excluded.summary,
                    tags_json = excluded.tags_json,
                    tags_text = excluded.tags_text,
                    searchable_text = excluded.searchable_text,
                    embedding_blob = COALESCE(excluded.embedding_blob, shared_state.embedding_blob),
                    embedding_dim = COALESCE(excluded.embedding_dim, shared_state.embedding_dim),
                    embedding_model = COALESCE(excluded.embedding_model, shared_state.embedding_model)",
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
            .bind(&resolved_tenant)
            .bind(&eff_summary)
            .bind(&tags_json)
            .bind(&tags_text)
            .bind(&searchable_text)
            .bind(&emb_blob)
            .bind(emb_dim)
            .bind(&emb_model)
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
                summary: if eff_summary.is_empty() {
                    None
                } else {
                    Some(eff_summary)
                },
                tags: eff_tags,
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
pub(super) async fn apply_state_delete_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    artifacts: &LocalArtifactStore,
    scope: StateScope,
    scope_id: &str,
    key: &str,
    expected_version: Option<u64>,
    tenant_id: Option<&orbit_core::TenantId>,
    auth: &ResolvedCaller,
    now: OffsetDateTime,
) -> Result<StateDeleteTxOutcome, StateError> {
    let (_ns, _read_cap, _write_cap) = validate_state_key_and_namespace(scope, scope_id, key)?;
    if let Some(task) = &auth.task {
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may delete shared state".into(),
            }
            .into());
        }
        authorize_state_cap_with_logical_fallback(&auth.grants, scope, scope_id, key, true, now)?;
    }

    let existing_row = sqlx::query(
        "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at, tenant_id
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

    if let Some(caller_tid) = tenant_id {
        let row_tid: String = existing_row
            .try_get("tenant_id")
            .unwrap_or_else(|_| "default".to_string());
        if row_tid != caller_tid.as_str() {
            return Err(CoreError::StateNotFound {
                scope: format!("{}.{scope_id}", scope.as_str()),
                key: key.to_string(),
            }
            .into());
        }
    }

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

pub(super) fn encode_state_payload(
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

pub(super) fn row_to_stored_state(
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

    let sum_raw: String = row.try_get("summary").unwrap_or_default();
    let tags_raw: String = row
        .try_get("tags_json")
        .unwrap_or_else(|_| "[]".to_string());
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();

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
        summary: if sum_raw.is_empty() {
            None
        } else {
            Some(sum_raw)
        },
        tags,
    })
}

pub(super) async fn fetch_lease_in_tx(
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

pub(super) fn row_to_stored_lease(row: &SqliteRow) -> Result<StoredLease, StateError> {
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

pub(super) fn stored_to_core_lease(l: &StoredLease) -> LeaseRecord {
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

pub(super) fn bfs_descendants(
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

pub(super) async fn cancel_non_terminal_list_in_tx(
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

pub(super) async fn enforce_mailbox_rate_limit_in_tx(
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

pub(super) async fn reap_expired_messages_in_tx(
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

pub(super) fn row_to_stored_mailbox_message(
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

pub(super) fn stored_to_envelope(m: &StoredMailboxMessage) -> MessageEnvelope {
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
