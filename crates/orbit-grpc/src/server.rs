//! Stage 2 gRPC server (`OrbitWorkerService`) & `RemoteWorkerRegistry`.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    worker_matches_requirements, AttemptEpoch, Capability, CheckpointKind, CheckpointRecord,
    ContentDigest, CoreError, EffectId, EffectRecord, EffectStatus, EffectTransition, PayloadRef,
    StepKey, TaskId, TaskState, TaskTransitionTrigger, WorkerNodeDescriptor,
};
use orbit_protocol::ipc_v1::{IpcEnvelope, IpcMessage, PROTOCOL_VERSION};
use orbit_state::{StateError, StateStore, WorkerRegistrationParams, WorkerTelemetryUpdate};
use orbit_worker::RemoteDispatcher;
use time::OffsetDateTime;
use tokio::sync::{mpsc, Mutex};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

use crate::auth::{check_bearer_auth, BearerAuthConfig};
use crate::pb;
use crate::pb::orbit_worker_service_server::{OrbitWorkerService, OrbitWorkerServiceServer};
use crate::tls::ServerTlsConfig;
use crate::{GrpcError, DEFAULT_MAX_GRPC_FRAME_BYTES};

/// Default remote worker heartbeat timeout (15 seconds).
pub const DEFAULT_REMOTE_HEARTBEAT_TIMEOUT_MS: u64 = 15_000;

type KernelFrameStream =
    Pin<Box<dyn Stream<Item = Result<pb::KernelToWorkerFrame, Status>> + Send>>;

#[derive(Debug, Clone)]
pub struct GrpcServerConfig {
    pub bind_addr: SocketAddr,
    pub tls: Option<ServerTlsConfig>,
    pub bearer_auth: Option<BearerAuthConfig>,
    pub max_frame_bytes: usize,
    pub heartbeat_timeout_ms: u64,
}

impl Default for GrpcServerConfig {
    fn default() -> Self {
        let heartbeat_timeout_ms = std::env::var("ORBIT_REMOTE_HEARTBEAT_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_REMOTE_HEARTBEAT_TIMEOUT_MS);
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 50051)),
            tls: None,
            bearer_auth: None,
            max_frame_bytes: DEFAULT_MAX_GRPC_FRAME_BYTES,
            heartbeat_timeout_ms,
        }
    }
}

struct ConnectedRemoteWorker {
    runtime: String,
    labels: BTreeMap<String, String>,
    capabilities_tags: Vec<String>,
    max_concurrent_tasks: u32,
    active_tasks: HashMap<TaskId, (AttemptEpoch, OffsetDateTime)>,
    cpu_load_pct: Option<f32>,
    memory_rss_bytes: Option<u64>,
    draining: bool,
    last_heartbeat_at: OffsetDateTime,
    tx: mpsc::Sender<Result<pb::KernelToWorkerFrame, Status>>,
}

/// Registry of connected Stage 2 remote gRPC workers implementing [`RemoteDispatcher`].
pub struct RemoteWorkerRegistry {
    store: Arc<dyn StateStore>,
    workers: Arc<Mutex<HashMap<Uuid, ConnectedRemoteWorker>>>,
    task_owners: Arc<Mutex<HashMap<TaskId, (Uuid, AttemptEpoch)>>>,
    max_frame_bytes: usize,
}

impl RemoteWorkerRegistry {
    #[must_use]
    pub fn new(store: Arc<dyn StateStore>, max_frame_bytes: usize) -> Self {
        Self {
            store,
            workers: Arc::new(Mutex::new(HashMap::new())),
            task_owners: Arc::new(Mutex::new(HashMap::new())),
            max_frame_bytes,
        }
    }

    pub async fn connected_worker_ids(&self) -> Vec<Uuid> {
        self.workers.lock().await.keys().copied().collect()
    }

    /// Scans connected remote workers and evicts any whose `last_heartbeat_at` exceeds `timeout_ms`.
    pub async fn reap_stale_workers(&self, timeout_ms: u64) -> usize {
        let now = OffsetDateTime::now_utc();
        let stale_ids: Vec<Uuid> = {
            let guard = self.workers.lock().await;
            guard
                .iter()
                .filter(|(_, w)| {
                    (now - w.last_heartbeat_at).whole_milliseconds() > i128::from(timeout_ms)
                })
                .map(|(id, _)| *id)
                .collect()
        };
        let count = stale_ids.len();
        for wid in stale_ids {
            tracing::warn!(%wid, timeout_ms, "remote worker heartbeat timed out; reaping");
            self.handle_worker_disconnect(wid).await;
        }
        count
    }

