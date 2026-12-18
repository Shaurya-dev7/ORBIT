//! Stage 2 gRPC remote worker client (`OrbitRemoteWorkerClient`).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orbit_protocol::ipc_v1::PROTOCOL_VERSION;
use time::OffsetDateTime;
use tokio::sync::{mpsc, Notify};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;
use tonic::transport::Endpoint;
use uuid::Uuid;

use crate::auth::BearerAuthInterceptor;
use crate::pb;
use crate::pb::orbit_worker_service_client::OrbitWorkerServiceClient;
use crate::tls::ClientTlsConfig;
use crate::{GrpcError, DEFAULT_MAX_GRPC_FRAME_BYTES};

#[derive(Debug, Clone)]
pub struct RemoteClientConfig {
    pub endpoint: String,
    pub worker_id: Uuid,
    pub runtime: String,
    pub hostname: Option<String>,
    pub capabilities_tags: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub max_concurrent_tasks: u32,
    pub tls: Option<ClientTlsConfig>,
    pub bearer_token: Option<String>,
    pub heartbeat_interval: Duration,
    pub max_frame_bytes: usize,
    /// When `false`, suppresses outbound heartbeats (used to simulate silent partitions in tests).
    pub send_heartbeats: bool,
}

impl Default for RemoteClientConfig {
    fn default() -> Self {
        Self {
            endpoint: "http://127.0.0.1:50051".to_string(),
            worker_id: Uuid::new_v4(),
            runtime: "mock".to_string(),
            hostname: None,
            capabilities_tags: Vec::new(),
            labels: BTreeMap::new(),
            max_concurrent_tasks: 4,
            tls: None,
            bearer_token: None,
            heartbeat_interval: Duration::from_secs(5),
            max_frame_bytes: DEFAULT_MAX_GRPC_FRAME_BYTES,
            send_heartbeats: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteTaskFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

/// Handle passed to [`RemoteTaskExecutor::execute`] to commit checkpoints, side effects,
/// and cooperate with preemption.
#[derive(Clone)]
pub struct RemoteTaskContext {
    pub task_id: String,
    pub attempt_epoch: u64,
    tx: mpsc::Sender<pb::WorkerToKernelFrame>,
    cancelled: Arc<AtomicBool>,
    preempt_requested: Arc<AtomicBool>,
    preempt_notify: Arc<Notify>,
    preempted_sent: Arc<AtomicBool>,
}

impl RemoteTaskContext {
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_preemption_requested(&self) -> bool {
        self.preempt_requested.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn preempted_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.preempt_notify)
    }

    /// Acknowledges cooperative preemption, transitioning the task back to `Queued` on the kernel.
    pub async fn yield_preempted(&self, checkpoint_saved: bool) -> Result<(), GrpcError> {
        self.preempted_sent.store(true, Ordering::Relaxed);
        let frame = pb::WorkerToKernelFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: self.task_id.clone(),
            attempt_epoch: self.attempt_epoch,
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::worker_to_kernel_frame::Payload::TaskPreempted(
                pb::TaskPreempted { checkpoint_saved },
            )),
        };
        self.tx
            .send(frame)
            .await
            .map_err(|_| GrpcError::TlsConfig("outbound worker stream closed".into()))
    }

