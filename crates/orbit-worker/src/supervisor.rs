//! OS Process Supervisor, Recovery Loop, and Graceful Cancellation
//! (`REQ-LFC-004`, `REQ-REC-001`, `REQ-REC-002`, `REQ-REC-006`, `REQ-REC-007`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    hmac_sha256_hex, normalize_runtime_key, select_best_worker, select_preemption_victim,
    validate_http_push_entrypoint, worker_matches_requirements, AttemptEpoch, CheckpointKind,
    CheckpointRecord, CoreError, DrrScheduler, EffectRecord, EffectStatus, EffectTransition,
    ExecutionMode, FairnessConfig, OrbitClock, PayloadRef, RunningTaskCandidate, TaskId,
    TaskPriority, TaskState, TaskTransitionTrigger, WorkerNodeDescriptor, WorkerSlot,
};
use orbit_protocol::ipc_v1::{IpcEnvelope, IpcMessage, PROTOCOL_VERSION};
use orbit_protocol::{ApiErrorResponse, CheckpointDto, EffectOutcomeKind};
use orbit_state::{StartupReconciliationReport, StateError, StateStore, SystemClock};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::ipc::{read_frame, write_frame, IpcListener};
use crate::scheduler::{select_fair_dispatches, SchedulerConfig, SchedulerSnapshot};

/// Safe OS environment variables inherited by spawned worker processes.
/// Raw provider API keys (e.g. `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`)
/// are NEVER inherited (`REQ-SEC-003`).
const SAFE_ENV_VARS: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "RUST_BACKTRACE",
    "VIRTUAL_ENV",
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONUTF8",
    "NODE_PATH",
    "ORBIT_TS_AGENT_ROOT",
];