    async fn register_worker_stream(
        &self,
        reg: pb::WorkerRegister,
        tx: mpsc::Sender<Result<pb::KernelToWorkerFrame, Status>>,
    ) -> Result<Uuid, Status> {
        let worker_id = Uuid::parse_str(&reg.worker_id)
            .map_err(|e| Status::invalid_argument(format!("invalid worker_id UUID: {e}")))?;
        let now = OffsetDateTime::now_utc();
        let max_conc = reg.max_concurrent_tasks.max(1);
        let labels: BTreeMap<String, String> = reg.labels.into_iter().collect();
        let hostname = if reg.hostname.is_empty() {
            None
        } else {
            Some(reg.hostname)
        };

        self.store
            .upsert_worker_full(&WorkerRegistrationParams {
                worker_id,
                runtime: reg.runtime.clone(),
                pid: reg.pid,
                status: "online".to_string(),
                capabilities_tags: reg.capabilities_tags.clone(),
                is_remote: true,
                hostname: hostname.clone(),
                labels: labels.clone(),
                max_concurrency: max_conc,
                active_tasks: 0,
                cpu_load_pct: None,
                memory_rss_bytes: None,
                draining: false,
                now,
            })
            .await
            .map_err(|e| Status::internal(e.to_string()))?;

        let entry = ConnectedRemoteWorker {
            runtime: reg.runtime.to_ascii_lowercase(),
            labels,
            capabilities_tags: reg.capabilities_tags,
            max_concurrent_tasks: max_conc,
            active_tasks: HashMap::new(),
            cpu_load_pct: None,
            memory_rss_bytes: None,
            draining: false,
            last_heartbeat_at: now,
            tx,
        };
        self.workers.lock().await.insert(worker_id, entry);
        tracing::info!(%worker_id, "remote gRPC worker registered");
        Ok(worker_id)
    }

