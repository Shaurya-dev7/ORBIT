use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ContentDigest, EffectStatus,
    IdempotencyKey, TaskId, TaskState, WorkflowId,
};
use orbit_grpc::auth::BearerAuthConfig;
use orbit_grpc::client::{
    OrbitRemoteWorkerClient, RemoteClientConfig, RemoteTaskContext, RemoteTaskExecutor,
    RemoteTaskFailure,
};
use orbit_grpc::pb;
use orbit_grpc::pb::orbit_worker_service_client::OrbitWorkerServiceClient;
use orbit_grpc::server::{serve_grpc, GrpcServerConfig, RemoteWorkerRegistry};
use orbit_grpc::tls::{ClientTlsConfig, ServerTlsConfig};
use orbit_protocol::HealthResponse;
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{
    default_ipc_address, RemoteDispatcher, SchedulerConfig, Supervisor, SupervisorConfig,
};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;
use tonic::transport::Endpoint;
use uuid::Uuid;

async fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap()
}

async fn setup_store_and_agent(dir: &TempDir) -> (Arc<dyn StateStore>, AgentId) {
    let sqlite = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let store: Arc<dyn StateStore> = sqlite;
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let spec = AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "remote-test-agent".to_string(),
        runtime: "mock".to_string(),
        entrypoint: "remote_mock".to_string(),
        capability_ceiling: CapabilitySet::default(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    };
    store.register_agent(&spec).await.unwrap();
    (store, agent_id)
}