fn default_ts_worker_runner() -> PathBuf {
    if let Ok(explicit) = std::env::var("ORBIT_TS_WORKER_RUNNER") {
        let p = PathBuf::from(explicit);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    let manifest_base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    for candidate in [
        PathBuf::from("sdk/typescript/dist/src/worker_runner.js"),
        PathBuf::from("sdk/typescript/dist/worker_runner.js"),
        manifest_base.join("sdk/typescript/dist/src/worker_runner.js"),
        manifest_base.join("sdk/typescript/dist/worker_runner.js"),
    ] {
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("sdk/typescript/dist/src/worker_runner.js")
}

/// Configuration for the Phase 1/2 [`Supervisor`].
#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub worker_bin: PathBuf,
    pub python_bin: PathBuf,
    pub node_bin: PathBuf,
    pub node_runner_path: PathBuf,
    pub ipc_address: String,
    pub gateway_url: Option<String>,
    pub scheduler: SchedulerConfig,
    pub max_retries: u32,
    pub heartbeat_timeout: Duration,
    pub cancel_grace: Duration,
    pub tick_interval: Duration,
    /// Reuse persistent OS worker processes across tasks per runtime.
    pub warm_pool_enabled: bool,
    /// Maximum concurrent tasks multiplexed inside one warm worker process.
    pub max_tasks_per_warm_worker: u32,
    /// Maximum total tasks dispatched to a warm worker before graceful recycle.
    pub max_tasks_before_recycle: u64,
    /// Per-workflow concurrent task cap (`None` defaults to `scheduler.max_global_concurrency`).
    pub max_per_workflow_concurrency: Option<usize>,
    /// Cluster-wide per-tenant concurrent task cap (`None` = unlimited).
    pub max_tenant_concurrency: Option<usize>,
    /// Maximum queued tasks admitted before rejecting with retryable `BACKPRESSURE`.
    pub max_queue_depth: usize,
    /// Urgency window (seconds) before `deadline_at` to boost effective priority by 1 tier.
    pub deadline_boost_window_secs: i64,
    /// Capabilities tags advertised by workers spawned by this supervisor.
    pub worker_tags: Vec<String>,
    /// Enable cooperative preemption when a `Critical` task has no free matching slot (`REQ-SCH-006`).
    pub enable_preemption: bool,
    /// Grace window waiting for cooperative `TaskPreempted` ack before atomic store fallback.
    pub preemption_grace: Duration,
    /// Shared daemon worker authentication token injected into spawned workers (`ORBIT_TASK_TOKEN`).
    pub worker_auth_token: Option<String>,
    /// Whether `http_push` / `webhook` agents may target loopback/private IPs (local dev/tests).
    pub allow_local_http_push: bool,
    /// HTTP timeout for `http_push` / `webhook` dispatch calls.
    pub http_push_timeout: Duration,
    /// Maximum concurrent async LLM/HTTP I/O waits parked with their compute slot released.
    pub max_inflight_io_waits: usize,
    /// Deterministic clock source (defaults to [`SystemClock`]; override with [`orbit_core::VirtualClock`] in tests).
    pub clock: Arc<dyn OrbitClock>,
}

impl SupervisorConfig {
    #[must_use]
    pub fn new(worker_bin: PathBuf, ipc_address: String) -> Self {
        let warm_pool_enabled = std::env::var("ORBIT_WARM_POOL")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
            .unwrap_or(true);
        let max_tasks_per_warm_worker = std::env::var("ORBIT_WARM_MAX_CONCURRENT")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(8);
        let max_tasks_before_recycle = std::env::var("ORBIT_WARM_MAX_TASKS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(200);
        let max_per_workflow_concurrency = std::env::var("ORBIT_MAX_WORKFLOW_CONCURRENCY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0);
        let max_tenant_concurrency = std::env::var("ORBIT_MAX_TENANT_CONCURRENCY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0);
        let allow_local_http_push = std::env::var("ORBIT_ALLOW_LOCAL_HTTP_PUSH")
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on"))
            .unwrap_or(true);
        let http_push_timeout = Duration::from_millis(
            std::env::var("ORBIT_HTTP_PUSH_TIMEOUT_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&ms| ms > 0)
                .unwrap_or(30_000),
        );
        let default_max_global = SchedulerConfig::default().max_global_concurrency;
        let max_inflight_io_waits = std::env::var("ORBIT_MAX_INFLIGHT_IO_WAITS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| default_max_global.saturating_mul(8).max(16));
        let max_queue_depth = std::env::var("ORBIT_MAX_QUEUE_DEPTH")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(1000);
        let deadline_boost_window_secs = std::env::var("ORBIT_DEADLINE_BOOST_SECS")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(30);
        let worker_tags = std::env::var("ORBIT_WORKER_TAGS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let enable_preemption = std::env::var("ORBIT_ENABLE_PREEMPTION")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
            .unwrap_or(true);
        Self {
            worker_bin,
            python_bin: PathBuf::from(
                std::env::var("ORBIT_PYTHON_BIN").unwrap_or_else(|_| "python".to_string()),
            ),
            node_bin: PathBuf::from(
                std::env::var("ORBIT_NODE_BIN").unwrap_or_else(|_| "node".to_string()),
            ),
            node_runner_path: default_ts_worker_runner(),
            ipc_address,
            gateway_url: None,
            scheduler: SchedulerConfig::default(),
            max_retries: 3,
            heartbeat_timeout: Duration::from_secs(5),
            cancel_grace: Duration::from_secs(2),
            tick_interval: Duration::from_millis(25),
            warm_pool_enabled,
            max_tasks_per_warm_worker,
            max_tasks_before_recycle,
            max_per_workflow_concurrency,
            max_tenant_concurrency,
            max_queue_depth,
            deadline_boost_window_secs,
            worker_tags,
            enable_preemption,
            preemption_grace: Duration::from_millis(200),
            worker_auth_token: std::env::var("ORBIT_WORKER_AUTH_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            allow_local_http_push,
            http_push_timeout,
            max_inflight_io_waits,
            clock: Arc::new(SystemClock),
        }
    }

    #[must_use]
    pub fn fairness_config(&self) -> FairnessConfig {
        FairnessConfig {
            max_global_concurrency: self.scheduler.max_global_concurrency,
            max_per_workflow_concurrency: self
                .max_per_workflow_concurrency
                .unwrap_or(self.scheduler.max_global_concurrency),
            max_per_agent_concurrency: self.scheduler.max_per_agent_concurrency,
            max_tenant_concurrency: self.max_tenant_concurrency,
            max_queue_depth: self.max_queue_depth,
            deadline_boost_window_secs: self.deadline_boost_window_secs,
            drr_quantum: 1,
        }
    }
}

struct ManagedWorker {
    worker_id: Uuid,
    runtime_key: String,
    warm: bool,
    max_concurrent_tasks: u32,
    active_tasks: HashMap<TaskId, AttemptEpoch>,
    pending_dispatches: Vec<PendingDispatch>,
    total_dispatched: u64,
    pid: u32,
    capabilities_tags: Vec<String>,
    outbound_tx: Option<mpsc::Sender<IpcEnvelope>>,
    child: Option<Child>,
    last_heartbeat: std::time::Instant,
    draining: bool,
}

struct ActiveTask {
    worker_id: Uuid,
    attempt_epoch: AttemptEpoch,
}

type ProgressHook = Arc<dyn Fn(TaskId) + Send + Sync>;

/// Optional Stage 2 remote worker dispatcher (implemented by `orbit-grpc::RemoteWorkerRegistry`).
#[async_trait::async_trait]
pub trait RemoteDispatcher: Send + Sync {
    /// Attempts to dispatch `envelope` to an eligible connected remote worker.
    /// Returns `Ok(Some(worker_id))` if dispatched remotely, or `Ok(None)` to fall back to local workers.
    async fn dispatch_task(
        &self,
        runtime: &str,
        required_tags: &[String],
        envelope: IpcEnvelope,
    ) -> Result<Option<Uuid>, StateError>;

    /// Requests cooperative cancellation of `task_id` on a connected remote worker.
    async fn cancel_task(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        grace_ms: u64,
    ) -> Result<bool, StateError>;

    /// Returns the number of currently connected remote workers.
    async fn connected_count(&self) -> u32;

    /// Returns descriptors for all currently connected remote workers.
    async fn list_remote_nodes(&self) -> Vec<WorkerNodeDescriptor> {
        Vec::new()
    }

    /// Dispatches `envelope` directly to a specific remote worker chosen by the scheduler.
    async fn dispatch_to_worker(
        &self,
        worker_id: Uuid,
        envelope: IpcEnvelope,
    ) -> Result<bool, StateError> {
        let _ = (worker_id, envelope);
        Ok(false)
    }

    /// Sends a cooperative `TaskPreempt` frame to the remote worker owning `task_id`.
    async fn send_preempt(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
    ) -> Result<bool, StateError> {
        let _ = (task_id, attempt_epoch, reason);
        Ok(false)
    }

    /// Marks a connected remote worker as draining (or undraining).
    async fn set_worker_draining(
        &self,
        worker_id: Uuid,
        draining: bool,
    ) -> Result<bool, StateError> {
        let _ = (worker_id, draining);
        Ok(false)
    }

    /// Returns `(task_id, worker_id, attempt_epoch, started_at)` for tasks currently running on remote nodes.
    async fn remote_active_tasks(&self) -> Vec<(TaskId, Uuid, AttemptEpoch, time::OffsetDateTime)> {
        Vec::new()
    }
}

/// Cloneable handle used by `orbit-api` to enforce admission backpressure, request cancellation,
/// and read scheduler snapshots.
pub struct SupervisorHandle<S: StateStore + ?Sized> {
    store: Arc<S>,
    active: Arc<Mutex<HashMap<TaskId, ActiveTask>>>,
    workers: Arc<Mutex<HashMap<Uuid, ManagedWorker>>>,
    retries: Arc<Mutex<HashMap<TaskId, u32>>>,
    snapshot: Arc<RwLock<SchedulerSnapshot>>,
    wakeup: Arc<tokio::sync::Notify>,
    cancel_grace: Duration,
    max_queue_depth: usize,
    backpressure_rejections_total: Arc<AtomicU64>,
    preemptions_total: Arc<AtomicU64>,
    remote_dispatches_total: Arc<AtomicU64>,
    unschedulable_placement_tasks: Arc<AtomicU64>,
    ipc_address: String,
    remote_dispatcher: Option<Arc<dyn RemoteDispatcher>>,
    clock: Arc<dyn OrbitClock>,
}

impl<S: StateStore + ?Sized> Clone for SupervisorHandle<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            active: Arc::clone(&self.active),
            workers: Arc::clone(&self.workers),
            retries: Arc::clone(&self.retries),
            snapshot: Arc::clone(&self.snapshot),
            wakeup: Arc::clone(&self.wakeup),
            cancel_grace: self.cancel_grace,
            max_queue_depth: self.max_queue_depth,
            backpressure_rejections_total: Arc::clone(&self.backpressure_rejections_total),
            preemptions_total: Arc::clone(&self.preemptions_total),
            remote_dispatches_total: Arc::clone(&self.remote_dispatches_total),
            unschedulable_placement_tasks: Arc::clone(&self.unschedulable_placement_tasks),
            ipc_address: self.ipc_address.clone(),
            remote_dispatcher: self.remote_dispatcher.clone(),
            clock: Arc::clone(&self.clock),
        }
    }
}

impl<S: StateStore + ?Sized + 'static> SupervisorHandle<S> {
    /// Signals the supervisor loop that new work may be ready for immediate dispatch.
    pub fn notify_work(&self) {
        self.wakeup.notify_one();
    }

    /// Returns the shared wakeup notifier for wiring external wakeup sources (e.g. `pg_notify`).
    #[must_use]
    pub fn wakeup_notifier(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.wakeup)
    }

    /// Removes a terminal task's retry tracking entry.
    pub async fn remove_task_retry(&self, task_id: TaskId) {
        self.retries.lock().await.remove(&task_id);
    }

    /// Defense-in-depth cap pruning for inactive retry tracking entries.
    pub async fn prune_retries(&self, max_entries: usize) {
        let mut guard = self.retries.lock().await;
        if guard.len() <= max_entries {
            return;
        }
        let active = self.active.lock().await;
        guard.retain(|id, _| active.contains_key(id));
    }

    /// Returns `true` when Stage 2 gRPC remote worker transport is enabled.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn OrbitClock> {
        &self.clock
    }

    #[must_use]
    pub fn grpc_enabled(&self) -> bool {
        self.remote_dispatcher.is_some()
    }

    /// Returns the number of currently connected remote gRPC workers (`0` when gRPC is disabled).
    pub async fn remote_workers_connected(&self) -> u32 {
        match &self.remote_dispatcher {
            Some(remote) => remote.connected_count().await,
            None => 0,
        }
    }

    #[must_use]
    pub fn preemptions_total(&self) -> u64 {
        self.preemptions_total.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn remote_dispatches_total(&self) -> u64 {
        self.remote_dispatches_total.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn unschedulable_placement_tasks(&self) -> u64 {
        self.unschedulable_placement_tasks.load(Ordering::Relaxed)
    }

    /// Marks a local or remote worker as draining (stops receiving new dispatches; in-flight work finishes).
    pub async fn drain_worker(&self, worker_id: Uuid, draining: bool) -> Result<(), StateError> {
        {
            let mut wguard = self.workers.lock().await;
            if let Some(w) = wguard.get_mut(&worker_id) {
                w.draining = draining;
            }
        }
        if let Some(ref remote) = self.remote_dispatcher {
            let _ = remote.set_worker_draining(worker_id, draining).await;
        }
        let now = self.clock.now();
        let _ = self
            .store
            .set_worker_draining(worker_id, draining, now)
            .await?;
        Ok(())
    }

    /// Cooperatively preempts a running task (rejecting if it holds an `in_flight` side effect).
    pub async fn preempt_task(
        &self,
        task_id: TaskId,
        reason: String,
    ) -> Result<orbit_core::TaskRecord, StateError> {
        let Some(stored) = self.store.get_task(task_id).await? else {
            return Err(StateError::NotFound(format!("task {task_id} not found")));
        };
        if stored.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: stored.record.state,
                to: TaskState::Queued,
                reason: "only running tasks can be preempted".to_string(),
            }
            .into());
        }
        if self.store.task_has_inflight_effect(task_id).await? {
            return Err(CoreError::InvalidTransition {
                from: TaskState::Running,
                to: TaskState::Queued,
                reason: "cannot preempt task with an in_flight side effect (INV-05)".to_string(),
            }
            .into());
        }
        let epoch = stored.record.attempt_epoch;
        if let Some(ref remote) = self.remote_dispatcher {
            let _ = remote.send_preempt(task_id, epoch, reason.clone()).await;
        }
        let now = self.clock.now();
        let updated = self
            .store
            .preempt_task(task_id, epoch, &reason, now)
            .await?;
        self.preemptions_total.fetch_add(1, Ordering::Relaxed);
        Ok(updated)
    }
    /// Returns the latest concurrency and queue-depth snapshot (`REQ-SCH-007`).
    pub async fn snapshot(&self) -> SchedulerSnapshot {
        *self.snapshot.read().await
    }

    /// Returns the supervisor's IPC bind address (useful for connecting external worker pools).
    #[must_use]
    pub fn ipc_address(&self) -> &str {
        &self.ipc_address
    }

    /// Enforces `max_queue_depth` admission backpressure (`REQ-SCH-005`).
    pub async fn check_admission(&self) -> Result<(), StateError> {
        let queued = self.store.list_tasks_by_state(TaskState::Queued).await?;
        if let Err(err) = orbit_core::check_admission(queued.len(), self.max_queue_depth) {
            self.backpressure_rejections_total
                .fetch_add(1, Ordering::Relaxed);
            return Err(err.into());
        }
        Ok(())
    }

    /// Cumulative admission rejections due to queue backpressure.
    #[must_use]
    pub fn backpressure_rejections_total(&self) -> u64 {
        self.backpressure_rejections_total.load(Ordering::Relaxed)
    }

    /// Cancels a task cooperatively (`TaskCancel` over IPC), escalating to `child.kill()`
    /// after `cancel_grace` (`REQ-LFC-004`).
    pub async fn cancel_task(&self, task_id: TaskId, reason: String) -> Result<(), StateError> {
        let Some(stored) = self.store.get_task(task_id).await? else {
            return Err(StateError::NotFound(format!("task {task_id} not found")));
        };

        if stored.record.state.is_terminal() {
            return Err(CoreError::InvalidTransition {
                from: stored.record.state,
                to: TaskState::Cancelled,
                reason: "task is already terminal".to_string(),
            }
            .into());
        }

        if stored.record.state != TaskState::Running {
            self.store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::Cancelled { reason },
                    None,
                    self.clock.now(),
                )
                .await?;
            return Ok(());
        }

        // Send cooperative TaskCancel over IPC if worker is active
        let outbound = {
            let task_info = {
                let guard = self.active.lock().await;
                guard.get(&task_id).map(|t| (t.worker_id, t.attempt_epoch))
            };
            if let Some((wid, epoch)) = task_info {
                let wguard = self.workers.lock().await;
                wguard
                    .get(&wid)
                    .and_then(|w| w.outbound_tx.clone())
                    .map(|tx| (tx, epoch))
            } else {
                None
            }
        };

        if let Some((tx, epoch)) = outbound {
            let env = IpcEnvelope {
                protocol_version: PROTOCOL_VERSION.to_string(),
                request_id: Uuid::new_v4(),
                correlation_id: Uuid::new_v4(),
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                traceparent: None,
                sent_at: self.clock.now(),
                payload: IpcMessage::TaskCancel {
                    task_id,
                    attempt_epoch: epoch,
                    reason: reason.clone(),
                    grace_ms: self.cancel_grace.as_millis() as u64,
                },
            };
            let _ = tx.send(env).await;
            let deadline = tokio::time::Instant::now() + self.cancel_grace;
            let poll_step = Duration::from_millis(20);
            loop {
                if !self.active.lock().await.contains_key(&task_id) {
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    break;
                }
                tokio::time::sleep(poll_step.min(deadline - now)).await;
            }
        } else if let Some(ref remote) = self.remote_dispatcher {
            let _ = remote
                .cancel_task(
                    task_id,
                    stored.record.attempt_epoch,
                    reason.clone(),
                    self.cancel_grace.as_millis() as u64,
                )
                .await;
        }

        // Escalate to hard kill only if task is still active after grace
        let wid_opt = self
            .active
            .lock()
            .await
            .remove(&task_id)
            .map(|t| t.worker_id);
        if let Some(wid) = wid_opt {
            let mut to_kill: Option<ManagedWorker> = None;
            let mut siblings: Vec<TaskId> = Vec::new();
            {
                let mut wguard = self.workers.lock().await;
                if let Some(w) = wguard.get_mut(&wid) {
                    w.active_tasks.remove(&task_id);
                    if !w.warm || w.active_tasks.is_empty() {
                        to_kill = wguard.remove(&wid);
                    } else if let Some(removed) = wguard.remove(&wid) {
                        siblings = removed.active_tasks.keys().copied().collect();
                        to_kill = Some(removed);
                    }
                }
            }
            if let Some(mut removed) = to_kill {
                if let Some(ref mut c) = removed.child {
                    let _ = c.kill().await;
                    let _ = c.wait().await;
                }
            }
            if !siblings.is_empty() {
                let mut aguard = self.active.lock().await;
                for stid in &siblings {
                    aguard.remove(stid);
                }
                drop(aguard);
                for stid in siblings {
                    if let Ok(Some(cur)) = self.store.get_task(stid).await {
                        if cur.record.state == TaskState::Running {
                            let _ = self
                                .store
                                .transition_task(
                                    stid,
                                    TaskTransitionTrigger::RecoveryTriggered {
                                        reason: "warm worker killed after sibling hang".into(),
                                    },
                                    None,
                                    self.clock.now(),
                                )
                                .await;
                            let _ = self
                                .store
                                .transition_task(
                                    stid,
                                    TaskTransitionTrigger::RecoveryReadyToRequeue,
                                    None,
                                    self.clock.now(),
                                )
                                .await;
                        }
                    }
                }
            }
        }

        if let Some(cur) = self.store.get_task(task_id).await? {
            if !cur.record.state.is_terminal() {
                let _ = self
                    .store
                    .transition_task(
                        task_id,
                        TaskTransitionTrigger::Cancelled { reason },
                        None,
                        self.clock.now(),
                    )
                    .await;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct PendingDispatch {
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    entrypoint: String,
    input: serde_json::Value,
    checkpoints: Vec<CheckpointDto>,
    execution_mode: ExecutionMode,
    fork_after_step: Option<String>,
    traceparent: Option<String>,
    dependency_outputs: serde_json::Value,
    barrier_results: serde_json::Value,
    task_token: Option<String>,
}

impl PendingDispatch {
    fn clone_dispatch(&self) -> Self {
        self.clone()
    }
}

async fn inject_parent_handoff_if_enabled<S: StateStore + ?Sized>(
    store: &S,
    task_id: TaskId,
    input: &mut serde_json::Value,
    dependency_outputs: &serde_json::Value,
    now: time::OffsetDateTime,
) {
    let Some(obj) = input.as_object_mut() else {
        return;
    };
    if obj
        .get("_orbit_auto_inject_parent_context")
        .and_then(|v| v.as_bool())
        == Some(false)
    {
        return;
    }
    let Some(dep_map) = dependency_outputs.as_object() else {
        return;
    };
    if dep_map.is_empty() {
        return;
    }

    let mut parents = Vec::with_capacity(dep_map.len());
    let mut joined_taint = orbit_core::TaintState::Clean;
    let mut keys: Vec<&String> = dep_map.keys().collect();
    keys.sort();

    for parent_key in keys {
        let val = &dep_map[parent_key];
        if let Ok(puuid) = uuid::Uuid::parse_str(parent_key) {
            if let Ok(Some(ptask)) = store.get_task(TaskId::from_uuid(puuid)).await {
                joined_taint = joined_taint.merge_from(&ptask.taint_state);
            }
        }
        let serialized = serde_json::to_string(val).unwrap_or_default();
        let offloaded = serialized.len() > orbit_core::HANDOFF_OFFLOAD_THRESHOLD_BYTES;
        let summary =
            orbit_core::truncate_utf8_bytes(&serialized, orbit_core::DEFAULT_HANDOFF_INLINE_BYTES);
        let inline_output = if offloaded {
            serde_json::Value::String(summary.clone())
        } else {
            val.clone()
        };
        parents.push(serde_json::json!({
            "parent_id": parent_key,
            "summary": summary,
            "output": inline_output,
            "offloaded": offloaded,
        }));
    }

    if joined_taint.is_tainted() {
        let _ = store.update_task_taint(task_id, &joined_taint, now).await;
    }

    obj.insert(
        "_orbit_handoff".to_string(),
        serde_json::json!({
            "version": "1",
            "parents": parents,
            "taint_state": joined_taint,
        }),
    );
}

fn make_dispatch_envelope(pending: PendingDispatch, sent_at: time::OffsetDateTime) -> IpcEnvelope {
    IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id: Uuid::new_v4(),
        task_id: Some(pending.task_id),
        attempt_epoch: Some(pending.attempt_epoch),
        traceparent: pending.traceparent,
        sent_at,
        payload: IpcMessage::TaskDispatch {
            task_id: pending.task_id,
            attempt_epoch: pending.attempt_epoch,
            entrypoint: pending.entrypoint,
            input: pending.input,
            checkpoints: pending.checkpoints,
            execution_mode: pending.execution_mode,
            fork_after_step: pending.fork_after_step,
            dependency_outputs: pending.dependency_outputs,
            barrier_results: pending.barrier_results,
            task_token: pending.task_token,
        },
    }
}

/// Phase 1/2/3 OS process supervisor, warm worker pool, and DRR fair-share scheduling loop.
pub struct Supervisor<S: StateStore + ?Sized> {
    store: Arc<S>,
    config: SupervisorConfig,
    active: Arc<Mutex<HashMap<TaskId, ActiveTask>>>,
    workers: Arc<Mutex<HashMap<Uuid, ManagedWorker>>>,
    retries: Arc<Mutex<HashMap<TaskId, u32>>>,
    drr: Arc<Mutex<DrrScheduler>>,
    snapshot: Arc<RwLock<SchedulerSnapshot>>,
    wakeup: Arc<tokio::sync::Notify>,
    backpressure_rejections_total: Arc<AtomicU64>,
    preemptions_total: Arc<AtomicU64>,
    remote_dispatches_total: Arc<AtomicU64>,
    unschedulable_placement_tasks: Arc<AtomicU64>,
    on_step_progress: Option<ProgressHook>,
    remote_dispatcher: Option<Arc<dyn RemoteDispatcher>>,
    clock: Arc<dyn OrbitClock>,
    http_client: reqwest::Client,
}

impl<S: StateStore + ?Sized + 'static> Supervisor<S> {
    pub fn new(store: Arc<S>, config: SupervisorConfig) -> Self {
        let clock = Arc::clone(&config.clock);
        Self {
            store,
            config,
            active: Arc::new(Mutex::new(HashMap::new())),
            workers: Arc::new(Mutex::new(HashMap::new())),
            retries: Arc::new(Mutex::new(HashMap::new())),
            drr: Arc::new(Mutex::new(DrrScheduler::new())),
            snapshot: Arc::new(RwLock::new(SchedulerSnapshot::default())),
            wakeup: Arc::new(tokio::sync::Notify::new()),
            backpressure_rejections_total: Arc::new(AtomicU64::new(0)),
            preemptions_total: Arc::new(AtomicU64::new(0)),
            remote_dispatches_total: Arc::new(AtomicU64::new(0)),
            unschedulable_placement_tasks: Arc::new(AtomicU64::new(0)),
            on_step_progress: None,
            remote_dispatcher: None,
            clock,
            http_client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn OrbitClock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn with_progress_hook(mut self, hook: ProgressHook) -> Self {
        self.on_step_progress = Some(hook);
        self
    }

    #[must_use]
    pub fn with_remote_dispatcher(mut self, dispatcher: Arc<dyn RemoteDispatcher>) -> Self {
        self.remote_dispatcher = Some(dispatcher);
        self
    }

    #[must_use]
    pub fn handle(&self) -> SupervisorHandle<S> {
        SupervisorHandle {
            store: Arc::clone(&self.store),
            active: Arc::clone(&self.active),
            workers: Arc::clone(&self.workers),
            retries: Arc::clone(&self.retries),
            snapshot: Arc::clone(&self.snapshot),
            wakeup: Arc::clone(&self.wakeup),
            cancel_grace: self.config.cancel_grace,
            max_queue_depth: self.config.max_queue_depth,
            backpressure_rejections_total: Arc::clone(&self.backpressure_rejections_total),
            preemptions_total: Arc::clone(&self.preemptions_total),
            remote_dispatches_total: Arc::clone(&self.remote_dispatches_total),
            unschedulable_placement_tasks: Arc::clone(&self.unschedulable_placement_tasks),
            ipc_address: self.config.ipc_address.clone(),
            remote_dispatcher: self.remote_dispatcher.clone(),
            clock: Arc::clone(&self.clock),
        }
    }

    /// Startup crash recovery (`REQ-REC-007`): runs atomic `reconcile_on_startup` in `StateStore`
    /// (marking `in_flight` effects `outcome_unknown` + pausing their tasks, marking remaining
    /// `running` tasks `recovering`, releasing orphaned budget reservations, marking stale workers
    /// `offline`), then validates checkpoints and requeues eligible `recovering` tasks.
    pub async fn recover_on_startup(&self) -> Result<StartupReconciliationReport, StateError> {
        let now = self.clock.now();
        let report = self.store.reconcile_on_startup(now).await?;
        let _ = self.store.reap_expired_and_dead_leases(now).await?;
        let recovering = self
            .store
            .list_tasks_by_state(TaskState::Recovering)
            .await?;
        for stored in recovering {
            let task_id = stored.record.id;
            if let Some(agent) = self
                .store
                .get_agent(stored.record.agent_id, &stored.agent_version)
                .await?
            {
                let cps = self.store.list_checkpoints(task_id).await?;
                let mut valid = true;
                for cp in cps {
                    if let Err(err) =
                        cp.validate_for_resume(agent.checkpoint_schema_version, &cp.payload_digest)
                    {
                        self.store
                            .transition_task(
                                task_id,
                                TaskTransitionTrigger::Failed {
                                    reason: err.to_string(),
                                },
                                None,
                                now,
                            )
                            .await?;
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    continue;
                }
            }
            self.store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::RecoveryReadyToRequeue,
                    None,
                    now,
                )
                .await?;
        }
        Ok(report)
    }

    /// Runs the IPC accept loop and the scheduler/heartbeat-monitor loop until `shutdown` is cancelled.
    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) -> Result<(), StateError> {
        let mut listener = IpcListener::bind(&self.config.ipc_address).map_err(StateError::Io)?;
        info!(ipc_address = %self.config.ipc_address, "orbit-worker IPC listener bound");

        let accept_self = Arc::clone(&self);
        let accept_shutdown = shutdown.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_shutdown.cancelled() => break,
                    res = listener.accept() => {
                        match res {
                            Ok(stream) => {
                                let sup = Arc::clone(&accept_self);
                                tokio::spawn(async move {
                                    if let Err(e) = sup.handle_worker_connection(stream).await {
                                        warn!(error = %e, "worker IPC connection ended with error");
                                    }
                                });
                            }
                            Err(e) => {
                                warn!(error = %e, "IPC accept error");
                                tokio::time::sleep(Duration::from_millis(25)).await;
                            }
                        }
                    }
                }
            }
        });

        // Event-driven wakeup with adaptive idle fallback (eliminates 40 Hz idle DB polling).
        let active_fallback = self.config.tick_interval.max(Duration::from_millis(250));
        let idle_fallback = Duration::from_millis(1000).max(active_fallback);
        let mut current_sleep = active_fallback;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = self.wakeup.notified() => {
                    current_sleep = active_fallback;
                }
                _ = tokio::time::sleep(current_sleep) => {}
            }
            if let Err(e) = self.reap_and_monitor().await {
                warn!(error = %e, "supervisor reap/monitor error");
            }
            if let Err(e) = self.dispatch_tick().await {
                warn!(error = %e, "scheduler dispatch error");
            }
            let has_active = !self.active.lock().await.is_empty();
            let has_workers = !self.workers.lock().await.is_empty();
            current_sleep = if has_active || has_workers {
                active_fallback
            } else {
                (current_sleep * 2).min(idle_fallback)
            };
        }

        // Graceful shutdown: ask warm workers to exit cleanly, then force-kill leftovers.
        let shutdown_txs: Vec<mpsc::Sender<IpcEnvelope>> = {
            let mut wguard = self.workers.lock().await;
            wguard
                .values_mut()
                .filter_map(|w| {
                    w.draining = true;
                    w.outbound_tx.clone()
                })
                .collect()
        };
        let now = self.clock.now();
        for tx in shutdown_txs {
            let env = IpcEnvelope {
                protocol_version: PROTOCOL_VERSION.to_string(),
                request_id: Uuid::new_v4(),
                correlation_id: Uuid::new_v4(),
                task_id: None,
                attempt_epoch: None,
                traceparent: None,
                sent_at: now,
                payload: IpcMessage::WorkerShutdown {
                    reason: "supervisor shutdown".to_string(),
                },
            };
            let _ = tx.send(env).await;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;

        self.active.lock().await.clear();
        let drained: Vec<ManagedWorker> = {
            let mut wguard = self.workers.lock().await;
            wguard.drain().map(|(_, w)| w).collect()
        };
        for mut w in drained {
            if let Some(ref mut c) = w.child {
                if let Ok(None) = c.try_wait() {
                    let _ = c.kill().await;
                    let _ = c.wait().await;
                }
            }
        }
        let _ = accept_task.await;
        Ok(())
    }

    async fn dispatch_tick(&self) -> Result<(), StateError> {
        let now = self.clock.now();
        let _ = self.store.reconcile_dag_and_barriers(now).await?;
        let fairness = self.config.fairness_config();

        // Multi-node Stage 2 remote worker scheduling path (when remote workers are connected).
        if let Some(ref remote) = self.remote_dispatcher {
            let mut remote_nodes = remote.list_remote_nodes().await;
            if !remote_nodes.is_empty() {
                let mut queued = self.store.list_tasks_by_state(TaskState::Queued).await?;
                queued.sort_by(|a, b| {
                    let pa = TaskPriority::from_wire_str(&a.priority);
                    let pb = TaskPriority::from_wire_str(&b.priority);
                    pb.cmp(&pa)
                        .then_with(|| a.record.created_at.cmp(&b.record.created_at))
                        .then_with(|| a.record.id.cmp(&b.record.id))
                });

                let running_tasks = self.store.list_tasks_by_state(TaskState::Running).await?;
                let mut unschedulable: u64 = 0;

                for stored in queued {
                    let task_id = stored.record.id;
                    let Some(agent) = self
                        .store
                        .get_agent(stored.record.agent_id, &stored.agent_version)
                        .await?
                    else {
                        continue;
                    };
                    let runtime_key = normalize_runtime_key(&agent.runtime).to_string();
                    let prio = TaskPriority::from_wire_str(&stored.priority);

                    let has_any_matching_node = remote_nodes.iter().any(|w| {
                        w.max_concurrency > 0
                            && worker_matches_requirements(w, &runtime_key, &stored.required_tags)
                    });
                    if !has_any_matching_node {
                        unschedulable += 1;
                        continue;
                    }

                    let chosen_wid_str =
                        select_best_worker(&remote_nodes, &runtime_key, &stored.required_tags)
                            .map(|w| w.worker_id.clone());

                    let chosen_wid_str = match chosen_wid_str {
                        Some(id) => id,
                        None if self.config.enable_preemption && prio == TaskPriority::Critical => {
                            // Try cooperative preemption of a lower-priority running task without inflight effects (INV-05).
                            let active_remote = remote.remote_active_tasks().await;
                            let mut candidates = Vec::with_capacity(active_remote.len());
                            let mut epoch_by_task = HashMap::new();
                            for (rtid, rwid, repoch, rstarted) in active_remote {
                                let Ok(Some(rtask)) = self.store.get_task(rtid).await else {
                                    continue;
                                };
                                if rtask.record.state != TaskState::Running {
                                    continue;
                                }
                                let has_inflight =
                                    self.store.task_has_inflight_effect(rtid).await?;
                                epoch_by_task.insert(rtid, repoch);
                                candidates.push(RunningTaskCandidate {
                                    task_id: rtid,
                                    worker_id: rwid.to_string(),
                                    priority: TaskPriority::from_wire_str(&rtask.priority),
                                    started_at: rstarted,
                                    has_inflight_effect: has_inflight,
                                });
                            }
                            if let Some(victim) = select_preemption_victim(
                                prio,
                                &runtime_key,
                                &stored.required_tags,
                                &remote_nodes,
                                &candidates,
                            ) {
                                let v_tid = victim.task_id;
                                let v_wid = victim.worker_id.clone();
                                let v_epoch = epoch_by_task[&v_tid];
                                let reason = format!("preempted by critical task {task_id}");
                                let _ = remote.send_preempt(v_tid, v_epoch, reason.clone()).await;

                                // Wait briefly for cooperative TaskPreempted ack.
                                let deadline =
                                    tokio::time::Instant::now() + self.config.preemption_grace;
                                let mut preempted = false;
                                while tokio::time::Instant::now() < deadline {
                                    if let Ok(Some(t)) = self.store.get_task(v_tid).await {
                                        if t.record.state == TaskState::Queued {
                                            preempted = true;
                                            break;
                                        }
                                    }
                                    tokio::time::sleep(Duration::from_millis(15)).await;
                                }
                                if !preempted {
                                    // Atomic store fallback re-verifies epoch & has_inflight_effect == false (INV-05).
                                    if self
                                        .store
                                        .preempt_task(v_tid, v_epoch, &reason, self.clock.now())
                                        .await
                                        .is_ok()
                                    {
                                        preempted = true;
                                    }
                                }
                                if preempted {
                                    self.preemptions_total.fetch_add(1, Ordering::Relaxed);
                                    if let Some(node) =
                                        remote_nodes.iter_mut().find(|n| n.worker_id == v_wid)
                                    {
                                        node.active_tasks = node.active_tasks.saturating_sub(1);
                                    }
                                    v_wid
                                } else {
                                    continue;
                                }
                            } else {
                                continue;
                            }
                        }
                        None => continue,
                    };

                    let Ok(chosen_uuid) = Uuid::parse_str(&chosen_wid_str) else {
                        continue;
                    };

                    let dispatch_now = self.clock.now();
                    let raw_cps = self.store.list_checkpoints(task_id).await?;
                    let cps = raw_cps
                        .into_iter()
                        .map(|c| CheckpointDto {
                            task_id: c.task_id,
                            step_key: c.step_key,
                            attempt_epoch: c.attempt_epoch,
                            schema_version: c.schema_version,
                            kind: c.kind,
                            payload_ref: c.payload_ref,
                            payload_digest: c.payload_digest,
                            request_digest: c.request_digest,
                            cost_nano_usd: c.cost_nano_usd,
                            created_at: c.created_at,
                        })
                        .collect();
                    let running = self
                        .store
                        .transition_task(
                            task_id,
                            TaskTransitionTrigger::Dispatched,
                            None,
                            dispatch_now,
                        )
                        .await?;
                    let dependency_outputs = self.store.get_dependency_outputs(task_id).await?;
                    let barrier_results = self.store.get_barrier_results_for_task(task_id).await?;
                    let tenant_id = self
                        .store
                        .get_task_tenant(task_id)
                        .await?
                        .unwrap_or_default();
                    let task_token = self.config.worker_auth_token.as_deref().map(|secret| {
                        orbit_core::derive_worker_task_token(
                            secret,
                            tenant_id.as_str(),
                            task_id,
                            running.attempt_epoch,
                        )
                    });
                    let mut task_input = stored.input_json;
                    inject_parent_handoff_if_enabled(
                        self.store.as_ref(),
                        task_id,
                        &mut task_input,
                        &dependency_outputs,
                        dispatch_now,
                    )
                    .await;
                    let pending = PendingDispatch {
                        task_id,
                        attempt_epoch: running.attempt_epoch,
                        entrypoint: agent.entrypoint.clone(),
                        input: task_input,
                        checkpoints: cps,
                        execution_mode: stored.execution_mode,
                        fork_after_step: stored.fork_after_step,
                        traceparent: stored.traceparent,
                        dependency_outputs,
                        barrier_results,
                        task_token,
                    };
                    if remote
                        .dispatch_to_worker(
                            chosen_uuid,
                            make_dispatch_envelope(pending, dispatch_now),
                        )
                        .await?
                    {
                        self.remote_dispatches_total.fetch_add(1, Ordering::Relaxed);
                        if let Some(node) = remote_nodes
                            .iter_mut()
                            .find(|n| n.worker_id == chosen_wid_str)
                        {
                            node.active_tasks = node.active_tasks.saturating_add(1);
                        }
                    }
                }

                self.unschedulable_placement_tasks
                    .store(unschedulable, Ordering::Relaxed);
                let mut snap = self.snapshot.write().await;
                snap.active_global = running_tasks.len();
                snap.queued_count = self
                    .store
                    .list_tasks_by_state(TaskState::Queued)
                    .await?
                    .len();
                return Ok(());
            }
        }

        let mut worker_slots = {
            let wguard = self.workers.lock().await;
            let mut slots: Vec<WorkerSlot> = wguard
                .values()
                .filter(|w| {
                    w.warm
                        && !w.draining
                        && w.total_dispatched < self.config.max_tasks_before_recycle
                })
                .filter_map(|w| {
                    let used = w.active_tasks.len() + w.pending_dispatches.len();
                    let free = (w.max_concurrent_tasks as usize).saturating_sub(used);
                    if free > 0 {
                        Some(WorkerSlot {
                            worker_id: Some(w.worker_id),
                            runtime_key: w.runtime_key.clone(),
                            capabilities_tags: w.capabilities_tags.clone(),
                            free_slots: free,
                        })
                    } else {
                        None
                    }
                })
                .collect();
            // Sort connected slots deterministically: fewest excess tags then worker_id
            slots.sort_by(|a, b| {
                a.capabilities_tags
                    .len()
                    .cmp(&b.capabilities_tags.len())
                    .then_with(|| a.worker_id.cmp(&b.worker_id))
            });
            for rt in [
                "mock",
                "python",
                "node",
                "typescript",
                "http_push",
                "webhook",
            ] {
                slots.push(WorkerSlot {
                    worker_id: None,
                    runtime_key: rt.to_string(),
                    capabilities_tags: self.config.worker_tags.clone(),
                    free_slots: fairness.max_global_concurrency,
                });
            }
            slots
        };

        let (dispatches, snap, mut by_id) = {
            let mut drr = self.drr.lock().await;
            select_fair_dispatches(
                &*self.store,
                &mut drr,
                &fairness,
                &mut worker_slots,
                false,
                now,
            )
            .await?
        };
        *self.snapshot.write().await = snap;

        for selected in dispatches {
            let task_id = selected.task_id;
            let Some(stored) = by_id.remove(&task_id) else {
                continue;
            };
            // Avoid double-spawning if active entry hasn't been reaped yet
            if self.active.lock().await.contains_key(&task_id) {
                continue;
            }

            let agent = self
                .store
                .get_agent(stored.record.agent_id, &stored.agent_version)
                .await?
                .ok_or_else(|| StateError::NotFound("agent not found".into()))?;

            let now = self.clock.now();
            let raw_cps = match stored.execution_mode {
                ExecutionMode::Live => self.store.list_checkpoints(task_id).await?,
                ExecutionMode::RecordedReplay => match stored.source_task_id {
                    Some(src_id) => self.store.list_checkpoints(src_id).await?,
                    None => Vec::new(),
                },
                ExecutionMode::HybridFork => {
                    let mut combined = Vec::new();
                    if let (Some(src_id), Some(ref fork_step)) =
                        (stored.source_task_id, &stored.fork_after_step)
                    {
                        let src_cps = self.store.list_checkpoints(src_id).await?;
                        if let Some(fork_idx) = src_cps
                            .iter()
                            .position(|c| c.step_key.as_str() == fork_step.as_str())
                        {
                            combined.extend(src_cps.into_iter().take(fork_idx + 1));
                        } else {
                            let err = CoreError::ReplayForkPointNotFound {
                                step_key: fork_step.clone(),
                            };
                            let _ = self
                                .store
                                .transition_task(
                                    task_id,
                                    TaskTransitionTrigger::Failed {
                                        reason: err.to_string(),
                                    },
                                    None,
                                    now,
                                )
                                .await;
                            continue;
                        }
                    }
                    let own_cps = self.store.list_checkpoints(task_id).await?;
                    combined.extend(own_cps);
                    combined
                }
            };

            let running = self
                .store
                .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
                .await?;

            let cps = raw_cps
                .into_iter()
                .map(|c| CheckpointDto {
                    task_id: c.task_id,
                    step_key: c.step_key,
                    attempt_epoch: c.attempt_epoch,
                    schema_version: c.schema_version,
                    kind: c.kind,
                    payload_ref: c.payload_ref,
                    payload_digest: c.payload_digest,
                    request_digest: c.request_digest,
                    cost_nano_usd: c.cost_nano_usd,
                    created_at: c.created_at,
                })
                .collect();

            let invoke_span = tracing::info_span!(
                "orbit.agent.invoke",
                "gen_ai.operation.name" = "invoke_agent",
                "gen_ai.agent.id" = %agent.agent_id,
                "gen_ai.agent.name" = %agent.name,
                "gen_ai.agent.version" = %agent.version,
                "orbit.workflow_id" = %stored.record.workflow_id,
                "orbit.task_id" = %task_id,
                "orbit.attempt_epoch" = running.attempt_epoch.as_u64(),
                "orbit.execution_mode" = ?stored.execution_mode,
            );
            orbit_observability::attach_traceparent(&invoke_span, stored.traceparent.as_deref());
            let dispatch_traceparent = invoke_span
                .in_scope(orbit_observability::inject_current_traceparent)
                .or(stored.traceparent);

            let dependency_outputs = self.store.get_dependency_outputs(task_id).await?;
            let barrier_results = self.store.get_barrier_results_for_task(task_id).await?;
            let tenant_id = self
                .store
                .get_task_tenant(task_id)
                .await?
                .unwrap_or_default();
            let scoped_task_token = self.config.worker_auth_token.as_deref().map(|secret| {
                orbit_core::derive_worker_task_token(
                    secret,
                    tenant_id.as_str(),
                    task_id,
                    running.attempt_epoch,
                )
            });

            let runtime_key = normalize_runtime_key(&agent.runtime).to_string();
            let mut task_input = stored.input_json;
            inject_parent_handoff_if_enabled(
                self.store.as_ref(),
                task_id,
                &mut task_input,
                &dependency_outputs,
                now,
            )
            .await;
            let pending = PendingDispatch {
                task_id,
                attempt_epoch: running.attempt_epoch,
                entrypoint: agent.entrypoint.clone(),
                input: task_input,
                checkpoints: cps,
                execution_mode: stored.execution_mode,
                fork_after_step: stored.fork_after_step,
                traceparent: dispatch_traceparent,
                dependency_outputs,
                barrier_results,
                task_token: scoped_task_token.clone(),
            };

            if let Some(ref remote) = self.remote_dispatcher {
                if let Some(_remote_wid) = remote
                    .dispatch_task(
                        &runtime_key,
                        &stored.required_tags,
                        make_dispatch_envelope(pending.clone_dispatch(), now),
                    )
                    .await?
                {
                    continue;
                }
            }

            if matches!(runtime_key.as_str(), "http_push" | "webhook") {
                if let Err(err) = validate_http_push_entrypoint(
                    &agent.entrypoint,
                    self.config.allow_local_http_push,
                ) {
                    let _ = self
                        .store
                        .transition_task(
                            task_id,
                            TaskTransitionTrigger::Failed {
                                reason: err.to_string(),
                            },
                            None,
                            now,
                        )
                        .await;
                    continue;
                }

                let payload = serde_json::json!({
                    "task_id": task_id,
                    "workflow_id": stored.record.workflow_id,
                    "agent_id": agent.agent_id,
                    "attempt_epoch": running.attempt_epoch.as_u64(),
                    "input": pending.input,
                    "checkpoints": pending.checkpoints,
                    "control_plane_http_url": self.config.gateway_url,
                    "task_token": pending.task_token,
                });
                let body_bytes = serde_json::to_vec(&payload).unwrap_or_default();
                let sig_secret = self.config.worker_auth_token.as_deref().unwrap_or("");
                let signature = format!(
                    "sha256={}",
                    hmac_sha256_hex(sig_secret.as_bytes(), &body_bytes)
                );

                let client = self.http_client.clone();
                let store = Arc::clone(&self.store);
                let clock = Arc::clone(&self.clock);
                let retries = Arc::clone(&self.retries);
                let max_retries = self.config.max_retries;
                let timeout = self.config.http_push_timeout;
                let entrypoint = agent.entrypoint.clone();
                let epoch = running.attempt_epoch;

                tokio::spawn(async move {
                    let resp_res = client
                        .post(&entrypoint)
                        .timeout(timeout)
                        .header("content-type", "application/json")
                        .header("x-orbit-signature", &signature)
                        .body(body_bytes)
                        .send()
                        .await;

                    let recover_or_fail = |reason: String, retryable: bool| {
                        let store = Arc::clone(&store);
                        let clock = Arc::clone(&clock);
                        let retries = Arc::clone(&retries);
                        async move {
                            let ts = clock.now();
                            if !retryable {
                                let _ = store
                                    .transition_task(
                                        task_id,
                                        TaskTransitionTrigger::Failed { reason },
                                        Some(epoch),
                                        ts,
                                    )
                                    .await;
                                return;
                            }
                            let _ = store
                                .transition_task(
                                    task_id,
                                    TaskTransitionTrigger::RecoveryTriggered {
                                        reason: reason.clone(),
                                    },
                                    Some(epoch),
                                    ts,
                                )
                                .await;
                            let attempt_no = {
                                let mut rg = retries.lock().await;
                                let e = rg.entry(task_id).or_insert(0);
                                *e += 1;
                                *e
                            };
                            if attempt_no <= max_retries {
                                let has_unknown = store
                                    .list_effects_for_task(task_id)
                                    .await
                                    .map(|effs| {
                                        effs.iter()
                                            .any(|e| e.status == EffectStatus::OutcomeUnknown)
                                    })
                                    .unwrap_or(true);
                                if has_unknown {
                                    let _ = store
                                        .transition_task(
                                            task_id,
                                            TaskTransitionTrigger::RecoveryRequiresApproval {
                                                reason:
                                                    "INV-05: OUTCOME_UNKNOWN external effect blocks auto-retry"
                                                        .to_string(),
                                            },
                                            None,
                                            ts,
                                        )
                                        .await;
                                } else {
                                    let _ = store
                                        .transition_task(
                                            task_id,
                                            TaskTransitionTrigger::RecoveryReadyToRequeue,
                                            None,
                                            ts,
                                        )
                                        .await;
                                }
                            } else {
                                let _ = store
                                    .transition_task(
                                        task_id,
                                        TaskTransitionTrigger::Failed {
                                            reason: format!(
                                                "exceeded max_retries ({max_retries}): {reason}"
                                            ),
                                        },
                                        None,
                                        ts,
                                    )
                                    .await;
                            }
                        }
                    };

                    match resp_res {
                        Err(e) => {
                            recover_or_fail(format!("http_push transport error: {e}"), true).await;
                        }
                        Ok(resp) => {
                            let status = resp.status();
                            if status == reqwest::StatusCode::ACCEPTED {
                                // Async serverless execution: worker will call /worker-complete or /worker-fail
                                return;
                            }
                            if status.is_success() {
                                let body_val = resp
                                    .json::<serde_json::Value>()
                                    .await
                                    .unwrap_or_else(|_| serde_json::json!({}));
                                let st_str = body_val
                                    .get("status")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("completed");
                                if st_str.eq_ignore_ascii_case("failed") {
                                    let err_msg = body_val
                                        .get("error")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("http_push worker failed")
                                        .to_string();
                                    let retryable = body_val
                                        .get("retryable")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    recover_or_fail(err_msg, retryable).await;
                                } else {
                                    let output =
                                        body_val.get("output").cloned().unwrap_or(body_val);
                                    let _ = store
                                        .complete_task_fenced(task_id, epoch, output, clock.now())
                                        .await;
                                }
                            } else {
                                let retryable = status.is_server_error()
                                    || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                                let msg = format!("http_push returned HTTP {}", status.as_u16());
                                recover_or_fail(msg, retryable).await;
                            }
                        }
                    }
                });
                continue;
            }

            let warm_eligible = self.config.warm_pool_enabled
                && matches!(
                    runtime_key.as_str(),
                    "mock" | "python" | "node" | "typescript"
                );

            if warm_eligible || selected.target_worker_id.is_some() {
                enum WarmPlacement {
                    Immediate(Uuid, mpsc::Sender<IpcEnvelope>),
                    QueuedPending(Uuid),
                    NeedSpawn,
                }

                let placement = {
                    let mut wguard = self.workers.lock().await;
                    let found_id = if let Some(target_wid) = selected.target_worker_id {
                        wguard
                            .get(&target_wid)
                            .filter(|w| {
                                w.warm
                                    && !w.draining
                                    && w.total_dispatched < self.config.max_tasks_before_recycle
                                    && (w.active_tasks.len() + w.pending_dispatches.len())
                                        < (w.max_concurrent_tasks as usize)
                            })
                            .map(|w| w.worker_id)
                    } else {
                        wguard
                            .iter()
                            .filter(|(_, w)| {
                                w.warm
                                    && !w.draining
                                    && w.runtime_key == runtime_key
                                    && orbit_core::worker_matches_tags(
                                        &w.capabilities_tags,
                                        &stored.required_tags,
                                    )
                                    && w.total_dispatched < self.config.max_tasks_before_recycle
                                    && (w.active_tasks.len() + w.pending_dispatches.len())
                                        < (w.max_concurrent_tasks as usize)
                            })
                            .max_by_key(|(_, w)| (w.outbound_tx.is_some(), w.active_tasks.len()))
                            .map(|(&wid, _)| wid)
                    };

                    if let Some(wid) = found_id {
                        let w = wguard.get_mut(&wid).expect("worker exists");
                        w.active_tasks.insert(task_id, running.attempt_epoch);
                        w.total_dispatched += 1;
                        if w.total_dispatched >= self.config.max_tasks_before_recycle {
                            w.draining = true;
                        }
                        if let Some(ref tx) = w.outbound_tx {
                            WarmPlacement::Immediate(wid, tx.clone())
                        } else {
                            w.pending_dispatches.push(pending.clone_dispatch());
                            WarmPlacement::QueuedPending(wid)
                        }
                    } else {
                        WarmPlacement::NeedSpawn
                    }
                };

                match placement {
                    WarmPlacement::Immediate(wid, tx) => {
                        self.active.lock().await.insert(
                            task_id,
                            ActiveTask {
                                worker_id: wid,
                                attempt_epoch: running.attempt_epoch,
                            },
                        );
                        let env = make_dispatch_envelope(pending, now);
                        if tx.send(env).await.is_err() {
                            // Pipe closed concurrently; mark worker dead and recover its leased tasks
                            let dead_opt = self.workers.lock().await.remove(&wid);
                            let lost = if let Some(mut dead) = dead_opt {
                                if let Some(ref mut c) = dead.child {
                                    let _ = c.kill().await;
                                    let _ = c.wait().await;
                                }
                                dead.active_tasks.keys().copied().collect::<Vec<_>>()
                            } else {
                                vec![task_id]
                            };
                            self.active.lock().await.retain(|t, _| !lost.contains(t));
                            for ltid in lost {
                                let _ = self
                                    .recover_lost_task(ltid, "warm worker IPC pipe closed")
                                    .await;
                            }
                        }
                        continue;
                    }
                    WarmPlacement::QueuedPending(wid) => {
                        self.active.lock().await.insert(
                            task_id,
                            ActiveTask {
                                worker_id: wid,
                                attempt_epoch: running.attempt_epoch,
                            },
                        );
                        continue;
                    }
                    WarmPlacement::NeedSpawn => {}
                }
            }

            let worker_id = Uuid::new_v4();
            let child = match spawn_worker_process(
                &self.config,
                &agent.runtime,
                &agent.entrypoint,
                worker_id,
                task_id,
                running.attempt_epoch,
                warm_eligible,
                if warm_eligible {
                    None
                } else {
                    scoped_task_token.as_deref()
                },
            ) {
                Ok(c) => c,
                Err(e) => {
                    let _ = self
                        .recover_lost_task(task_id, &format!("worker spawn failed: {e}"))
                        .await;
                    return Err(e);
                }
            };
            let pid = child.id().unwrap_or(0);
            let mut active_tasks = HashMap::new();
            active_tasks.insert(task_id, running.attempt_epoch);
            let max_conc = if warm_eligible {
                self.config.max_tasks_per_warm_worker.max(1)
            } else {
                1
            };

            self.workers.lock().await.insert(
                worker_id,
                ManagedWorker {
                    worker_id,
                    runtime_key,
                    warm: warm_eligible,
                    max_concurrent_tasks: max_conc,
                    active_tasks,
                    pending_dispatches: vec![pending],
                    total_dispatched: 1,
                    pid,
                    capabilities_tags: self.config.worker_tags.clone(),
                    outbound_tx: None,
                    child: Some(child),
                    last_heartbeat: std::time::Instant::now(),
                    draining: !warm_eligible,
                },
            );
            self.active.lock().await.insert(
                task_id,
                ActiveTask {
                    worker_id,
                    attempt_epoch: running.attempt_epoch,
                },
            );
        }
        Ok(())
    }

    async fn reap_and_monitor(&self) -> Result<(), StateError> {
        let mut lost_tasks: Vec<(TaskId, &'static str)> = Vec::new();
        let mut offline_workers: Vec<(Uuid, String, u32, Vec<String>)> = Vec::new();
        let now_instant = std::time::Instant::now();

        let mut stale_to_kill: Vec<tokio::process::Child> = Vec::new();
        {
            let mut wguard = self.workers.lock().await;
            let worker_ids: Vec<Uuid> = wguard.keys().copied().collect();
            for wid in worker_ids {
                let mut remove_reason: Option<&'static str> = None;
                let mut expected_clean_drain = false;
                let mut kill_stale = false;
                if let Some(worker) = wguard.get_mut(&wid) {
                    if let Some(ref mut c) = worker.child {
                        if let Ok(Some(status)) = c.try_wait() {
                            if status.success() && worker.draining && worker.active_tasks.is_empty()
                            {
                                expected_clean_drain = true;
                            } else if !status.success() {
                                remove_reason = Some("worker process exited unexpectedly");
                            } else {
                                remove_reason = Some("worker exited before completing task");
                            }
                        } else if now_instant.duration_since(worker.last_heartbeat)
                            > self.config.heartbeat_timeout
                        {
                            kill_stale = true;
                            remove_reason = Some("worker heartbeat lease expired");
                        }
                    } else if now_instant.duration_since(worker.last_heartbeat)
                        > self.config.heartbeat_timeout
                    {
                        remove_reason = Some("external worker heartbeat lease expired");
                    }
                }
                if expected_clean_drain {
                    if let Some(dead) = wguard.remove(&wid) {
                        offline_workers.push((
                            dead.worker_id,
                            dead.runtime_key,
                            dead.pid,
                            dead.capabilities_tags,
                        ));
                    }
                } else if let Some(reason) = remove_reason {
                    if let Some(mut dead) = wguard.remove(&wid) {
                        if kill_stale {
                            if let Some(c) = dead.child.take() {
                                stale_to_kill.push(c);
                            }
                        }
                        offline_workers.push((
                            dead.worker_id,
                            dead.runtime_key,
                            dead.pid,
                            dead.capabilities_tags,
                        ));
                        for tid in dead.active_tasks.keys().copied() {
                            lost_tasks.push((tid, reason));
                        }
                    }
                }
            }
        }
        for mut c in stale_to_kill {
            let _ = c.kill().await;
            let _ = c.wait().await;
        }

        if !lost_tasks.is_empty() {
            let mut aguard = self.active.lock().await;
            for (tid, _) in &lost_tasks {
                aguard.remove(tid);
            }
        }

        let now = self.clock.now();
        for (wid, runtime_key, pid, tags) in offline_workers {
            let _ = self
                .store
                .upsert_worker(wid, &runtime_key, pid, "offline", &tags, now)
                .await;
        }

        for (tid, reason) in lost_tasks {
            if let Some(cur) = self.store.get_task(tid).await? {
                if cur.record.state == TaskState::Running {
                    self.recover_lost_task(tid, reason).await?;
                }
            }
        }
        let _ = self.store.reap_expired_and_dead_leases(now).await?;
        let _ = self.store.reap_expired_messages(now).await?;
        Ok(())
    }

    async fn recover_lost_task(&self, task_id: TaskId, reason: &str) -> Result<(), StateError> {
        let now = self.clock.now();
        let Some(stored) = self.store.get_task(task_id).await? else {
            return Ok(());
        };
        if stored.record.state != TaskState::Running {
            return Ok(());
        }

        self.store
            .transition_task(
                task_id,
                TaskTransitionTrigger::RecoveryTriggered {
                    reason: reason.to_string(),
                },
                None,
                now,
            )
            .await?;

        // Invariant 5: Check for InFlight effects -> transition to OutcomeUnknown and PAUSE
        let effects = self.store.list_effects_for_task(task_id).await?;
        let mut has_unknown_effect = false;
        for eff in effects {
            if eff.status == EffectStatus::InFlight {
                self.store
                    .transition_effect(
                        eff.effect_id,
                        None,
                        EffectTransition::MarkOutcomeUnknown,
                        now,
                    )
                    .await?;
                has_unknown_effect = true;
            } else if eff.status == EffectStatus::OutcomeUnknown {
                has_unknown_effect = true;
            }
        }

        if has_unknown_effect {
            self.store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::RecoveryRequiresApproval {
                        reason: "unreconciled outcome_unknown external effect".to_string(),
                    },
                    None,
                    now,
                )
                .await?;
            return Ok(());
        }

        // Validate checkpoint schema compatibility before requeueing
        if let Some(agent) = self
            .store
            .get_agent(stored.record.agent_id, &stored.agent_version)
            .await?
        {
            let cps = self.store.list_checkpoints(task_id).await?;
            for cp in cps {
                if let Err(err) =
                    cp.validate_for_resume(agent.checkpoint_schema_version, &cp.payload_digest)
                {
                    self.store
                        .transition_task(
                            task_id,
                            TaskTransitionTrigger::Failed {
                                reason: err.to_string(),
                            },
                            None,
                            now,
                        )
                        .await?;
                    return Ok(());
                }
            }
        }

        let mut retries = self.retries.lock().await;
        let count = retries.entry(task_id).or_insert(0);
        if *count < self.config.max_retries {
            *count += 1;
            drop(retries);
            self.store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::RecoveryReadyToRequeue,
                    None,
                    now,
                )
                .await?;
        } else {
            drop(retries);
            self.store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::Failed {
                        reason: format!("exceeded max_retries ({})", self.config.max_retries),
                    },
                    None,
                    now,
                )
                .await?;
        }

        Ok(())
    }

    async fn handle_worker_connection<T>(&self, stream: T) -> Result<(), StateError>
    where
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let (out_tx, mut out_rx) = mpsc::channel::<IpcEnvelope>(128);
        let mut conn_worker_id: Option<Uuid> = None;

        let writer_task = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if write_frame(&mut writer, &msg).await.is_err() {
                    break;
                }
            }
        });

        while let Ok(env) = read_frame(&mut reader).await {
            let now = self.clock.now();
            let req_id = env.request_id;
            let corr_id = env.correlation_id;

            let reply = match env.payload {
                IpcMessage::WorkerRegister {
                    worker_id,
                    runtime,
                    pid,
                    max_concurrent_tasks,
                    capabilities_tags,
                    ..
                } => {
                    conn_worker_id = Some(worker_id);
                    let rt_key = normalize_runtime_key(&runtime).to_string();
                    self.store
                        .upsert_worker(worker_id, &runtime, pid, "healthy", &capabilities_tags, now)
                        .await?;

                    // Send Ack for WorkerRegister first, then flush pending dispatches
                    let ack = ack_envelope(req_id, corr_id, env.task_id, env.attempt_epoch, now);
                    let _ = out_tx.send(ack).await;

                    let pending_list = {
                        let mut wguard = self.workers.lock().await;
                        if let Some(w) = wguard.get_mut(&worker_id) {
                            w.outbound_tx = Some(out_tx.clone());
                            w.last_heartbeat = std::time::Instant::now();
                            if !capabilities_tags.is_empty() {
                                w.capabilities_tags = capabilities_tags;
                            }
                            if w.warm && max_concurrent_tasks > 0 {
                                w.max_concurrent_tasks =
                                    w.max_concurrent_tasks.min(max_concurrent_tasks).max(1);
                            }
                            std::mem::take(&mut w.pending_dispatches)
                        } else {
                            // Externally-launched warm worker connecting directly to IPC listener
                            wguard.insert(
                                worker_id,
                                ManagedWorker {
                                    worker_id,
                                    runtime_key: rt_key,
                                    warm: true,
                                    max_concurrent_tasks: max_concurrent_tasks.max(1),
                                    active_tasks: HashMap::new(),
                                    pending_dispatches: Vec::new(),
                                    total_dispatched: 0,
                                    pid,
                                    capabilities_tags,
                                    outbound_tx: Some(out_tx.clone()),
                                    child: None,
                                    last_heartbeat: std::time::Instant::now(),
                                    draining: false,
                                },
                            );
                            Vec::new()
                        }
                    };
                    for pending in pending_list {
                        let dispatch = make_dispatch_envelope(pending, now);
                        let _ = out_tx.send(dispatch).await;
                    }
                    continue;
                }
                IpcMessage::WorkerHeartbeat {
                    worker_id,
                    active_tasks: _,
                } => {
                    self.store.heartbeat_worker(worker_id, now).await?;
                    let mut wguard = self.workers.lock().await;
                    if let Some(w) = wguard.get_mut(&worker_id) {
                        w.last_heartbeat = std::time::Instant::now();
                    }
                    ack_envelope(req_id, corr_id, env.task_id, env.attempt_epoch, now)
                }
                IpcMessage::CheckpointCommit {
                    step_key,
                    schema_version,
                    kind,
                    payload_ref,
                    payload_digest,
                    request_digest,
                    cost_nano_usd,
                } => match (env.task_id, env.attempt_epoch) {
                    (Some(task_id), Some(epoch)) => {
                        let cp = CheckpointRecord {
                            task_id,
                            step_key,
                            attempt_epoch: epoch,
                            schema_version,
                            kind,
                            payload_ref,
                            payload_digest,
                            request_digest,
                            cost_nano_usd,
                            created_at: now,
                        };
                        match self.store.commit_checkpoint(&cp, now).await {
                            Ok(()) => {
                                if cp.kind == CheckpointKind::Step {
                                    if let Some(ref hook) = self.on_step_progress {
                                        hook(task_id);
                                    }
                                }
                                ack_envelope(req_id, corr_id, Some(task_id), Some(epoch), now)
                            }
                            Err(e) => {
                                err_envelope(req_id, corr_id, Some(task_id), Some(epoch), &e, now)
                            }
                        }
                    }
                    _ => err_envelope(
                        req_id,
                        corr_id,
                        env.task_id,
                        env.attempt_epoch,
                        &StateError::NotFound("missing task_id or attempt_epoch".into()),
                        now,
                    ),
                },
                IpcMessage::EffectBegin {
                    effect_id,
                    capability,
                    idempotency_key,
                    request_digest,
                } => match (env.task_id, env.attempt_epoch) {
                    (Some(task_id), Some(epoch)) => {
                        let rec = EffectRecord::new(
                            effect_id,
                            task_id,
                            epoch,
                            capability,
                            idempotency_key,
                            request_digest,
                            now,
                        );
                        match self.store.begin_effect(&rec, now).await {
                            Ok(_) => ack_envelope(req_id, corr_id, Some(task_id), Some(epoch), now),
                            Err(e) => {
                                err_envelope(req_id, corr_id, Some(task_id), Some(epoch), &e, now)
                            }
                        }
                    }
                    _ => err_envelope(
                        req_id,
                        corr_id,
                        env.task_id,
                        env.attempt_epoch,
                        &StateError::NotFound("missing task_id or attempt_epoch".into()),
                        now,
                    ),
                },
                IpcMessage::EffectComplete {
                    effect_id,
                    outcome,
                    receipt_ref,
                } => {
                    let trigger = match outcome {
                        EffectOutcomeKind::Succeeded => EffectTransition::MarkSucceeded {
                            receipt_ref: receipt_ref.or_else(|| {
                                Some(PayloadRef::Inline {
                                    media_type: "application/json".into(),
                                    body: "{}".into(),
                                })
                            }),
                        },
                        EffectOutcomeKind::FailedSafe => EffectTransition::MarkFailedSafe,
                        EffectOutcomeKind::OutcomeUnknown => EffectTransition::MarkOutcomeUnknown,
                    };
                    match self
                        .store
                        .transition_effect(effect_id, env.attempt_epoch, trigger, now)
                        .await
                    {
                        Ok(_) => ack_envelope(req_id, corr_id, env.task_id, env.attempt_epoch, now),
                        Err(e) => {
                            err_envelope(req_id, corr_id, env.task_id, env.attempt_epoch, &e, now)
                        }
                    }
                }
                IpcMessage::TaskComplete { output } => match (env.task_id, env.attempt_epoch) {
                    (Some(task_id), Some(epoch)) => {
                        match self
                            .store
                            .complete_task_fenced(task_id, epoch, output, now)
                            .await
                        {
                            Ok(_) => {
                                self.finish_task_lease(conn_worker_id, task_id, &out_tx, now)
                                    .await;
                                let _ = self.store.reconcile_dag_and_barriers(now).await;
                                ack_envelope(req_id, corr_id, Some(task_id), Some(epoch), now)
                            }
                            Err(e) => {
                                self.release_lease_if_matching_non_stale(
                                    conn_worker_id,
                                    task_id,
                                    epoch,
                                    &e,
                                    &out_tx,
                                    now,
                                )
                                .await;
                                err_envelope(req_id, corr_id, Some(task_id), Some(epoch), &e, now)
                            }
                        }
                    }
                    _ => err_envelope(
                        req_id,
                        corr_id,
                        env.task_id,
                        env.attempt_epoch,
                        &StateError::NotFound("missing task_id or attempt_epoch".into()),
                        now,
                    ),
                },
                IpcMessage::TaskWaitSync {
                    task_id,
                    attempt_epoch,
                    barrier_id,
                } => {
                    if let Ok(Some(cur)) = self.store.get_task(task_id).await {
                        if let Err(e) = cur.record.verify_epoch(attempt_epoch) {
                            let st_err = StateError::Core(e);
                            let _ = out_tx
                                .send(err_envelope(
                                    req_id,
                                    corr_id,
                                    Some(task_id),
                                    Some(attempt_epoch),
                                    &st_err,
                                    now,
                                ))
                                .await;
                            continue;
                        }
                        if cur.record.state == TaskState::Running {
                            let _ = self
                                .store
                                .transition_task(
                                    task_id,
                                    TaskTransitionTrigger::BlockedOnSync {
                                        reason: format!("waiting on barrier {barrier_id}"),
                                    },
                                    Some(attempt_epoch),
                                    now,
                                )
                                .await;
                        }
                    }
                    self.finish_task_lease(conn_worker_id, task_id, &out_tx, now)
                        .await;
                    let _ = self.store.reconcile_dag_and_barriers(now).await;
                    ack_envelope(req_id, corr_id, Some(task_id), Some(attempt_epoch), now)
                }
                IpcMessage::TaskFail { message, .. } => match (env.task_id, env.attempt_epoch) {
                    (Some(task_id), Some(epoch)) => {
                        match self
                            .store
                            .apply_task_failure_supervision(task_id, Some(epoch), message, now)
                            .await
                        {
                            Ok(_) => {
                                self.finish_task_lease(conn_worker_id, task_id, &out_tx, now)
                                    .await;
                                let _ = self.store.reconcile_dag_and_barriers(now).await;
                                ack_envelope(req_id, corr_id, Some(task_id), Some(epoch), now)
                            }
                            Err(e) => {
                                self.release_lease_if_matching_non_stale(
                                    conn_worker_id,
                                    task_id,
                                    epoch,
                                    &e,
                                    &out_tx,
                                    now,
                                )
                                .await;
                                err_envelope(req_id, corr_id, Some(task_id), Some(epoch), &e, now)
                            }
                        }
                    }
                    _ => err_envelope(
                        req_id,
                        corr_id,
                        env.task_id,
                        env.attempt_epoch,
                        &StateError::NotFound("missing task_id or attempt_epoch".into()),
                        now,
                    ),
                },
                _ => ack_envelope(req_id, corr_id, env.task_id, env.attempt_epoch, now),
            };

            let _ = out_tx.send(reply).await;
        }

        // Connection closed: clean up worker if still registered and recover ONLY its leased tasks
        if let Some(wid) = conn_worker_id {
            let removed = self.workers.lock().await.remove(&wid);
            if let Some(mut dead) = removed {
                let now = self.clock.now();
                let _ = self
                    .store
                    .upsert_worker(
                        dead.worker_id,
                        &dead.runtime_key,
                        dead.pid,
                        "offline",
                        &dead.capabilities_tags,
                        now,
                    )
                    .await;
                if let Some(ref mut c) = dead.child {
                    if let Ok(None) = c.try_wait() {
                        if !dead.draining {
                            let _ = c.kill().await;
                            let _ = c.wait().await;
                        }
                    }
                }
                let lost: Vec<TaskId> = dead.active_tasks.keys().copied().collect();
                if !lost.is_empty() {
                    let mut aguard = self.active.lock().await;
                    for tid in &lost {
                        aguard.remove(tid);
                    }
                    drop(aguard);
                    for tid in lost {
                        if let Ok(Some(cur)) = self.store.get_task(tid).await {
                            if cur.record.state == TaskState::Running {
                                let _ = self
                                    .recover_lost_task(tid, "worker IPC connection closed")
                                    .await;
                            }
                        }
                    }
                }
            }
        }

        drop(out_tx);
        let _ = writer_task.await;
        Ok(())
    }

    async fn release_lease_if_matching_non_stale(
        &self,
        conn_worker_id: Option<Uuid>,
        task_id: TaskId,
        epoch: AttemptEpoch,
        err: &StateError,
        out_tx: &mpsc::Sender<IpcEnvelope>,
        now: time::OffsetDateTime,
    ) {
        if matches!(err, StateError::Core(CoreError::StaleEpoch { .. })) {
            return;
        }
        let matches_active = self
            .active
            .lock()
            .await
            .get(&task_id)
            .is_some_and(|a| a.attempt_epoch == epoch);
        if matches_active {
            self.finish_task_lease(conn_worker_id, task_id, out_tx, now)
                .await;
        }
    }

    async fn finish_task_lease(
        &self,
        conn_worker_id: Option<Uuid>,
        task_id: TaskId,
        out_tx: &mpsc::Sender<IpcEnvelope>,
        now: time::OffsetDateTime,
    ) {
        self.active.lock().await.remove(&task_id);
        self.retries.lock().await.remove(&task_id);
        let Some(wid) = conn_worker_id else {
            self.wakeup.notify_one();
            return;
        };
        let send_shutdown = {
            let mut wguard = self.workers.lock().await;
            if let Some(w) = wguard.get_mut(&wid) {
                w.active_tasks.remove(&task_id);
                w.last_heartbeat = std::time::Instant::now();
                w.warm && w.draining && w.active_tasks.is_empty() && w.pending_dispatches.is_empty()
            } else {
                false
            }
        };
        self.wakeup.notify_one();
        if send_shutdown {
            let shutdown_env = IpcEnvelope {
                protocol_version: PROTOCOL_VERSION.to_string(),
                request_id: Uuid::new_v4(),
                correlation_id: Uuid::new_v4(),
                task_id: None,
                attempt_epoch: None,
                traceparent: None,
                sent_at: now,
                payload: IpcMessage::WorkerShutdown {
                    reason: "recycle limit reached".to_string(),
                },
            };
            let _ = out_tx.send(shutdown_env).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_worker_process(
    config: &SupervisorConfig,
    runtime: &str,
    entrypoint: &str,
    worker_id: Uuid,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    warm: bool,
    scoped_task_token: Option<&str>,
) -> Result<Child, StateError> {
    let max_conc_str = config.max_tasks_per_warm_worker.max(1).to_string();
    let mut cmd = match runtime {
        "mock" | "rust-mock" => {
            let mut c = Command::new(&config.worker_bin);
            if warm {
                c.args(["--warm", "--max-concurrent", &max_conc_str]);
            }
            c
        }
        "python" => {
            let mut c = Command::new(&config.python_bin);
            if warm {
                c.args([
                    "-m",
                    "orbit_sdk.worker_runner",
                    "--warm",
                    "--max-concurrent",
                    &max_conc_str,
                ]);
            } else {
                c.args(["-m", "orbit_sdk.worker_runner", "--entrypoint", entrypoint]);
            }
            c
        }
        "node" | "typescript" => {
            let mut c = Command::new(&config.node_bin);
            c.arg(&config.node_runner_path);
            if warm {
                c.args(["--warm", "--max-concurrent", &max_conc_str]);
            } else {
                c.args(["--entrypoint", entrypoint]);
            }
            c
        }
        other => {
            return Err(StateError::NotFound(format!(
                "unsupported worker runtime '{other}'"
            )));
        }
    };

    // Strict Secret Vault Isolation (REQ-SEC-003): clear inherited env and whitelist only safe OS vars.
    cmd.env_clear();
    for key in SAFE_ENV_VARS {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("ORBIT_IPC_ADDR", &config.ipc_address)
        .env("ORBIT_WORKER_ID", worker_id.to_string())
        .env("ORBIT_RUNTIME", runtime);
    if !warm {
        cmd.env("ORBIT_TASK_ID", task_id.as_uuid().to_string())
            .env("ORBIT_ATTEMPT_EPOCH", attempt_epoch.as_u64().to_string());
        if let Some(tok) = scoped_task_token {
            cmd.env("ORBIT_TASK_TOKEN", tok);
        }
    }
    if let Some(gw) = &config.gateway_url {
        cmd.env("ORBIT_GATEWAY_URL", gw);
    }
    if !config.worker_tags.is_empty() {
        cmd.env("ORBIT_WORKER_TAGS", config.worker_tags.join(","));
    }

    Ok(cmd.spawn()?)
}

fn ack_envelope(
    acked_request_id: Uuid,
    correlation_id: Uuid,
    task_id: Option<TaskId>,
    attempt_epoch: Option<AttemptEpoch>,
    now: time::OffsetDateTime,
) -> IpcEnvelope {
    IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id,
        task_id,
        attempt_epoch,
        traceparent: None,
        sent_at: now,
        payload: IpcMessage::Ack { acked_request_id },
    }
}

fn err_envelope(
    _request_id: Uuid,
    correlation_id: Uuid,
    task_id: Option<TaskId>,
    attempt_epoch: Option<AttemptEpoch>,
    err: &StateError,
    now: time::OffsetDateTime,
) -> IpcEnvelope {
    let api_err = match err {
        StateError::Core(core_err) => ApiErrorResponse::from_core(core_err, Some(correlation_id)),
        other => ApiErrorResponse::new(
            "STATE_ERROR",
            other.to_string(),
            false,
            Some(correlation_id),
        ),
    };
    IpcEnvelope {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: Uuid::new_v4(),
        correlation_id,
        task_id,
        attempt_epoch,
        traceparent: None,
        sent_at: now,
        payload: IpcMessage::Error { error: api_err },
    }
}