    pub async fn commit_checkpoint(
        &self,
        step_key: impl Into<String>,
        payload_json: serde_json::Value,
        request_digest: impl Into<String>,
        cost_nano_usd: u64,
    ) -> Result<(), GrpcError> {
        let frame = pb::WorkerToKernelFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: self.task_id.clone(),
            attempt_epoch: self.attempt_epoch,
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::worker_to_kernel_frame::Payload::CheckpointCommit(
                pb::CheckpointCommit {
                    task_id: self.task_id.clone(),
                    attempt_epoch: self.attempt_epoch,
                    step_key: step_key.into(),
                    schema_version: 1,
                    kind: "step".to_string(),
                    payload_json: serde_json::to_string(&payload_json)?,
                    request_digest: request_digest.into(),
                    cost_nano_usd,
                },
            )),
        };
        self.tx
            .send(frame)
            .await
            .map_err(|_| GrpcError::TlsConfig("outbound worker stream closed".into()))
    }

    pub async fn begin_effect(
        &self,
        idempotency_key: impl Into<String>,
        target: impl Into<String>,
        request_digest: impl Into<String>,
    ) -> Result<(), GrpcError> {
        let frame = pb::WorkerToKernelFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: self.task_id.clone(),
            attempt_epoch: self.attempt_epoch,
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::worker_to_kernel_frame::Payload::EffectBegin(
                pb::EffectBegin {
                    task_id: self.task_id.clone(),
                    attempt_epoch: self.attempt_epoch,
                    idempotency_key: idempotency_key.into(),
                    target: target.into(),
                    request_digest: request_digest.into(),
                },
            )),
        };
        self.tx
            .send(frame)
            .await
            .map_err(|_| GrpcError::TlsConfig("outbound worker stream closed".into()))
    }

    pub async fn complete_effect(
        &self,
        effect_id: impl Into<String>,
        succeeded: bool,
        receipt_json: serde_json::Value,
        error_message: impl Into<String>,
    ) -> Result<(), GrpcError> {
        let frame = pb::WorkerToKernelFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: self.task_id.clone(),
            attempt_epoch: self.attempt_epoch,
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::worker_to_kernel_frame::Payload::EffectComplete(
                pb::EffectComplete {
                    task_id: self.task_id.clone(),
                    attempt_epoch: self.attempt_epoch,
                    effect_id: effect_id.into(),
                    succeeded,
                    receipt_json: serde_json::to_string(&receipt_json)?,
                    error_message: error_message.into(),
                },
            )),
        };
        self.tx
            .send(frame)
            .await
            .map_err(|_| GrpcError::TlsConfig("outbound worker stream closed".into()))
    }
}

/// Pluggable task execution callback for remote gRPC workers.
#[async_trait::async_trait]
pub trait RemoteTaskExecutor: Send + Sync {
    async fn execute(
        &self,
        dispatch: pb::TaskDispatch,
        ctx: RemoteTaskContext,
    ) -> Result<serde_json::Value, RemoteTaskFailure>;
}

/// Bidirectional streaming gRPC client connecting a remote worker to `orbitd`.
pub struct OrbitRemoteWorkerClient {
    config: RemoteClientConfig,
}

impl OrbitRemoteWorkerClient {
    #[must_use]
    pub fn new(config: RemoteClientConfig) -> Self {
        Self { config }
    }

    pub async fn check_health(&self) -> Result<pb::GetHealthResponse, GrpcError> {
        let mut endpoint = Endpoint::from_shared(self.config.endpoint.clone())?;
        if let Some(ref tls) = self.config.tls {
            endpoint = endpoint.tls_config(tls.to_tonic()?)?;
        }
        let channel = endpoint.connect().await?;
        let interceptor = BearerAuthInterceptor::new(self.config.bearer_token.as_deref())?;
        let mut client = OrbitWorkerServiceClient::with_interceptor(channel, interceptor)
            .max_decoding_message_size(self.config.max_frame_bytes)
            .max_encoding_message_size(self.config.max_frame_bytes);
        let resp = client.get_health(pb::GetHealthRequest {}).await?;
        Ok(resp.into_inner())
    }