    async fn handle_worker_disconnect(&self, worker_id: Uuid) {
        let orphaned_tasks: Vec<TaskId> = {
            let mut guard = self.workers.lock().await;
            match guard.remove(&worker_id) {
                Some(w) => w.active_tasks.into_keys().collect(),
                None => return,
            }
        };

        let now = OffsetDateTime::now_utc();
        let _ = self
            .store
            .upsert_worker_full(&WorkerRegistrationParams {
                worker_id,
                runtime: "remote".to_string(),
                pid: 0,
                status: "offline".to_string(),
                capabilities_tags: Vec::new(),
                is_remote: true,
                hostname: None,
                labels: BTreeMap::new(),
                max_concurrency: 1,
                active_tasks: 0,
                cpu_load_pct: None,
                memory_rss_bytes: None,
                draining: false,
                now,
            })
            .await;

        let mut owners = self.task_owners.lock().await;
        for tid in &orphaned_tasks {
            owners.remove(tid);
        }
        drop(owners);

        for task_id in orphaned_tasks {
            let Ok(Some(stored)) = self.store.get_task(task_id).await else {
                continue;
            };
            if stored.record.state != TaskState::Running {
                continue;
            }
            let epoch = stored.record.attempt_epoch;
            let effects = self
                .store
                .list_effects_for_task(task_id)
                .await
                .unwrap_or_default();
            let mut has_unknown = false;
            for eff in effects {
                if eff.status == EffectStatus::InFlight {
                    let _ = self
                        .store
                        .transition_effect(
                            eff.effect_id,
                            Some(epoch),
                            EffectTransition::MarkOutcomeUnknown,
                            now,
                        )
                        .await;
                    has_unknown = true;
                } else if eff.status == EffectStatus::OutcomeUnknown {
                    has_unknown = true;
                }
            }

            if self
                .store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::RecoveryTriggered {
                        reason: format!("remote worker {worker_id} disconnected"),
                    },
                    Some(epoch),
                    now,
                )
                .await
                .is_ok()
            {
                let next_trigger = if has_unknown {
                    TaskTransitionTrigger::RecoveryRequiresApproval {
                        reason: "in-flight side effect became outcome_unknown on remote disconnect"
                            .to_string(),
                    }
                } else {
                    TaskTransitionTrigger::RecoveryReadyToRequeue
                };
                let _ = self
                    .store
                    .transition_task(task_id, next_trigger, Some(epoch), now)
                    .await;
            }
        }
        tracing::warn!(%worker_id, "remote gRPC worker disconnected and reconciled");
    }

    async fn release_task_slot(&self, worker_id: Uuid, task_id: TaskId) {
        let mut active_count = None;
        if let Some(w) = self.workers.lock().await.get_mut(&worker_id) {
            w.active_tasks.remove(&task_id);
            active_count = Some(w.active_tasks.len() as u32);
        }
        self.task_owners.lock().await.remove(&task_id);
        if let Some(cnt) = active_count {
            let _ = self
                .store
                .update_worker_heartbeat(
                    worker_id,
                    &WorkerTelemetryUpdate {
                        active_tasks: cnt,
                        cpu_load_pct: None,
                        memory_rss_bytes: None,
                    },
                    OffsetDateTime::now_utc(),
                )
                .await;
        }
    }

    async fn process_frame(
        &self,
        connected_worker_id: &mut Option<Uuid>,
        frame: pb::WorkerToKernelFrame,
        tx: &mpsc::Sender<Result<pb::KernelToWorkerFrame, Status>>,
    ) {
        let now = OffsetDateTime::now_utc();
        let req_id = frame.request_id.clone();
        let corr_id = frame.correlation_id.clone();
        let task_id_str = frame.task_id.clone();
        let frame_epoch = AttemptEpoch::new(frame.attempt_epoch);

        let Some(payload) = frame.payload else {
            let _ = tx
                .send(Ok(make_error_frame(
                    &req_id,
                    &corr_id,
                    &task_id_str,
                    frame.attempt_epoch,
                    "INVALID_FRAME",
                    "missing payload in WorkerToKernelFrame",
                    false,
                )))
                .await;
            return;
        };

        match payload {
            pb::worker_to_kernel_frame::Payload::Register(reg) => {
                match self.register_worker_stream(reg, tx.clone()).await {
                    Ok(wid) => {
                        *connected_worker_id = Some(wid);
                        let _ = tx
                            .send(Ok(make_ack_frame(
                                &req_id,
                                &corr_id,
                                &task_id_str,
                                frame.attempt_epoch,
                            )))
                            .await;
                    }
                    Err(st) => {
                        let _ = tx
                            .send(Ok(make_error_frame(
                                &req_id,
                                &corr_id,
                                &task_id_str,
                                frame.attempt_epoch,
                                "REGISTER_FAILED",
                                st.message(),
                                false,
                            )))
                            .await;
                    }
                }
            }
            pb::worker_to_kernel_frame::Payload::Heartbeat(hb) => {
                if let Ok(wid) = Uuid::parse_str(&hb.worker_id) {
                    let cpu = if hb.has_cpu_load {
                        Some(hb.cpu_load_pct)
                    } else {
                        None
                    };
                    let mem = if hb.memory_rss_bytes > 0 {
                        Some(hb.memory_rss_bytes)
                    } else {
                        None
                    };
                    let active_tasks = {
                        let mut guard = self.workers.lock().await;
                        if let Some(w) = guard.get_mut(&wid) {
                            w.last_heartbeat_at = now;
                            w.cpu_load_pct = cpu.or(w.cpu_load_pct);
                            w.memory_rss_bytes = mem.or(w.memory_rss_bytes);
                            w.active_tasks.len() as u32
                        } else {
                            hb.active_tasks
                        }
                    };
                    let _ = self
                        .store
                        .update_worker_heartbeat(
                            wid,
                            &WorkerTelemetryUpdate {
                                active_tasks,
                                cpu_load_pct: cpu,
                                memory_rss_bytes: mem,
                            },
                            now,
                        )
                        .await;
                }
                let _ = tx
                    .send(Ok(make_ack_frame(
                        &req_id,
                        &corr_id,
                        &task_id_str,
                        frame.attempt_epoch,
                    )))
                    .await;
            }
            pb::worker_to_kernel_frame::Payload::CheckpointCommit(cp) => {
                let res = self.handle_checkpoint_commit(cp, now).await;
                send_result_frame(
                    tx,
                    &req_id,
                    &corr_id,
                    &task_id_str,
                    frame.attempt_epoch,
                    res,
                )
                .await;
            }
            pb::worker_to_kernel_frame::Payload::EffectBegin(eb) => {
                let res = self.handle_effect_begin(eb, now).await;
                send_result_frame(
                    tx,
                    &req_id,
                    &corr_id,
                    &task_id_str,
                    frame.attempt_epoch,
                    res,
                )
                .await;
            }
            pb::worker_to_kernel_frame::Payload::EffectComplete(ec) => {
                let res = self.handle_effect_complete(ec, now).await;
                send_result_frame(
                    tx,
                    &req_id,
                    &corr_id,
                    &task_id_str,
                    frame.attempt_epoch,
                    res,
                )
                .await;
            }
            pb::worker_to_kernel_frame::Payload::TaskPreempted(_) => {
                let Ok(tid_uuid) = Uuid::parse_str(&task_id_str) else {
                    return;
                };
                let task_id = TaskId::from_uuid(tid_uuid);
                if let Some(wid) = *connected_worker_id {
                    self.release_task_slot(wid, task_id).await;
                }
                let res = self
                    .store
                    .preempt_task(task_id, frame_epoch, "cooperative worker preemption", now)
                    .await;
                match res {
                    Ok(_) => {
                        let _ = tx
                            .send(Ok(make_ack_frame(
                                &req_id,
                                &corr_id,
                                &task_id_str,
                                frame.attempt_epoch,
                            )))
                            .await;
                    }
                    Err(e) => {
                        send_state_err(
                            tx,
                            &req_id,
                            &corr_id,
                            &task_id_str,
                            frame.attempt_epoch,
                            &e,
                        )
                        .await;
                    }
                }
            }
            pb::worker_to_kernel_frame::Payload::TaskComplete(tc) => {
                let Ok(tid_uuid) = Uuid::parse_str(&tc.task_id) else {
                    let _ = tx
                        .send(Ok(make_error_frame(
                            &req_id,
                            &corr_id,
                            &task_id_str,
                            frame.attempt_epoch,
                            "INVALID_IDENTIFIER",
                            "invalid task_id UUID",
                            false,
                        )))
                        .await;
                    return;
                };
                let task_id = TaskId::from_uuid(tid_uuid);
                let epoch = AttemptEpoch::new(tc.attempt_epoch);
                let output: serde_json::Value =
                    serde_json::from_str(&tc.output_json).unwrap_or(serde_json::json!({}));

                let res = self
                    .store
                    .complete_task_fenced(task_id, epoch, output, now)
                    .await;
                match res {
                    Ok(_) => {
                        if let Some(wid) = *connected_worker_id {
                            self.release_task_slot(wid, task_id).await;
                        }
                        let _ = self.store.reconcile_dag_and_barriers(now).await;
                        let _ = tx
                            .send(Ok(make_ack_frame(
                                &req_id,
                                &corr_id,
                                &task_id_str,
                                frame.attempt_epoch,
                            )))
                            .await;
                    }
                    Err(e) => {
                        if !is_stale_epoch(&e) {
                            if let Some(wid) = *connected_worker_id {
                                self.release_task_slot(wid, task_id).await;
                            }
                        }
                        send_state_err(
                            tx,
                            &req_id,
                            &corr_id,
                            &task_id_str,
                            frame.attempt_epoch,
                            &e,
                        )
                        .await;
                    }
                }
            }
            pb::worker_to_kernel_frame::Payload::TaskFail(tf) => {
                let Ok(tid_uuid) = Uuid::parse_str(&tf.task_id) else {
                    return;
                };
                let task_id = TaskId::from_uuid(tid_uuid);
                let epoch = AttemptEpoch::new(tf.attempt_epoch);
                let res = self
                    .store
                    .transition_task(
                        task_id,
                        TaskTransitionTrigger::Failed {
                            reason: format!("{}: {}", tf.error_code, tf.error_message),
                        },
                        Some(epoch),
                        now,
                    )
                    .await;
                match res {
                    Ok(_) => {
                        if let Some(wid) = *connected_worker_id {
                            self.release_task_slot(wid, task_id).await;
                        }
                        let _ = self.store.reconcile_dag_and_barriers(now).await;
                        let _ = tx
                            .send(Ok(make_ack_frame(
                                &req_id,
                                &corr_id,
                                &task_id_str,
                                frame.attempt_epoch,
                            )))
                            .await;
                    }
                    Err(e) => {
                        if !is_stale_epoch(&e) {
                            if let Some(wid) = *connected_worker_id {
                                self.release_task_slot(wid, task_id).await;
                            }
                        }
                        send_state_err(
                            tx,
                            &req_id,
                            &corr_id,
                            &task_id_str,
                            frame.attempt_epoch,
                            &e,
                        )
                        .await;
                    }
                }
            }
            pb::worker_to_kernel_frame::Payload::Ack(_)
            | pb::worker_to_kernel_frame::Payload::Error(_) => {}
        }
    }

    async fn handle_checkpoint_commit(
        &self,
        cp: pb::CheckpointCommit,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let tid = TaskId::from_uuid(Uuid::parse_str(&cp.task_id).map_err(|e| {
            StateError::Core(CoreError::InvalidIdentifier {
                reason: e.to_string(),
            })
        })?);
        let step_key = StepKey::new(&cp.step_key)?;
        let kind = match cp.kind.as_str() {
            "llm_response" => CheckpointKind::LlmResponse,
            _ => CheckpointKind::Step,
        };
        let digest_hex = if cp.request_digest.is_empty() {
            "0".repeat(64)
        } else {
            cp.request_digest.clone()
        };
        let payload_digest = ContentDigest::new(&digest_hex)
            .unwrap_or_else(|_| ContentDigest::new("0".repeat(64)).expect("valid zero digest"));
        let req_digest = if cp.request_digest.is_empty() {
            None
        } else {
            ContentDigest::new(&cp.request_digest).ok()
        };

        let rec = CheckpointRecord {
            task_id: tid,
            step_key,
            attempt_epoch: AttemptEpoch::new(cp.attempt_epoch),
            schema_version: cp.schema_version.max(1),
            kind,
            payload_ref: PayloadRef::Inline {
                media_type: "application/json".to_string(),
                body: cp.payload_json,
            },
            payload_digest,
            request_digest: req_digest,
            cost_nano_usd: orbit_core::NanoUsd::new(cp.cost_nano_usd)?,
            created_at: now,
        };
        self.store.commit_checkpoint(&rec, now).await
    }

    async fn handle_effect_begin(
        &self,
        eb: pb::EffectBegin,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let tid = TaskId::from_uuid(Uuid::parse_str(&eb.task_id).map_err(|e| {
            StateError::Core(CoreError::InvalidIdentifier {
                reason: e.to_string(),
            })
        })?);
        let effect_uuid = Uuid::parse_str(&eb.idempotency_key).unwrap_or_else(|_| Uuid::new_v4());
        let effect_id = EffectId::from_uuid(effect_uuid);
        let idem_key = orbit_core::IdempotencyKey::new(&eb.idempotency_key)?;
        let digest = ContentDigest::new(&eb.request_digest)
            .unwrap_or_else(|_| ContentDigest::new("0".repeat(64)).expect("valid zero digest"));
        let epoch = AttemptEpoch::new(eb.attempt_epoch);
        let rec = EffectRecord::new(
            effect_id,
            tid,
            epoch,
            Capability::NetEgress { host: eb.target },
            idem_key,
            digest,
            now,
        );
        self.store.begin_effect(&rec, now).await?;
        self.store
            .transition_effect(effect_id, Some(epoch), EffectTransition::MarkInFlight, now)
            .await?;
        Ok(())
    }

    async fn handle_effect_complete(
        &self,
        ec: pb::EffectComplete,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let effect_uuid = Uuid::parse_str(&ec.effect_id).map_err(|e| {
            StateError::Core(CoreError::InvalidIdentifier {
                reason: e.to_string(),
            })
        })?;
        let effect_id = EffectId::from_uuid(effect_uuid);
        let trigger = if ec.succeeded {
            EffectTransition::MarkSucceeded {
                receipt_ref: if ec.receipt_json.is_empty() {
                    None
                } else {
                    Some(PayloadRef::Inline {
                        media_type: "application/json".to_string(),
                        body: ec.receipt_json,
                    })
                },
            }
        } else {
            EffectTransition::MarkFailedSafe
        };
        self.store
            .transition_effect(
                effect_id,
                Some(AttemptEpoch::new(ec.attempt_epoch)),
                trigger,
                now,
            )
            .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl RemoteDispatcher for RemoteWorkerRegistry {
    async fn dispatch_task(
        &self,
        runtime: &str,
        required_tags: &[String],
        envelope: IpcEnvelope,
    ) -> Result<Option<Uuid>, StateError> {
        let nodes = self.list_remote_nodes().await;
        let Some(best) = orbit_core::select_best_worker(&nodes, runtime, required_tags) else {
            return Ok(None);
        };
        let Ok(wid) = Uuid::parse_str(&best.worker_id) else {
            return Ok(None);
        };
        if self.dispatch_to_worker(wid, envelope).await? {
            Ok(Some(wid))
        } else {
            Ok(None)
        }
    }

    async fn dispatch_to_worker(
        &self,
        worker_id: Uuid,
        envelope: IpcEnvelope,
    ) -> Result<bool, StateError> {
        let IpcMessage::TaskDispatch {
            task_id,
            attempt_epoch,
            entrypoint,
            input,
            checkpoints,
            execution_mode,
            fork_after_step,
            dependency_outputs,
            barrier_results,
            task_token: _,
        } = envelope.payload
        else {
            return Ok(false);
        };

        let now = OffsetDateTime::now_utc();
        let tx = {
            let mut guard = self.workers.lock().await;
            let Some(w) = guard.get_mut(&worker_id) else {
                return Ok(false);
            };
            if w.draining || w.active_tasks.len() >= (w.max_concurrent_tasks as usize) {
                return Ok(false);
            }
            w.active_tasks.insert(task_id, (attempt_epoch, now));
            w.tx.clone()
        };

        self.task_owners
            .lock()
            .await
            .insert(task_id, (worker_id, attempt_epoch));

        let mode_str = serde_json::to_value(execution_mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "live".to_string());

        let frame = pb::KernelToWorkerFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: envelope.request_id.to_string(),
            correlation_id: envelope.correlation_id.to_string(),
            task_id: task_id.as_uuid().to_string(),
            attempt_epoch: attempt_epoch.as_u64(),
            traceparent: envelope.traceparent.unwrap_or_default(),
            sent_at_rfc3339: envelope.sent_at.to_string(),
            payload: Some(pb::kernel_to_worker_frame::Payload::TaskDispatch(
                pb::TaskDispatch {
                    task_id: task_id.as_uuid().to_string(),
                    attempt_epoch: attempt_epoch.as_u64(),
                    entrypoint,
                    input_json: serde_json::to_string(&input).unwrap_or_else(|_| "{}".into()),
                    checkpoints_json: serde_json::to_string(&checkpoints)
                        .unwrap_or_else(|_| "[]".into()),
                    execution_mode: mode_str,
                    fork_after_step: fork_after_step.unwrap_or_default(),
                    dependency_outputs_json: serde_json::to_string(&dependency_outputs)
                        .unwrap_or_else(|_| "{}".into()),
                    barrier_results_json: serde_json::to_string(&barrier_results)
                        .unwrap_or_else(|_| "{}".into()),
                },
            )),
        };

        if tx.send(Ok(frame)).await.is_err() {
            self.handle_worker_disconnect(worker_id).await;
            return Ok(false);
        }

        // Persist updated active_tasks count on the worker row.
        let active_cnt = self
            .workers
            .lock()
            .await
            .get(&worker_id)
            .map(|w| w.active_tasks.len() as u32)
            .unwrap_or(0);
        let _ = self
            .store
            .update_worker_heartbeat(
                worker_id,
                &WorkerTelemetryUpdate {
                    active_tasks: active_cnt,
                    cpu_load_pct: None,
                    memory_rss_bytes: None,
                },
                now,
            )
            .await;

        Ok(true)
    }

    async fn cancel_task(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        grace_ms: u64,
    ) -> Result<bool, StateError> {
        let owner = self.task_owners.lock().await.get(&task_id).copied();
        let Some((worker_id, _)) = owner else {
            return Ok(false);
        };
        let tx = {
            let guard = self.workers.lock().await;
            guard.get(&worker_id).map(|w| w.tx.clone())
        };
        let Some(tx) = tx else {
            return Ok(false);
        };
        let frame = pb::KernelToWorkerFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: task_id.as_uuid().to_string(),
            attempt_epoch: attempt_epoch.as_u64(),
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::kernel_to_worker_frame::Payload::TaskCancel(
                pb::TaskCancel {
                    task_id: task_id.as_uuid().to_string(),
                    attempt_epoch: attempt_epoch.as_u64(),
                    reason,
                    grace_ms,
                },
            )),
        };
        Ok(tx.send(Ok(frame)).await.is_ok())
    }

    async fn send_preempt(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
    ) -> Result<bool, StateError> {
        let owner = self.task_owners.lock().await.get(&task_id).copied();
        let Some((worker_id, _)) = owner else {
            return Ok(false);
        };
        let tx = {
            let guard = self.workers.lock().await;
            guard.get(&worker_id).map(|w| w.tx.clone())
        };
        let Some(tx) = tx else {
            return Ok(false);
        };
        let frame = pb::KernelToWorkerFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: task_id.as_uuid().to_string(),
            attempt_epoch: attempt_epoch.as_u64(),
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::kernel_to_worker_frame::Payload::TaskPreempt(
                pb::TaskPreempt {
                    task_id: task_id.as_uuid().to_string(),
                    attempt_epoch: attempt_epoch.as_u64(),
                    reason,
                },
            )),
        };
        Ok(tx.send(Ok(frame)).await.is_ok())
    }

    async fn set_worker_draining(
        &self,
        worker_id: Uuid,
        draining: bool,
    ) -> Result<bool, StateError> {
        let mut guard = self.workers.lock().await;
        if let Some(w) = guard.get_mut(&worker_id) {
            w.draining = draining;
            return Ok(true);
        }
        Ok(false)
    }

    async fn list_remote_nodes(&self) -> Vec<WorkerNodeDescriptor> {
        let guard = self.workers.lock().await;
        guard
            .iter()
            .map(|(wid, w)| WorkerNodeDescriptor {
                worker_id: wid.to_string(),
                runtime: w.runtime.clone(),
                is_remote: true,
                max_concurrency: w.max_concurrent_tasks,
                active_tasks: w.active_tasks.len() as u32,
                capabilities_tags: w.capabilities_tags.clone(),
                labels: w.labels.clone(),
                cpu_load_pct: w.cpu_load_pct,
                memory_rss_bytes: w.memory_rss_bytes,
                healthy: true,
                draining: w.draining,
            })
            .collect()
    }

    async fn remote_active_tasks(&self) -> Vec<(TaskId, Uuid, AttemptEpoch, OffsetDateTime)> {
        let guard = self.workers.lock().await;
        let mut out = Vec::new();
        for (&wid, w) in guard.iter() {
            for (&tid, &(epoch, started_at)) in &w.active_tasks {
                out.push((tid, wid, epoch, started_at));
            }
        }
        out
    }

    async fn connected_count(&self) -> u32 {
        self.workers.lock().await.len() as u32
    }
}