async fn submit_test_task(store: &dyn StateStore, agent_id: AgentId) -> TaskId {
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let workflow_id = WorkflowId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();
    store
        .ensure_workflow(workflow_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("idem-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: serde_json::json!({ "msg": "hello-grpc" }),
            requested_caps: CapabilitySet::default(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Admitted,
            None,
            now,
        )
        .await
        .unwrap();
    task_id
}

struct SimpleRemoteExec {
    steps_executed: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl RemoteTaskExecutor for SimpleRemoteExec {
    async fn execute(
        &self,
        dispatch: pb::TaskDispatch,
        ctx: RemoteTaskContext,
    ) -> Result<serde_json::Value, RemoteTaskFailure> {
        let cps: Vec<serde_json::Value> =
            serde_json::from_str(&dispatch.checkpoints_json).unwrap_or_default();
        let has_step1 = cps
            .iter()
            .any(|c| c.get("step_key").and_then(|v| v.as_str()) == Some("step_1"));
        if !has_step1 {
            self.steps_executed.fetch_add(1, Ordering::SeqCst);
            let _ = ctx
                .commit_checkpoint("step_1", serde_json::json!({"v": 1}), "", 0)
                .await;
        }
        self.steps_executed.fetch_add(1, Ordering::SeqCst);
        let _ = ctx
            .commit_checkpoint("step_2", serde_json::json!({"v": 2}), "", 0)
            .await;
        Ok(serde_json::json!({ "done": true, "skipped_step1": has_step1 }))
    }
}

#[tokio::test]
async fn e2e_remote_execution_and_health_reporting() {
    let dir = TempDir::new().unwrap();
    let (store, agent_id) = setup_store_and_agent(&dir).await;
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let grpc_addr = free_addr().await;
    let registry = Arc::new(RemoteWorkerRegistry::new(
        Arc::clone(&store),
        4 * 1024 * 1024,
    ));

    let mut sup_cfg = SupervisorConfig::new(
        std::path::PathBuf::from("orbit_mock_worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    sup_cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    sup_cfg.tick_interval = Duration::from_millis(50);

    let supervisor = Arc::new(
        Supervisor::new(Arc::clone(&store), sup_cfg)
            .with_remote_dispatcher(Arc::clone(&registry) as Arc<dyn RemoteDispatcher>),
    );
    let sup_handle = supervisor.handle();
    let shutdown = CancellationToken::new();

    let sup_shutdown = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        let _ = supervisor.run(sup_shutdown).await;
    });

    let grpc_shutdown = shutdown.clone();
    let grpc_reg = Arc::clone(&registry);
    let grpc_task = tokio::spawn(async move {
        let _ = serve_grpc(
            GrpcServerConfig {
                bind_addr: grpc_addr,
                tls: None,
                bearer_auth: None,
                max_frame_bytes: 4 * 1024 * 1024,
                heartbeat_timeout_ms: 15_000,
            },
            grpc_reg,
            grpc_shutdown,
        )
        .await;
    });

    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let http_shutdown = shutdown.clone();
    let http_task = tokio::spawn(async move {
        let _ = axum::serve(http_listener, app)
            .with_graceful_shutdown(async move {
                http_shutdown.cancelled().await;
            })
            .await;
    });

    let worker_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("http://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".to_string(),
        ..Default::default()
    });
    let exec = Arc::new(SimpleRemoteExec {
        steps_executed: Arc::new(AtomicUsize::new(0)),
    });
    let w_shutdown = shutdown.clone();
    let w_exec = Arc::clone(&exec);
    let w_task = tokio::spawn(async move {
        let _ = worker_client.run_session(w_exec, w_shutdown).await;
    });

    // Wait for worker registration
    for _ in 0..50 {
        if registry.connected_count().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(registry.connected_count().await, 1);

    // Check /v1/health reports gRPC enabled & 1 connected worker
    let health: HealthResponse = reqwest::get(format!("http://{http_addr}/v1/health"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health.grpc_enabled, Some(true));
    assert_eq!(health.remote_workers_connected, Some(1));

    // Submit task & wait for completion via remote worker
    let task_id = submit_test_task(store.as_ref(), agent_id).await;
    let mut final_state = TaskState::Queued;
    for _ in 0..100 {
        let t = store.get_task(task_id).await.unwrap().unwrap();
        final_state = t.record.state;
        if final_state == TaskState::Completed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(final_state, TaskState::Completed);

    let cps = store.list_checkpoints(task_id).await.unwrap();
    assert!(cps.iter().any(|c| c.step_key.as_str() == "step_1"));
    assert!(cps.iter().any(|c| c.step_key.as_str() == "step_2"));

    shutdown.cancel();
    let _ = tokio::join!(sup_task, grpc_task, http_task, w_task);
}

#[tokio::test]
async fn bearer_auth_and_mtls_enforcement() {
    let dir = TempDir::new().unwrap();
    let (store, _) = setup_store_and_agent(&dir).await;
    let grpc_addr = free_addr().await;

    // Generate CA, server cert, valid client cert, and untrusted client cert
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(vec!["orbit-ca".to_string()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let srv_key = KeyPair::generate().unwrap();
    let mut srv_params = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    srv_params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    let srv_cert = srv_params.signed_by(&srv_key, &ca_cert, &ca_key).unwrap();

    let cli_key = KeyPair::generate().unwrap();
    let cli_params = CertificateParams::new(vec!["worker-1".to_string()]).unwrap();
    let cli_cert = cli_params.signed_by(&cli_key, &ca_cert, &ca_key).unwrap();

    let rogue_ca_key = KeyPair::generate().unwrap();
    let mut rogue_ca_params = CertificateParams::new(vec!["rogue-ca".to_string()]).unwrap();
    rogue_ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let rogue_ca_cert = rogue_ca_params.self_signed(&rogue_ca_key).unwrap();
    let rogue_key = KeyPair::generate().unwrap();
    let rogue_params = CertificateParams::new(vec!["rogue-worker".to_string()]).unwrap();
    let rogue_cert = rogue_params
        .signed_by(&rogue_key, &rogue_ca_cert, &rogue_ca_key)
        .unwrap();

    let ca_pem = ca_cert.pem().into_bytes();
    let ca_pem_srv = ca_pem.clone();
    let registry = Arc::new(RemoteWorkerRegistry::new(
        Arc::clone(&store),
        4 * 1024 * 1024,
    ));
    let shutdown = CancellationToken::new();
    let srv_shutdown = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        let _ = serve_grpc(
            GrpcServerConfig {
                bind_addr: grpc_addr,
                tls: Some(ServerTlsConfig {
                    cert_pem: srv_cert.pem().into_bytes(),
                    key_pem: srv_key.serialize_pem().into_bytes(),
                    client_ca_pem: Some(ca_pem_srv),
                }),
                bearer_auth: Some(BearerAuthConfig::new("super-secret-token")),
                max_frame_bytes: 4 * 1024 * 1024,
                heartbeat_timeout_ms: 15_000,
            },
            registry,
            srv_shutdown,
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;

    let valid_tls = ClientTlsConfig {
        ca_pem: ca_pem.clone(),
        domain_name: "localhost".to_string(),
        client_identity_pem: Some((
            cli_cert.pem().into_bytes(),
            cli_key.serialize_pem().into_bytes(),
        )),
    };

    // 1. Valid mTLS + valid Bearer token -> succeeds
    let ok_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        tls: Some(valid_tls.clone()),
        bearer_token: Some("super-secret-token".to_string()),
        ..Default::default()
    });
    let health = ok_client.check_health().await.unwrap();
    assert_eq!(health.status, "ok");

    // 2. Valid mTLS + WRONG Bearer token -> rejected UNAUTHENTICATED
    let bad_tok_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        tls: Some(valid_tls),
        bearer_token: Some("wrong-token".to_string()),
        ..Default::default()
    });
    let err = bad_tok_client.check_health().await.unwrap_err();
    match err {
        orbit_grpc::GrpcError::Status(st) => {
            assert_eq!(st.code(), tonic::Code::Unauthenticated);
        }
        other => panic!("expected Status::Unauthenticated, got {other:?}"),
    }

    // 3. Untrusted client cert -> TLS handshake fails
    let rogue_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        tls: Some(ClientTlsConfig {
            ca_pem,
            domain_name: "localhost".to_string(),
            client_identity_pem: Some((
                rogue_cert.pem().into_bytes(),
                rogue_key.serialize_pem().into_bytes(),
            )),
        }),
        bearer_token: Some("super-secret-token".to_string()),
        ..Default::default()
    });
    assert!(rogue_client.check_health().await.is_err());

    shutdown.cancel();
    let _ = srv_task.await;
}

#[tokio::test]
async fn stale_epoch_zombie_fencing_and_oversized_frame_rejection() {
    let dir = TempDir::new().unwrap();
    let (store, agent_id) = setup_store_and_agent(&dir).await;
    let task_id = submit_test_task(store.as_ref(), agent_id).await;

    // Advance task to epoch 1 (Running), then recover & dispatch to epoch 2 (Running)
    let now = OffsetDateTime::now_utc();
    store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            None,
            now,
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::RecoveryTriggered {
                reason: "sim crash".into(),
            },
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::RecoveryReadyToRequeue,
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    let running2 = store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            None,
            now,
        )
        .await
        .unwrap();
    assert_eq!(running2.attempt_epoch.as_u64(), 2);

    let grpc_addr = free_addr().await;
    let registry = Arc::new(RemoteWorkerRegistry::new(Arc::clone(&store), 2048));
    let shutdown = CancellationToken::new();
    let srv_shutdown = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        let _ = serve_grpc(
            GrpcServerConfig {
                bind_addr: grpc_addr,
                tls: None,
                bearer_auth: None,
                max_frame_bytes: 2048,
                heartbeat_timeout_ms: 15_000,
            },
            registry,
            srv_shutdown,
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(60)).await;

    let channel = Endpoint::from_shared(format!("http://{grpc_addr}"))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut client = OrbitWorkerServiceClient::new(channel);
    let (tx, rx) = tokio::sync::mpsc::channel::<pb::WorkerToKernelFrame>(16);
    let mut inbound = client
        .worker_stream(ReceiverStream::new(rx))
        .await
        .unwrap()
        .into_inner();

    // Send stale TaskComplete with epoch=1 while current epoch=2
    tx.send(pb::WorkerToKernelFrame {
        protocol_version: "v1".to_string(),
        request_id: Uuid::new_v4().to_string(),
        correlation_id: Uuid::new_v4().to_string(),
        task_id: task_id.as_uuid().to_string(),
        attempt_epoch: 1,
        traceparent: String::new(),
        sent_at_rfc3339: now.to_string(),
        payload: Some(pb::worker_to_kernel_frame::Payload::TaskComplete(
            pb::TaskComplete {
                task_id: task_id.as_uuid().to_string(),
                attempt_epoch: 1,
                output_json: r#"{"zombie":true}"#.to_string(),
                cost_nano_usd: 0,
            },
        )),
    })
    .await
    .unwrap();

    let resp = inbound.next().await.unwrap().unwrap();
    match resp.payload.unwrap() {
        pb::kernel_to_worker_frame::Payload::Error(err) => {
            assert_eq!(err.code, "STALE_EPOCH");
            assert!(!err.retryable);
        }
        other => panic!("expected STALE_EPOCH error frame, got {other:?}"),
    }
    // Task must remain Running at epoch 2
    let current = store.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(current.record.state, TaskState::Running);
    assert_eq!(current.record.attempt_epoch.as_u64(), 2);

    // Oversized frame (> 2048 bytes) should be rejected by Tonic decoding limit
    tx.send(pb::WorkerToKernelFrame {
        protocol_version: "v1".to_string(),
        request_id: Uuid::new_v4().to_string(),
        correlation_id: Uuid::new_v4().to_string(),
        task_id: task_id.as_uuid().to_string(),
        attempt_epoch: 2,
        traceparent: String::new(),
        sent_at_rfc3339: now.to_string(),
        payload: Some(pb::worker_to_kernel_frame::Payload::CheckpointCommit(
            pb::CheckpointCommit {
                task_id: task_id.as_uuid().to_string(),
                attempt_epoch: 2,
                step_key: "big".to_string(),
                schema_version: 1,
                kind: "step".to_string(),
                payload_json: "x".repeat(4096),
                request_digest: String::new(),
                cost_nano_usd: 0,
            },
        )),
    })
    .await
    .unwrap();

    let big_resp = inbound.next().await;
    assert!(
        matches!(big_resp, None | Some(Err(_))),
        "oversized frame should fail Tonic decode limit or close stream, got {big_resp:?}"
    );

    shutdown.cancel();
    let _ = srv_task.await;
}

struct CrashAfterStep1Exec;

#[async_trait::async_trait]
impl RemoteTaskExecutor for CrashAfterStep1Exec {
    async fn execute(
        &self,
        _dispatch: pb::TaskDispatch,
        ctx: RemoteTaskContext,
    ) -> Result<serde_json::Value, RemoteTaskFailure> {
        let _ = ctx
            .commit_checkpoint("step_1", serde_json::json!({"partial": true}), "", 0)
            .await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        Ok(serde_json::json!({}))
    }
}

#[tokio::test]
async fn worker_crash_failover_and_mid_effect_outcome_unknown() {
    let dir = TempDir::new().unwrap();
    let (store, agent_id) = setup_store_and_agent(&dir).await;

    let grpc_addr = free_addr().await;
    let registry = Arc::new(RemoteWorkerRegistry::new(
        Arc::clone(&store),
        4 * 1024 * 1024,
    ));

    let mut sup_cfg = SupervisorConfig::new(
        std::path::PathBuf::from("orbit_mock_worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    sup_cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    sup_cfg.tick_interval = Duration::from_millis(50);

    let supervisor = Arc::new(
        Supervisor::new(Arc::clone(&store), sup_cfg)
            .with_remote_dispatcher(Arc::clone(&registry) as Arc<dyn RemoteDispatcher>),
    );
    let shutdown = CancellationToken::new();
    let sup_shutdown = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        let _ = supervisor.run(sup_shutdown).await;
    });

    let grpc_shutdown = shutdown.clone();
    let grpc_reg = Arc::clone(&registry);
    let grpc_task = tokio::spawn(async move {
        let _ = serve_grpc(
            GrpcServerConfig {
                bind_addr: grpc_addr,
                tls: None,
                bearer_auth: None,
                max_frame_bytes: 4 * 1024 * 1024,
                heartbeat_timeout_ms: 15_000,
            },
            grpc_reg,
            grpc_shutdown,
        )
        .await;
    });

    // Part A: Worker 1 commits step_1 then drops abruptly; Worker 2 finishes at epoch=2 skipping step_1
    let w1_shutdown = shutdown.child_token();
    let w1_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("http://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".to_string(),
        ..Default::default()
    });
    let w1_s = w1_shutdown.clone();
    let w1_task = tokio::spawn(async move {
        let _ = w1_client
            .run_session(Arc::new(CrashAfterStep1Exec), w1_s)
            .await;
    });

    for _ in 0..50 {
        if registry.connected_count().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let task_failover = submit_test_task(store.as_ref(), agent_id).await;
    for _ in 0..50 {
        if !store
            .list_checkpoints(task_failover)
            .await
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Connect healthy Worker 2 before Worker 1 crashes so Supervisor has a live failover target
    let steps_exec = Arc::new(AtomicUsize::new(0));
    let w2_exec = Arc::new(SimpleRemoteExec {
        steps_executed: Arc::clone(&steps_exec),
    });
    let w2_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("http://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".to_string(),
        ..Default::default()
    });
    let w2_shutdown = shutdown.child_token();
    let w2_s = w2_shutdown.clone();
    let w2_task = tokio::spawn(async move {
        let _ = w2_client.run_session(w2_exec, w2_s).await;
    });
    for _ in 0..50 {
        if registry.connected_count().await == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Simulate abrupt worker 1 crash
    w1_shutdown.cancel();
    let _ = w1_task.await;

    let mut done = false;
    for _ in 0..100 {
        let t = store.get_task(task_failover).await.unwrap().unwrap();
        if t.record.state == TaskState::Completed {
            done = true;
            assert_eq!(t.record.attempt_epoch.as_u64(), 2);
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(done, "failover task did not complete on Worker 2");
    assert_eq!(
        steps_exec.load(Ordering::SeqCst),
        1,
        "Worker 2 must skip step_1 and only execute step_2"
    );
    w2_shutdown.cancel();
    let _ = w2_task.await;

    // Part B: Mid-effect disconnect -> OUTCOME_UNKNOWN & Paused (INV-05)
    struct CrashMidEffectExec;
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for CrashMidEffectExec {
        async fn execute(
            &self,
            _dispatch: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let _ = ctx
                .begin_effect(Uuid::new_v4().to_string(), "https://pay.example/charge", "")
                .await;
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(serde_json::json!({}))
        }
    }

    let w3_shutdown = shutdown.child_token();
    let w3_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("http://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".to_string(),
        ..Default::default()
    });
    let w3_s = w3_shutdown.clone();
    let w3_task = tokio::spawn(async move {
        let _ = w3_client
            .run_session(Arc::new(CrashMidEffectExec), w3_s)
            .await;
    });
    for _ in 0..50 {
        if registry.connected_count().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let task_eff = submit_test_task(store.as_ref(), agent_id).await;
    for _ in 0..50 {
        if !store
            .list_effects_for_task(task_eff)
            .await
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w3_shutdown.cancel();
    let _ = w3_task.await;

    let mut paused = false;
    for _ in 0..50 {
        let t = store.get_task(task_eff).await.unwrap().unwrap();
        if t.record.state == TaskState::Paused {
            paused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        paused,
        "task with in_flight effect must transition to Paused"
    );
    let effects = store.list_effects_for_task(task_eff).await.unwrap();
    assert_eq!(effects[0].status, EffectStatus::OutcomeUnknown);

    shutdown.cancel();
    let _ = tokio::join!(sup_task, grpc_task);
}
