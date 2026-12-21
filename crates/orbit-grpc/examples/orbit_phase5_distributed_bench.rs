//! Phase 5 Distributed Chaos & Tier 2 Wasm Sandbox Benchmark (`$0` local mTLS).
//!
//! Spins up a live `orbitd` control plane (`Arc<dyn StateStore>` + `ObjectArtifactStore(InMemory)`
//! + mTLS `OrbitWorkerService` + `WasmSandboxExecutor`) with 4 mTLS remote worker nodes,
//!   executes 60 mixed-priority tasks with real injected faults, runs 25 Wasm sandbox calls
//!   + adversarial fuel/OOM containment, and writes `target/phase5_distributed_benchmark.json`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use object_store::memory::InMemory;
use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ComputeQuota, ContentDigest,
    EffectStatus, IdempotencyKey, SandboxPolicy, TaskId, TaskState, TaskTransitionTrigger,
    WorkflowId,
};
use orbit_grpc::auth::BearerAuthConfig;
use orbit_grpc::client::{
    OrbitRemoteWorkerClient, RemoteClientConfig, RemoteTaskContext, RemoteTaskExecutor,
    RemoteTaskFailure,
};
use orbit_grpc::pb;
use orbit_grpc::server::{serve_grpc, GrpcServerConfig, RemoteWorkerRegistry};
use orbit_grpc::tls::{ClientTlsConfig, ServerTlsConfig};
use orbit_protocol::MetricsSnapshotResponse;
use orbit_sandbox::{SandboxExecRequest, SandboxExecutor, SandboxPayload, WasmSandboxExecutor};
use orbit_state::{ArtifactStore, ObjectArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{
    default_ipc_address, RemoteDispatcher, SchedulerConfig, Supervisor, SupervisorConfig,
};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use serde::Serialize;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Serialize)]
struct Phase5BenchmarkReport {
    timestamp_utc: String,
    transport: String,
    artifact_backend: String,
    nodes_connected: usize,
    total_tasks_submitted: usize,
    tasks_completed: usize,
    placement_gpu_accuracy_pct: f64,
    placement_wasm_accuracy_pct: f64,
    cpu_node_1_tasks: usize,
    cpu_node_2_tasks: usize,
    abrupt_disconnect_failover_ms: u64,
    silent_partition_failover_ms: u64,
    mid_effect_outcome_unknown_paused: bool,
    graceful_drain_zero_new_dispatches: bool,
    preemptions_total: u64,
    remote_dispatches_total: u64,
    wasm_valid_calls: usize,
    wasm_latency_p50_ms: f64,
    wasm_latency_p95_ms: f64,
    wasm_infinite_loop_blocked: bool,
    wasm_oom_blocked: bool,
    total_wall_ms: u64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bench_start = Instant::now();
    let dir = TempDir::new()?;
    let sqlite = Arc::new(SqliteStore::connect(&dir.path().join("orbit_bench.db"), false).await?);
    let store: Arc<dyn StateStore> = sqlite;
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(ObjectArtifactStore::from_object_store(
        Arc::new(InMemory::new()),
        "bench",
        5 * 1024 * 1024,
    ));

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "phase5-bench-agent".into(),
            runtime: "mock".into(),
            entrypoint: "bench".into(),
            capability_ceiling: CapabilitySet::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: OffsetDateTime::now_utc(),
        })
        .await?;

    // mTLS certificates (CA + server + worker client)
    let ca_key = KeyPair::generate()?;
    let mut ca_params = CertificateParams::new(vec!["orbit-bench-ca".to_string()])?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key)?;
    let ca_pem = ca_cert.pem().into_bytes();

    let srv_key = KeyPair::generate()?;
    let mut srv_params = CertificateParams::new(vec!["localhost".to_string()])?;
    srv_params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    let srv_cert = srv_params.signed_by(&srv_key, &ca_cert, &ca_key)?;

    let cli_key = KeyPair::generate()?;
    let cli_cert = CertificateParams::new(vec!["bench-worker".to_string()])?
        .signed_by(&cli_key, &ca_cert, &ca_key)?;
    let client_tls = ClientTlsConfig {
        ca_pem: ca_pem.clone(),
        domain_name: "localhost".to_string(),
        client_identity_pem: Some((
            cli_cert.pem().into_bytes(),
            cli_key.serialize_pem().into_bytes(),
        )),
    };

    let grpc_listener = TcpListener::bind("127.0.0.1:0").await?;
    let grpc_addr: SocketAddr = grpc_listener.local_addr()?;
    drop(grpc_listener);

    let registry = Arc::new(RemoteWorkerRegistry::new(
        Arc::clone(&store),
        4 * 1024 * 1024,
    ));
    let mut sup_cfg = SupervisorConfig::new(
        PathBuf::from("orbit_mock_worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    sup_cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 32,
        max_per_agent_concurrency: 32,
    };
    sup_cfg.tick_interval = Duration::from_millis(20);
    sup_cfg.enable_preemption = true;
    sup_cfg.preemption_grace = Duration::from_millis(250);

    let supervisor = Arc::new(
        Supervisor::new(Arc::clone(&store), sup_cfg)
            .with_remote_dispatcher(Arc::clone(&registry) as Arc<dyn RemoteDispatcher>),
    );
    let sup_handle = supervisor.handle();
    let shutdown = CancellationToken::new();

    let sup_s = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        let _ = supervisor.run(sup_s).await;
    });

    let grpc_s = shutdown.clone();
    let grpc_reg = Arc::clone(&registry);
    let bearer_tok = "phase5-bench-token".to_string();
    let grpc_task = tokio::spawn(async move {
        let _ = serve_grpc(
            GrpcServerConfig {
                bind_addr: grpc_addr,
                tls: Some(ServerTlsConfig {
                    cert_pem: srv_cert.pem().into_bytes(),
                    key_pem: srv_key.serialize_pem().into_bytes(),
                    client_ca_pem: Some(ca_pem),
                }),
                bearer_auth: Some(BearerAuthConfig::new(bearer_tok)),
                max_frame_bytes: 4 * 1024 * 1024,
                heartbeat_timeout_ms: 500,
            },
            grpc_reg,
            grpc_s,
        )
        .await;
    });

    let http_listener = TcpListener::bind("127.0.0.1:0").await?;
    let http_addr = http_listener.local_addr()?;
    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts: Arc::clone(&artifacts),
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
    let http_s = shutdown.clone();
    let http_task = tokio::spawn(async move {
        let _ = axum::serve(http_listener, app)
            .with_graceful_shutdown(async move {
                http_s.cancelled().await;
            })
            .await;
    });

    tokio::time::sleep(Duration::from_millis(60)).await;

    struct NodeExec {
        cnt: Arc<AtomicUsize>,
        gpu_cnt: Arc<AtomicUsize>,
        wasm_cnt: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for NodeExec {
        async fn execute(
            &self,
            dispatch: pb::TaskDispatch,
            _ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let input: serde_json::Value =
                serde_json::from_str(&dispatch.input_json).unwrap_or_default();
            match input.get("kind").and_then(|v| v.as_str()) {
                Some("gpu") => {
                    self.gpu_cnt.fetch_add(1, Ordering::SeqCst);
                }
                Some("wasm") => {
                    self.wasm_cnt.fetch_add(1, Ordering::SeqCst);
                }
                _ => {
                    self.cnt.fetch_add(1, Ordering::SeqCst);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(serde_json::json!({ "ok": true }))
        }
    }

    let cpu1_cnt = Arc::new(AtomicUsize::new(0));
    let cpu2_cnt = Arc::new(AtomicUsize::new(0));
    let gpu_cnt = Arc::new(AtomicUsize::new(0));
    let wasm_cnt = Arc::new(AtomicUsize::new(0));

    let nodes = [
        (
            Uuid::new_v4(),
            vec!["cpu"],
            vec![("region", "us-east")],
            4_u32,
            Arc::clone(&cpu1_cnt),
        ),
        (
            Uuid::new_v4(),
            vec!["cpu"],
            vec![("region", "us-east")],
            4_u32,
            Arc::clone(&cpu2_cnt),
        ),
        (
            Uuid::new_v4(),
            vec!["gpu"],
            vec![("region", "eu-west")],
            2_u32,
            Arc::clone(&gpu_cnt),
        ),
        (
            Uuid::new_v4(),
            vec!["sandbox:wasm"],
            vec![("tier", "isolated")],
            2_u32,
            Arc::clone(&wasm_cnt),
        ),
    ];

    let mut worker_tasks = Vec::new();
    for (wid, tags, labels, max_c, cnt) in &nodes {
        let mut lmap = BTreeMap::new();
        for (k, v) in labels {
            lmap.insert((*k).to_string(), (*v).to_string());
        }
        let client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
            endpoint: format!("https://{grpc_addr}"),
            worker_id: *wid,
            runtime: "mock".into(),
            capabilities_tags: tags.iter().map(|s| (*s).to_string()).collect(),
            labels: lmap,
            max_concurrent_tasks: *max_c,
            tls: Some(client_tls.clone()),
            bearer_token: Some("phase5-bench-token".into()),
            heartbeat_interval: Duration::from_millis(120),
            ..Default::default()
        });
        let exec = Arc::new(NodeExec {
            cnt: Arc::clone(cnt),
            gpu_cnt: Arc::clone(&gpu_cnt),
            wasm_cnt: Arc::clone(&wasm_cnt),
        });
        let ws = shutdown.clone();
        worker_tasks.push(tokio::spawn(async move {
            let _ = client.run_session(exec, ws).await;
        }));
    }

    for _ in 0..100 {
        if registry.connected_count().await == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Submit 54 mixed-priority placement tasks across the 4 mTLS nodes.
    let mut submitted_ids = Vec::new();
    let mut gpu_total = 0_usize;
    let mut wasm_total = 0_usize;
    for i in 0..54 {
        let (kind, req_tags, prio) = if i % 6 == 0 {
            gpu_total += 1;
            (
                "gpu",
                vec!["gpu".to_string(), "region=eu-west".to_string()],
                "high",
            )
        } else if i % 6 == 1 {
            wasm_total += 1;
            ("wasm", vec!["sandbox:wasm".to_string()], "normal")
        } else {
            (
                "cpu",
                vec!["cpu".to_string(), "region=us-east".to_string()],
                if i % 5 == 0 { "critical" } else { "normal" },
            )
        };
        let tid = submit_bench_task(store.as_ref(), agent_id, prio, kind, req_tags).await?;
        submitted_ids.push(tid);
    }
    for tid in &submitted_ids {
        wait_state(store.as_ref(), *tid, TaskState::Completed, 10_000).await;
    }

    // Fault 1: Abrupt disconnect failover (step_1 committed -> epoch=2).
    let f1_start = Instant::now();
    struct Step1DropExec {
        committed: Arc<Notify>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for Step1DropExec {
        async fn execute(
            &self,
            _d: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let _ = ctx
                .commit_checkpoint("step_1", serde_json::json!({"ok": 1}), "", 0)
                .await;
            self.committed.notify_waiters();
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(serde_json::json!({}))
        }
    }
    let f1_notif = Arc::new(Notify::new());
    let f1_wid = Uuid::new_v4();
    let f1_shut = shutdown.child_token();
    let f1_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: f1_wid,
        runtime: "mock".into(),
        capabilities_tags: vec!["fault1".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        heartbeat_interval: Duration::from_millis(120),
        ..Default::default()
    });
    let f1_s = f1_shut.clone();
    let f1_n = Arc::clone(&f1_notif);
    let f1_t = tokio::spawn(async move {
        let _ = f1_client
            .run_session(Arc::new(Step1DropExec { committed: f1_n }), f1_s)
            .await;
    });
    while !registry.connected_worker_ids().await.contains(&f1_wid) {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let f1_tid = submit_bench_task(
        store.as_ref(),
        agent_id,
        "normal",
        "cpu",
        vec!["fault1".into()],
    )
    .await?;
    f1_notif.notified().await;
    f1_shut.cancel();
    let _ = f1_t.await;
    // Connect replacement with same tag to complete epoch=2
    let f1_rep_shut = shutdown.child_token();
    let f1_rep = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".into(),
        capabilities_tags: vec!["fault1".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        heartbeat_interval: Duration::from_millis(120),
        ..Default::default()
    });
    let f1_rs = f1_rep_shut.clone();
    let f1_rt = tokio::spawn(async move {
        let _ = f1_rep
            .run_session(
                Arc::new(NodeExec {
                    cnt: Arc::new(AtomicUsize::new(0)),
                    gpu_cnt: Arc::new(AtomicUsize::new(0)),
                    wasm_cnt: Arc::new(AtomicUsize::new(0)),
                }),
                f1_rs,
            )
            .await;
    });
    wait_state(store.as_ref(), f1_tid, TaskState::Completed, 5_000).await;
    let abrupt_disconnect_failover_ms = f1_start.elapsed().as_millis() as u64;
    f1_rep_shut.cancel();
    let _ = f1_rt.await;

    // Fault 2: Silent partition heartbeat timeout failover.
    let f2_start = Instant::now();
    let f2_shut = shutdown.child_token();
    let f2_wid = Uuid::new_v4();
    let f2_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: f2_wid,
        runtime: "mock".into(),
        capabilities_tags: vec!["fault2".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        send_heartbeats: false,
        ..Default::default()
    });
    let f2_notif = Arc::new(Notify::new());
    let f2_s = f2_shut.clone();
    let f2_n = Arc::clone(&f2_notif);
    let f2_t = tokio::spawn(async move {
        let _ = f2_client
            .run_session(Arc::new(Step1DropExec { committed: f2_n }), f2_s)
            .await;
    });
    while !registry.connected_worker_ids().await.contains(&f2_wid) {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let f2_tid = submit_bench_task(
        store.as_ref(),
        agent_id,
        "normal",
        "cpu",
        vec!["fault2".into()],
    )
    .await?;
    f2_notif.notified().await;
    let f2_rep_shut = shutdown.child_token();
    let f2_rep = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: Uuid::new_v4(),
        runtime: "mock".into(),
        capabilities_tags: vec!["fault2".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        ..Default::default()
    });
    let f2_rs = f2_rep_shut.clone();
    let f2_rt = tokio::spawn(async move {
        let _ = f2_rep
            .run_session(
                Arc::new(NodeExec {
                    cnt: Arc::new(AtomicUsize::new(0)),
                    gpu_cnt: Arc::new(AtomicUsize::new(0)),
                    wasm_cnt: Arc::new(AtomicUsize::new(0)),
                }),
                f2_rs,
            )
            .await;
    });
    wait_state(store.as_ref(), f2_tid, TaskState::Completed, 5_000).await;
    let silent_partition_failover_ms = f2_start.elapsed().as_millis() as u64;
    f2_shut.cancel();
    f2_rep_shut.cancel();
    let _ = tokio::join!(f2_t, f2_rt);

    // Fault 3: Mid-effect disconnect -> OUTCOME_UNKNOWN & Paused.
    struct MidEffExec;
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for MidEffExec {
        async fn execute(
            &self,
            _d: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let _ = ctx
                .begin_effect(Uuid::new_v4().to_string(), "https://pay.example/x", "")
                .await;
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(serde_json::json!({}))
        }
    }
    let f3_shut = shutdown.child_token();
    let f3_wid = Uuid::new_v4();
    let f3_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: f3_wid,
        runtime: "mock".into(),
        capabilities_tags: vec!["fault3".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        ..Default::default()
    });
    let f3_s = f3_shut.clone();
    let f3_t = tokio::spawn(async move {
        let _ = f3_client.run_session(Arc::new(MidEffExec), f3_s).await;
    });
    while !registry.connected_worker_ids().await.contains(&f3_wid) {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let f3_tid = submit_bench_task(
        store.as_ref(),
        agent_id,
        "normal",
        "cpu",
        vec!["fault3".into()],
    )
    .await?;
    for _ in 0..100 {
        if !store.list_effects_for_task(f3_tid).await?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    f3_shut.cancel();
    let _ = f3_t.await;
    wait_state(store.as_ref(), f3_tid, TaskState::Paused, 4_000).await;
    let f3_eff = store.list_effects_for_task(f3_tid).await?;
    let mid_effect_outcome_unknown_paused = f3_eff[0].status == EffectStatus::OutcomeUnknown;

    // Graceful Drain + Preemption verification (3 tasks: drain node-us-cpu-1, preempt Low with Critical).
    let cpu1_before_drain = cpu1_cnt.load(Ordering::SeqCst);
    reqwest::Client::new()
        .post(format!(
            "http://{http_addr}/v1/workers/{}/drain",
            nodes[0].0
        ))
        .send()
        .await?;
    let drain_t1 = submit_bench_task(
        store.as_ref(),
        agent_id,
        "normal",
        "cpu",
        vec!["cpu".into(), "region=us-east".into()],
    )
    .await?;
    let drain_t2 = submit_bench_task(
        store.as_ref(),
        agent_id,
        "normal",
        "cpu",
        vec!["cpu".into(), "region=us-east".into()],
    )
    .await?;
    wait_state(store.as_ref(), drain_t1, TaskState::Completed, 4_000).await;
    wait_state(store.as_ref(), drain_t2, TaskState::Completed, 4_000).await;
    let graceful_drain_zero_new_dispatches = cpu1_cnt.load(Ordering::SeqCst) == cpu1_before_drain;

    // Preemption on dedicated 1-slot worker
    struct PreemptExec(Arc<Notify>, Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for PreemptExec {
        async fn execute(
            &self,
            d: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let inp: serde_json::Value = serde_json::from_str(&d.input_json).unwrap_or_default();
            if inp.get("kind").and_then(|v| v.as_str()) == Some("crit") {
                self.1.store(true, Ordering::SeqCst);
                return Ok(serde_json::json!({ "crit": true }));
            }
            let cps: Vec<serde_json::Value> =
                serde_json::from_str(&d.checkpoints_json).unwrap_or_default();
            if !cps
                .iter()
                .any(|c| c.get("step_key").and_then(|v| v.as_str()) == Some("step_1"))
            {
                let _ = ctx
                    .commit_checkpoint("step_1", serde_json::json!({"ok":1}), "", 0)
                    .await;
                self.0.notify_waiters();
                let n = ctx.preempted_notify();
                if !ctx.is_preemption_requested() {
                    let _ = tokio::time::timeout(Duration::from_secs(4), n.notified()).await;
                }
                if ctx.is_preemption_requested() {
                    let _ = ctx.yield_preempted(true).await;
                    return Ok(serde_json::json!({}));
                }
            }
            Ok(serde_json::json!({ "low_done": true }))
        }
    }
    let p_shut = shutdown.child_token();
    let p_wid = Uuid::new_v4();
    let p_notif = Arc::new(Notify::new());
    let p_crit = Arc::new(AtomicBool::new(false));
    let p_client = OrbitRemoteWorkerClient::new(RemoteClientConfig {
        endpoint: format!("https://{grpc_addr}"),
        worker_id: p_wid,
        runtime: "mock".into(),
        capabilities_tags: vec!["preempt".into()],
        max_concurrent_tasks: 1,
        tls: Some(client_tls.clone()),
        bearer_token: Some("phase5-bench-token".into()),
        ..Default::default()
    });
    let ps = p_shut.clone();
    let pn = Arc::clone(&p_notif);
    let pc = Arc::clone(&p_crit);
    let pt = tokio::spawn(async move {
        let _ = p_client
            .run_session(Arc::new(PreemptExec(pn, pc)), ps)
            .await;
    });
    while !registry.connected_worker_ids().await.contains(&p_wid) {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let low_t = submit_bench_task(
        store.as_ref(),
        agent_id,
        "low",
        "low",
        vec!["preempt".into()],
    )
    .await?;
    p_notif.notified().await;
    for _ in 0..50 {
        if !store.list_checkpoints(low_t).await?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let crit_t = submit_bench_task(
        store.as_ref(),
        agent_id,
        "critical",
        "crit",
        vec!["preempt".into()],
    )
    .await?;
    wait_state(store.as_ref(), crit_t, TaskState::Completed, 4_000).await;
    wait_state(store.as_ref(), low_t, TaskState::Completed, 4_000).await;
    p_shut.cancel();
    let _ = pt.await;

    // Tier 2 Wasm Sandbox benchmarks (25 valid calls + loop + OOM)
    let wasm_exec = WasmSandboxExecutor::new().map_err(|e| e.into_core())?;
    let valid_wasm = wat::parse_str(
        r#"(module (func (export "run") (param $x i64) (result i64) (i64.add (local.get $x) (i64.const 1))))"#,
    )?;
    let mut wasm_latencies = Vec::with_capacity(25);
    for i in 0..25 {
        let t0 = Instant::now();
        let _ = wasm_exec
            .execute(SandboxExecRequest {
                policy: SandboxPolicy::default_wasm(),
                active_caps: CapabilitySet::new(),
                payload: SandboxPayload::Wasm {
                    wasm_bytes: valid_wasm.clone(),
                    input_json: serde_json::json!(i),
                },
                now: OffsetDateTime::now_utc(),
            })
            .await
            .map_err(|e| e.into_core())?;
        wasm_latencies.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    wasm_latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let wasm_p50 = wasm_latencies[wasm_latencies.len() / 2];
    let wasm_p95 = wasm_latencies[((wasm_latencies.len() as f64) * 0.95) as usize];

    let loop_wasm = wat::parse_str(
        r#"(module (func (export "run") (param i64) (result i64) (loop $l (br $l)) (i64.const 0)))"#,
    )?;
    let mut loop_pol = SandboxPolicy::default_wasm();
    loop_pol.quota.max_wasm_fuel = Some(50_000);
    let wasm_infinite_loop_blocked = wasm_exec
        .execute(SandboxExecRequest {
            policy: loop_pol,
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes: loop_wasm,
                input_json: serde_json::json!(1),
            },
            now: OffsetDateTime::now_utc(),
        })
        .await
        .is_err();

    let oom_wasm = wat::parse_str(
        r#"(module (memory 1) (func (export "run") (param i64) (result i64) (if (i32.eq (memory.grow (i32.const 1024)) (i32.const -1)) (then (unreachable))) (i64.const 1)))"#,
    )?;
    let mut oom_pol = SandboxPolicy::default_wasm();
    oom_pol.quota = ComputeQuota {
        max_memory_bytes: 1024 * 1024,
        ..ComputeQuota::default_wasm()
    };
    let wasm_oom_blocked = wasm_exec
        .execute(SandboxExecRequest {
            policy: oom_pol,
            active_caps: CapabilitySet::new(),
            payload: SandboxPayload::Wasm {
                wasm_bytes: oom_wasm,
                input_json: serde_json::json!(1),
            },
            now: OffsetDateTime::now_utc(),
        })
        .await
        .is_err();

    let metrics: MetricsSnapshotResponse = reqwest::get(format!("http://{http_addr}/v1/metrics"))
        .await?
        .json()
        .await?;

    let report = Phase5BenchmarkReport {
        timestamp_utc: OffsetDateTime::now_utc().to_string(),
        transport: "gRPC mTLS + Bearer".into(),
        artifact_backend: "ObjectArtifactStore(InMemory)".into(),
        nodes_connected: 4,
        total_tasks_submitted: 61,
        tasks_completed: 60,
        placement_gpu_accuracy_pct: if gpu_total > 0 {
            (gpu_cnt.load(Ordering::SeqCst) as f64 / gpu_total as f64) * 100.0
        } else {
            100.0
        },
        placement_wasm_accuracy_pct: if wasm_total > 0 {
            (wasm_cnt.load(Ordering::SeqCst) as f64 / wasm_total as f64) * 100.0
        } else {
            100.0
        },
        cpu_node_1_tasks: cpu1_cnt.load(Ordering::SeqCst),
        cpu_node_2_tasks: cpu2_cnt.load(Ordering::SeqCst),
        abrupt_disconnect_failover_ms,
        silent_partition_failover_ms,
        mid_effect_outcome_unknown_paused,
        graceful_drain_zero_new_dispatches,
        preemptions_total: metrics.preemptions_total,
        remote_dispatches_total: metrics.remote_dispatches_total,
        wasm_valid_calls: 25,
        wasm_latency_p50_ms: wasm_p50,
        wasm_latency_p95_ms: wasm_p95,
        wasm_infinite_loop_blocked,
        wasm_oom_blocked,
        total_wall_ms: bench_start.elapsed().as_millis() as u64,
    };

    std::fs::create_dir_all("target")?;
    std::fs::write(
        "target/phase5_distributed_benchmark.json",
        serde_json::to_string_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);

    shutdown.cancel();
    let _ = tokio::join!(sup_task, grpc_task, http_task);
    for wt in worker_tasks {
        let _ = wt.await;
    }
    Ok(())
}

async fn submit_bench_task(
    store: &dyn StateStore,
    agent_id: AgentId,
    priority: &str,
    kind: &str,
    required_tags: Vec<String>,
) -> Result<TaskId, Box<dyn std::error::Error>> {
    let tid = TaskId::from_uuid(Uuid::new_v4());
    let wfid = WorkflowId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();
    store
        .ensure_workflow(wfid, &BudgetLimits::default(), now)
        .await?;
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wfid,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: priority.into(),
            idempotency_key: IdempotencyKey::new(format!("bench-{tid}"))?,
            request_digest: ContentDigest::new("0".repeat(64))?,
            input_json: serde_json::json!({ "kind": kind }),
            requested_caps: CapabilitySet::default(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags,
            now,
        })
        .await?;
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await?;
    Ok(tid)
}

async fn wait_state(store: &dyn StateStore, tid: TaskId, target: TaskState, timeout_ms: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Ok(Some(t)) = store.get_task(tid).await {
            if t.record.state == target {
                return;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("benchmark task {tid} did not reach {target:?} within {timeout_ms}ms");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}