/// Tonic `OrbitWorkerService` implementation backed by [`RemoteWorkerRegistry`].
#[derive(Clone)]
pub struct OrbitWorkerServiceImpl {
    pub registry: Arc<RemoteWorkerRegistry>,
    pub bearer_auth: Option<BearerAuthConfig>,
}

#[tonic::async_trait]
impl OrbitWorkerService for OrbitWorkerServiceImpl {
    type WorkerStreamStream = KernelFrameStream;

    async fn worker_stream(
        &self,
        request: Request<Streaming<pb::WorkerToKernelFrame>>,
    ) -> Result<Response<Self::WorkerStreamStream>, Status> {
        check_bearer_auth(self.bearer_auth.as_ref(), &request)?;
        let mut inbound = request.into_inner();
        let (tx, rx) = mpsc::channel::<Result<pb::KernelToWorkerFrame, Status>>(128);
        let registry = Arc::clone(&self.registry);

        tokio::spawn(async move {
            let mut connected_worker_id: Option<Uuid> = None;
            while let Some(item) = inbound.next().await {
                match item {
                    Ok(frame) => {
                        registry
                            .process_frame(&mut connected_worker_id, frame, &tx)
                            .await;
                    }
                    Err(st) => {
                        tracing::warn!(error = %st, "remote worker gRPC stream error");
                        break;
                    }
                }
            }
            if let Some(wid) = connected_worker_id {
                registry.handle_worker_disconnect(wid).await;
            }
        });

        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn get_health(
        &self,
        request: Request<pb::GetHealthRequest>,
    ) -> Result<Response<pb::GetHealthResponse>, Status> {
        check_bearer_auth(self.bearer_auth.as_ref(), &request)?;
        let connected = self.registry.connected_count().await;
        Ok(Response::new(pb::GetHealthResponse {
            status: "ok".to_string(),
            remote_workers_connected: connected,
            max_frame_bytes: self.registry.max_frame_bytes as u64,
        }))
    }
}

/// Runs the Tonic gRPC server and background heartbeat-timeout reaper until `shutdown` is cancelled.
pub async fn serve_grpc(
    config: GrpcServerConfig,
    registry: Arc<RemoteWorkerRegistry>,
    shutdown: CancellationToken,
) -> Result<(), GrpcError> {
    let reaper_reg = Arc::clone(&registry);
    let reaper_shutdown = shutdown.clone();
    let timeout_ms = config.heartbeat_timeout_ms;
    let poll_ms = (timeout_ms / 4).clamp(50, 1_000);
    let reaper_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(poll_ms));
        loop {
            tokio::select! {
                _ = reaper_shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    let _ = reaper_reg.reap_stale_workers(timeout_ms).await;
                }
            }
        }
    });

    let svc = OrbitWorkerServiceImpl {
        registry,
        bearer_auth: config.bearer_auth,
    };
    let server_svc = OrbitWorkerServiceServer::new(svc)
        .max_decoding_message_size(config.max_frame_bytes)
        .max_encoding_message_size(config.max_frame_bytes);

    let mut builder = Server::builder();
    if let Some(ref tls) = config.tls {
        builder = builder.tls_config(tls.to_tonic()?)?;
    }

    let res = builder
        .add_service(server_svc)
        .serve_with_shutdown(config.bind_addr, shutdown.cancelled())
        .await;

    reaper_task.abort();
    let _ = reaper_task.await;
    res?;
    Ok(())
}