    /// Connects once, runs the bidirectional stream until disconnected or `shutdown` is cancelled.
    pub async fn run_session(
        &self,
        executor: Arc<dyn RemoteTaskExecutor>,
        shutdown: CancellationToken,
    ) -> Result<(), GrpcError> {
        let mut endpoint = Endpoint::from_shared(self.config.endpoint.clone())?;
        if let Some(ref tls) = self.config.tls {
            endpoint = endpoint.tls_config(tls.to_tonic()?)?;
        }
        let channel = endpoint.connect().await?;
        let interceptor = BearerAuthInterceptor::new(self.config.bearer_token.as_deref())?;
        let mut client = OrbitWorkerServiceClient::with_interceptor(channel, interceptor)
            .max_decoding_message_size(self.config.max_frame_bytes)
            .max_encoding_message_size(self.config.max_frame_bytes);

        let (tx, rx) = mpsc::channel::<pb::WorkerToKernelFrame>(128);
        let reg_frame = pb::WorkerToKernelFrame {
            protocol_version: PROTOCOL_VERSION.to_string(),
            request_id: Uuid::new_v4().to_string(),
            correlation_id: Uuid::new_v4().to_string(),
            task_id: String::new(),
            attempt_epoch: 0,
            traceparent: String::new(),
            sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
            payload: Some(pb::worker_to_kernel_frame::Payload::Register(
                pb::WorkerRegister {
                    worker_id: self.config.worker_id.to_string(),
                    runtime: self.config.runtime.clone(),
                    pid: std::process::id(),
                    capabilities_tags: self.config.capabilities_tags.clone(),
                    max_concurrent_tasks: self.config.max_concurrent_tasks,
                    hostname: self.config.hostname.clone().unwrap_or_default(),
                    labels: self.config.labels.clone().into_iter().collect(),
                },
            )),
        };
        let _ = tx.send(reg_frame).await;

        let response = client.worker_stream(ReceiverStream::new(rx)).await?;
        let mut inbound = response.into_inner();

        let session_token = shutdown.child_token();
        let hb_task = if self.config.send_heartbeats {
            let hb_tx = tx.clone();
            let hb_worker_id = self.config.worker_id.to_string();
            let hb_interval = self.config.heartbeat_interval;
            let hb_cancel = session_token.clone();
            Some(tokio::spawn(async move {
                let started = std::time::Instant::now();
                let mut ticker = tokio::time::interval(hb_interval);
                loop {
                    tokio::select! {
                        _ = hb_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let frame = pb::WorkerToKernelFrame {
                                protocol_version: PROTOCOL_VERSION.to_string(),
                                request_id: Uuid::new_v4().to_string(),
                                correlation_id: Uuid::new_v4().to_string(),
                                task_id: String::new(),
                                attempt_epoch: 0,
                                traceparent: String::new(),
                                sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
                                payload: Some(pb::worker_to_kernel_frame::Payload::Heartbeat(
                                    pb::WorkerHeartbeat {
                                        worker_id: hb_worker_id.clone(),
                                        active_tasks: 0,
                                        uptime_ms: started.elapsed().as_millis() as u64,
                                        cpu_load_pct: 0.0,
                                        has_cpu_load: false,
                                        memory_rss_bytes: 0,
                                    },
                                )),
                            };
                            if hb_tx.send(frame).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }))
        } else {
            None
        };

        let cancel_flags: Arc<tokio::sync::Mutex<HashMap<String, Arc<AtomicBool>>>> =
            Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        type PreemptHooksMap =
            Arc<tokio::sync::Mutex<HashMap<String, (Arc<AtomicBool>, Arc<Notify>)>>>;
        let preempt_hooks: PreemptHooksMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                item = inbound.next() => {
                    let Some(res) = item else {
                        break;
                    };
                    let frame = res?;
                    let Some(payload) = frame.payload else {
                        continue;
                    };
                    match payload {
                        pb::kernel_to_worker_frame::Payload::TaskDispatch(dispatch) => {
                            let exec = Arc::clone(&executor);
                            let out_tx = tx.clone();
                            let tid = dispatch.task_id.clone();
                            let epoch = dispatch.attempt_epoch;
                            let cancelled = Arc::new(AtomicBool::new(false));
                            let preempt_requested = Arc::new(AtomicBool::new(false));
                            let preempt_notify = Arc::new(Notify::new());
                            let preempted_sent = Arc::new(AtomicBool::new(false));
                            cancel_flags.lock().await.insert(tid.clone(), Arc::clone(&cancelled));
                            preempt_hooks.lock().await.insert(
                                tid.clone(),
                                (Arc::clone(&preempt_requested), Arc::clone(&preempt_notify)),
                            );
                            let flags_ref = Arc::clone(&cancel_flags);
                            let hooks_ref = Arc::clone(&preempt_hooks);
                            let task_session = session_token.clone();
                            let preempted_sent_check = Arc::clone(&preempted_sent);
                            tokio::spawn(async move {
                                let ctx = RemoteTaskContext {
                                    task_id: tid.clone(),
                                    attempt_epoch: epoch,
                                    tx: out_tx.clone(),
                                    cancelled,
                                    preempt_requested,
                                    preempt_notify,
                                    preempted_sent,
                                };
                                let result = tokio::select! {
                                    _ = task_session.cancelled() => {
                                        flags_ref.lock().await.remove(&tid);
                                        hooks_ref.lock().await.remove(&tid);
                                        return;
                                    }
                                    res = exec.execute(dispatch, ctx) => res,
                                };
                                flags_ref.lock().await.remove(&tid);
                                hooks_ref.lock().await.remove(&tid);
                                if preempted_sent_check.load(Ordering::Relaxed) {
                                    return;
                                }
                                let reply_payload = match result {
                                    Ok(output) => pb::worker_to_kernel_frame::Payload::TaskComplete(
                                        pb::TaskComplete {
                                            task_id: tid.clone(),
                                            attempt_epoch: epoch,
                                            output_json: serde_json::to_string(&output)
                                                .unwrap_or_else(|_| "{}".into()),
                                            cost_nano_usd: 0,
                                        },
                                    ),
                                    Err(fail) => pb::worker_to_kernel_frame::Payload::TaskFail(
                                        pb::TaskFail {
                                            task_id: tid.clone(),
                                            attempt_epoch: epoch,
                                            error_code: fail.code,
                                            error_message: fail.message,
                                            retryable: fail.retryable,
                                        },
                                    ),
                                };
                                let _ = out_tx.send(pb::WorkerToKernelFrame {
                                    protocol_version: PROTOCOL_VERSION.to_string(),
                                    request_id: Uuid::new_v4().to_string(),
                                    correlation_id: Uuid::new_v4().to_string(),
                                    task_id: tid,
                                    attempt_epoch: epoch,
                                    traceparent: String::new(),
                                    sent_at_rfc3339: OffsetDateTime::now_utc().to_string(),
                                    payload: Some(reply_payload),
                                }).await;
                            });
                        }
                        pb::kernel_to_worker_frame::Payload::TaskCancel(tc) => {
                            if let Some(flag) = cancel_flags.lock().await.get(&tc.task_id) {
                                flag.store(true, Ordering::Relaxed);
                            }
                        }
                        pb::kernel_to_worker_frame::Payload::TaskPreempt(tp) => {
                            if let Some((flag, notify)) = preempt_hooks.lock().await.get(&tp.task_id) {
                                flag.store(true, Ordering::Relaxed);
                                notify.notify_waiters();
                            }
                        }
                        pb::kernel_to_worker_frame::Payload::Ack(_)
                        | pb::kernel_to_worker_frame::Payload::Error(_) => {}
                    }
                }
            }
        }

        session_token.cancel();
        if let Some(t) = hb_task {
            t.abort();
        }
        Ok(())
    }

    /// Runs with exponential backoff reconnect until `shutdown` is cancelled.
    pub async fn run_until_cancelled(
        &self,
        executor: Arc<dyn RemoteTaskExecutor>,
        shutdown: CancellationToken,
    ) {
        let mut backoff = Duration::from_millis(200);
        while !shutdown.is_cancelled() {
            match self
                .run_session(Arc::clone(&executor), shutdown.clone())
                .await
            {
                Ok(()) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "remote worker gRPC session disconnected; reconnecting");
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
}