/// Helper kept for callers checking matches without invoking `RemoteDispatcher`.
#[must_use]
pub fn node_matches(node: &WorkerNodeDescriptor, runtime: &str, required_tags: &[String]) -> bool {
    worker_matches_requirements(node, runtime, required_tags)
}

fn is_stale_epoch(err: &StateError) -> bool {
    matches!(err, StateError::Core(CoreError::StaleEpoch { .. }))
}

fn make_ack_frame(
    req_id: &str,
    corr_id: &str,
    task_id: &str,
    attempt_epoch: u64,
) -> pb::KernelToWorkerFrame {
    pb::KernelToWorkerFrame {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: req_id.to_string(),
        correlation_id: corr_id.to_string(),
        task_id: task_id.to_string(),
        attempt_epoch,
        traceparent: String::new(),
        sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
        payload: Some(pb::kernel_to_worker_frame::Payload::Ack(pb::Ack {
            request_id: req_id.to_string(),
            ok: true,
        })),
    }
}

fn make_error_frame(
    req_id: &str,
    corr_id: &str,
    task_id: &str,
    attempt_epoch: u64,
    code: &str,
    message: &str,
    retryable: bool,
) -> pb::KernelToWorkerFrame {
    pb::KernelToWorkerFrame {
        protocol_version: PROTOCOL_VERSION.to_string(),
        request_id: req_id.to_string(),
        correlation_id: corr_id.to_string(),
        task_id: task_id.to_string(),
        attempt_epoch,
        traceparent: String::new(),
        sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
        payload: Some(pb::kernel_to_worker_frame::Payload::Error(pb::Error {
            code: code.to_string(),
            message: message.to_string(),
            retryable,
        })),
    }
}

async fn send_result_frame(
    tx: &mpsc::Sender<Result<pb::KernelToWorkerFrame, Status>>,
    req_id: &str,
    corr_id: &str,
    task_id: &str,
    attempt_epoch: u64,
    res: Result<(), StateError>,
) {
    match res {
        Ok(()) => {
            let _ = tx
                .send(Ok(make_ack_frame(req_id, corr_id, task_id, attempt_epoch)))
                .await;
        }
        Err(e) => {
            send_state_err(tx, req_id, corr_id, task_id, attempt_epoch, &e).await;
        }
    }
}

async fn send_state_err(
    tx: &mpsc::Sender<Result<pb::KernelToWorkerFrame, Status>>,
    req_id: &str,
    corr_id: &str,
    task_id: &str,
    attempt_epoch: u64,
    err: &StateError,
) {
    let (code, retryable) = match err {
        StateError::Core(c) => (c.code(), c.is_retryable()),
        _ => ("INTERNAL_ERROR", false),
    };
    let _ = tx
        .send(Ok(make_error_frame(
            req_id,
            corr_id,
            task_id,
            attempt_epoch,
            code,
            &err.to_string(),
            retryable,
        )))
        .await;
}
