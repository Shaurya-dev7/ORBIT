//! Phase 5 Step 5.4 Ã¢â‚¬â€ `$0` Multi-Node Placement, Load Balancing, Drain,
//! Silent-Partition Heartbeat Reaper & Cooperative Preemption E2E tests.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ContentDigest, IdempotencyKey,
    TaskId, TaskState, TaskTransitionTrigger, WorkflowId,
};
use orbit_grpc::client::{
    OrbitRemoteWorkerClient, RemoteClientConfig, RemoteTaskContext, RemoteTaskExecutor,
    RemoteTaskFailure,
};
use orbit_grpc::pb;
use orbit_grpc::server::{serve_grpc, GrpcServerConfig, RemoteWorkerRegistry};
use orbit_protocol::{MetricsSnapshotResponse, WorkerDto};
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{
    default_ipc_address, RemoteDispatcher, SchedulerConfig, Supervisor, SupervisorConfig,
};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct TestCluster {
    _dir: TempDir,
    store: Arc<dyn StateStore>,
    agent_id: AgentId,
    registry: Arc<RemoteWorkerRegistry>,
    grpc_addr: SocketAddr,
    http_addr: SocketAddr,
    shutdown: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl TestCluster {
    async fn start(heartbeat_timeout_ms: u64, max_global_concurrency: usize) -> Self {
        let dir = TempDir::new().unwrap();
        let sqlite = Arc::new(
            SqliteStore::connect(&dir.path().join("orbit.db"), false)
                .await
                .unwrap(),
        );
        let store: Arc<dyn StateStore> = sqlite;
        let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&AgentSpec {
                agent_id,
                version: "1.0.0".to_string(),
                name: "multinode-agent".to_string(),
                runtime: "mock".to_string(),
                entrypoint: "mock_entry".to_string(),
                capability_ceiling: CapabilitySet::default(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: OffsetDateTime::now_utc(),
            })
            .await
            .unwrap();

        let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let grpc_addr = grpc_listener.local_addr().unwrap();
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
            max_global_concurrency,
            max_per_agent_concurrency: max_global_concurrency,
        };
        sup_cfg.tick_interval = Duration::from_millis(30);
        sup_cfg.enable_preemption = true;
        sup_cfg.preemption_grace = Duration::from_millis(400);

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
        let grpc_task = tokio::spawn(async move {
            let _ = serve_grpc(
                GrpcServerConfig {
                    bind_addr: grpc_addr,
                    tls: None,
                    bearer_auth: None,
                    max_frame_bytes: 4 * 1024 * 1024,
                    heartbeat_timeout_ms,
                },
                grpc_reg,
                grpc_s,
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
        let http_s = shutdown.clone();
        let http_task = tokio::spawn(async move {
            let _ = axum::serve(http_listener, app)
                .with_graceful_shutdown(async move {
                    http_s.cancelled().await;
                })
                .await;
        });

        // Give listeners a brief moment to bind.
        tokio::time::sleep(Duration::from_millis(50)).await;

        Self {
            _dir: dir,
            store,
            agent_id,
            registry,
            grpc_addr,
            http_addr,
            shutdown,
            tasks: vec![sup_task, grpc_task, http_task],
        }
    }

    async fn connect_worker(
        &mut self,
        worker_id: Uuid,
        tags: &[&str],
        labels: &[(&str, &str)],
        max_concurrent_tasks: u32,
        send_heartbeats: bool,
        exec: Arc<dyn RemoteTaskExecutor>,
    ) {
        let mut label_map = BTreeMap::new();
        for (k, v) in labels {
            label_map.insert((*k).to_string(), (*v).to_string());
        }
        let cfg = RemoteClientConfig {
            endpoint: format!("http://{}", self.grpc_addr),
            worker_id,
            runtime: "mock".to_string(),
            hostname: Some(format!("host-{worker_id}")),
            capabilities_tags: tags.iter().map(|s| (*s).to_string()).collect(),
            labels: label_map,
            max_concurrent_tasks,
            heartbeat_interval: Duration::from_millis(120),
            send_heartbeats,
            ..Default::default()
        };
        let client = OrbitRemoteWorkerClient::new(cfg);
        let s = self.shutdown.clone();
        self.tasks.push(tokio::spawn(async move {
            let _ = client.run_session(exec, s).await;
        }));
        for _ in 0..100 {
            if self
                .registry
                .connected_worker_ids()
                .await
                .contains(&worker_id)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("worker {worker_id} failed to register");
    }

    async fn submit_task(&self, priority: &str, required_tags: &[&str]) -> TaskId {
        let task_id = TaskId::from_uuid(Uuid::new_v4());
        let workflow_id = WorkflowId::from_uuid(Uuid::new_v4());
        let now = OffsetDateTime::now_utc();
        self.store
            .ensure_workflow(workflow_id, &BudgetLimits::default(), now)
            .await
            .unwrap();
        self.store
            .submit_task(SubmitTaskParams {
                task_id,
                workflow_id,
                agent_id: self.agent_id,
                agent_version: "1.0.0".to_string(),
                priority: priority.to_string(),
                idempotency_key: IdempotencyKey::new(format!("idem-{task_id}")).unwrap(),
                request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
                input_json: serde_json::json!({ "priority": priority }),
                requested_caps: CapabilitySet::default(),
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: required_tags.iter().map(|s| (*s).to_string()).collect(),
                now,
            })
            .await
            .unwrap();
        self.store
            .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
            .await
            .unwrap();
        task_id
    }

    async fn wait_for_state(&self, task_id: TaskId, target: TaskState, timeout_ms: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if let Some(t) = self.store.get_task(task_id).await.unwrap() {
                if t.record.state == target {
                    return;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                let actual = self
                    .store
                    .get_task(task_id)
                    .await
                    .unwrap()
                    .map(|t| (t.record.state, t.record.attempt_epoch.as_u64()));
                let cps: Vec<String> = self
                    .store
                    .list_checkpoints(task_id)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|c| c.step_key.as_str().to_string())
                    .collect();
                panic!("task {task_id} did not reach {target:?} within {timeout_ms}ms (actual={actual:?}, cps={cps:?})");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn shutdown(self) {
        self.shutdown.cancel();
        for t in self.tasks {
            let _ = t.await;
        }
    }
}

struct RecordingExec {
    label: String,
    count: Arc<AtomicUsize>,
    delay_ms: u64,
}

#[async_trait::async_trait]
impl RemoteTaskExecutor for RecordingExec {
    async fn execute(
        &self,
        _dispatch: pb::TaskDispatch,
        _ctx: RemoteTaskContext,
    ) -> Result<serde_json::Value, RemoteTaskFailure> {
        self.count.fetch_add(1, Ordering::SeqCst);
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        Ok(serde_json::json!({ "node": self.label }))
    }
}

#[tokio::test]
async fn placement_constraints_and_unschedulable_metric() {
    let mut cluster = TestCluster::start(15_000, 8).await;
    let a_id = Uuid::new_v4();
    let b_id = Uuid::new_v4();
    let a_cnt = Arc::new(AtomicUsize::new(0));
    let b_cnt = Arc::new(AtomicUsize::new(0));

    cluster
        .connect_worker(
            a_id,
            &["cpu"],
            &[("region", "us-east")],
            4,
            true,
            Arc::new(RecordingExec {
                label: "A".into(),
                count: Arc::clone(&a_cnt),
                delay_ms: 0,
            }),
        )
        .await;
    cluster
        .connect_worker(
            b_id,
            &["gpu"],
            &[("region", "eu-west")],
            4,
            true,
            Arc::new(RecordingExec {
                label: "B".into(),
                count: Arc::clone(&b_cnt),
                delay_ms: 0,
            }),
        )
        .await;

    let gpu_task = cluster
        .submit_task("normal", &["gpu", "region=eu-west"])
        .await;
    let tpu_task = cluster.submit_task("normal", &["tpu"]).await;

    cluster
        .wait_for_state(gpu_task, TaskState::Completed, 4_000)
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    assert_eq!(a_cnt.load(Ordering::SeqCst), 0);
    assert_eq!(b_cnt.load(Ordering::SeqCst), 1);

    let tpu_rec = cluster.store.get_task(tpu_task).await.unwrap().unwrap();
    assert_eq!(tpu_rec.record.state, TaskState::Queued);

    let metrics: MetricsSnapshotResponse =
        reqwest::get(format!("http://{}/v1/metrics", cluster.http_addr))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(metrics.unschedulable_placement_tasks, 1);
    assert_eq!(metrics.remote_dispatches_total, 1);

    cluster.shutdown().await;
}

#[tokio::test]
async fn least_loaded_load_balancing_across_three_nodes() {
    let mut cluster = TestCluster::start(15_000, 12).await;
    let mut counts = Vec::new();
    for i in 0..3 {
        let cnt = Arc::new(AtomicUsize::new(0));
        counts.push(Arc::clone(&cnt));
        cluster
            .connect_worker(
                Uuid::new_v4(),
                &[],
                &[],
                2,
                true,
                Arc::new(RecordingExec {
                    label: format!("N{i}"),
                    count: cnt,
                    delay_ms: 250,
                }),
            )
            .await;
    }

    let mut tids = Vec::new();
    for _ in 0..6 {
        tids.push(cluster.submit_task("normal", &[]).await);
    }
    for tid in tids {
        cluster
            .wait_for_state(tid, TaskState::Completed, 5_000)
            .await;
    }

    let per_node: Vec<usize> = counts.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    assert_eq!(per_node, vec![2, 2, 2], "expected even 2/2/2 load balance");

    cluster.shutdown().await;
}

#[tokio::test]
async fn graceful_node_drain_finishes_inflight_and_stops_new_dispatches() {
    struct GateExec {
        count: Arc<AtomicUsize>,
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for GateExec {
        async fn execute(
            &self,
            _dispatch: pb::TaskDispatch,
            _ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            self.count.fetch_add(1, Ordering::SeqCst);
            self.started.notify_waiters();
            self.release.notified().await;
            Ok(serde_json::json!({ "ok": true }))
        }
    }

    let mut cluster = TestCluster::start(15_000, 8).await;
    let a_id = Uuid::new_v4();
    let b_id = Uuid::new_v4();
    let a_cnt = Arc::new(AtomicUsize::new(0));
    let b_cnt = Arc::new(AtomicUsize::new(0));
    let a_started = Arc::new(Notify::new());
    let a_release = Arc::new(Notify::new());

    cluster
        .connect_worker(
            a_id,
            &[],
            &[],
            2,
            true,
            Arc::new(GateExec {
                count: Arc::clone(&a_cnt),
                started: Arc::clone(&a_started),
                release: Arc::clone(&a_release),
            }),
        )
        .await;

    let t1 = cluster.submit_task("normal", &[]).await;
    tokio::time::timeout(Duration::from_secs(3), a_started.notified())
        .await
        .expect("task 1 should start on A");

    // Drain Node A via HTTP API
    let drain_resp: WorkerDto = reqwest::Client::new()
        .post(format!(
            "http://{}/v1/workers/{a_id}/drain",
            cluster.http_addr
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(drain_resp.draining);

    // Now connect healthy Node B
    cluster
        .connect_worker(
            b_id,
            &[],
            &[],
            4,
            true,
            Arc::new(RecordingExec {
                label: "B".into(),
                count: Arc::clone(&b_cnt),
                delay_ms: 0,
            }),
        )
        .await;

    let t2 = cluster.submit_task("normal", &[]).await;
    let t3 = cluster.submit_task("normal", &[]).await;
    let t4 = cluster.submit_task("normal", &[]).await;

    for tid in [t2, t3, t4] {
        cluster
            .wait_for_state(tid, TaskState::Completed, 4_000)
            .await;
    }

    // Release Task 1 on drained Node A Ã¢â‚¬â€ it must finish cleanly
    a_release.notify_waiters();
    cluster
        .wait_for_state(t1, TaskState::Completed, 4_000)
        .await;

    assert_eq!(a_cnt.load(Ordering::SeqCst), 1);
    assert_eq!(b_cnt.load(Ordering::SeqCst), 3);

    cluster.shutdown().await;
}

#[tokio::test]
async fn silent_partition_heartbeat_timeout_reaps_and_fails_over() {
    struct FrozenAfterStep1Exec {
        step1_committed: Arc<Notify>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for FrozenAfterStep1Exec {
        async fn execute(
            &self,
            _dispatch: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let _ = ctx
                .commit_checkpoint("step_1", serde_json::json!({"saved": true}), "", 0)
                .await;
            self.step1_committed.notify_waiters();
            // Keep stream open without completing (simulates silent partition / frozen VM).
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(serde_json::json!({}))
        }
    }

    struct ResumeExec {
        steps_executed: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for ResumeExec {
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
            }
            self.steps_executed.fetch_add(1, Ordering::SeqCst);
            let _ = ctx
                .commit_checkpoint("step_2", serde_json::json!({"resumed": true}), "", 0)
                .await;
            Ok(serde_json::json!({ "skipped_step1": has_step1 }))
        }
    }

    // Short 450ms heartbeat timeout so partition failover completes rapidly.
    let mut cluster = TestCluster::start(450, 4).await;
    let a_id = Uuid::new_v4();
    let step1_committed = Arc::new(Notify::new());

    // Node A suppresses heartbeats (send_heartbeats = false)
    cluster
        .connect_worker(
            a_id,
            &[],
            &[],
            1,
            false,
            Arc::new(FrozenAfterStep1Exec {
                step1_committed: Arc::clone(&step1_committed),
            }),
        )
        .await;

    let task_id = cluster.submit_task("normal", &[]).await;
    tokio::time::timeout(Duration::from_secs(3), step1_committed.notified())
        .await
        .expect("Node A should commit step_1");

    // Connect healthy surviving Node B
    let b_steps = Arc::new(AtomicUsize::new(0));
    cluster
        .connect_worker(
            Uuid::new_v4(),
            &[],
            &[],
            2,
            true,
            Arc::new(ResumeExec {
                steps_executed: Arc::clone(&b_steps),
            }),
        )
        .await;

    // Reaper evicts silent Node A and fails over task to Node B on epoch=2
    cluster
        .wait_for_state(task_id, TaskState::Completed, 5_000)
        .await;
    let rec = cluster.store.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(rec.record.attempt_epoch.as_u64(), 2);
    assert_eq!(b_steps.load(Ordering::SeqCst), 1, "Node B must skip step_1");

    cluster.shutdown().await;
}

#[tokio::test]
async fn cooperative_preemption_critical_preempts_low_preserves_checkpoints() {
    struct PreemptableExec {
        low_started: Arc<Notify>,
        crit_done: Arc<AtomicBool>,
        low_steps: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for PreemptableExec {
        async fn execute(
            &self,
            dispatch: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let input: serde_json::Value =
                serde_json::from_str(&dispatch.input_json).unwrap_or_default();
            if input.get("priority").and_then(|v| v.as_str()) == Some("critical") {
                self.crit_done.store(true, Ordering::SeqCst);
                return Ok(serde_json::json!({ "critical": true }));
            }

            let cps: Vec<serde_json::Value> =
                serde_json::from_str(&dispatch.checkpoints_json).unwrap_or_default();
            let has_step1 = cps
                .iter()
                .any(|c| c.get("step_key").and_then(|v| v.as_str()) == Some("step_1"));
            if !has_step1 {
                self.low_steps.fetch_add(1, Ordering::SeqCst);
                let _ = ctx
                    .commit_checkpoint("step_1", serde_json::json!({"ok": 1}), "", 0)
                    .await;
                self.low_started.notify_waiters();
                let notify = ctx.preempted_notify();
                if !ctx.is_preemption_requested() {
                    let _ = tokio::time::timeout(Duration::from_secs(5), notify.notified()).await;
                }
                if ctx.is_preemption_requested() {
                    let _ = ctx.yield_preempted(true).await;
                    return Ok(serde_json::json!({}));
                }
            }
            self.low_steps.fetch_add(1, Ordering::SeqCst);
            let _ = ctx
                .commit_checkpoint("step_2", serde_json::json!({"ok": 2}), "", 0)
                .await;
            Ok(serde_json::json!({ "low_done": true, "skipped_step1": has_step1 }))
        }
    }

    let mut cluster = TestCluster::start(15_000, 1).await;
    let low_started = Arc::new(Notify::new());
    let crit_done = Arc::new(AtomicBool::new(false));
    let low_steps = Arc::new(AtomicUsize::new(0));

    cluster
        .connect_worker(
            Uuid::new_v4(),
            &[],
            &[],
            1,
            true,
            Arc::new(PreemptableExec {
                low_started: Arc::clone(&low_started),
                crit_done: Arc::clone(&crit_done),
                low_steps: Arc::clone(&low_steps),
            }),
        )
        .await;

    let low_task = cluster.submit_task("low", &[]).await;
    tokio::time::timeout(Duration::from_secs(3), low_started.notified())
        .await
        .expect("low task should start and checkpoint step_1");
    for _ in 0..50 {
        if !cluster
            .store
            .list_checkpoints(low_task)
            .await
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let crit_task = cluster.submit_task("critical", &[]).await;
    cluster
        .wait_for_state(crit_task, TaskState::Completed, 4_000)
        .await;
    assert!(crit_done.load(Ordering::SeqCst));

    cluster
        .wait_for_state(low_task, TaskState::Completed, 5_000)
        .await;
    let low_rec = cluster.store.get_task(low_task).await.unwrap().unwrap();
    assert!(low_rec.record.attempt_epoch.as_u64() >= 2);
    // step_1 on epoch=1, step_2 on epoch=2 => 2 total steps (never repeated step_1)
    assert_eq!(low_steps.load(Ordering::SeqCst), 2);

    let metrics: MetricsSnapshotResponse =
        reqwest::get(format!("http://{}/v1/metrics", cluster.http_addr))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert!(metrics.preemptions_total >= 1);

    cluster.shutdown().await;
}

#[tokio::test]
async fn preemption_inv05_guard_skips_inflight_effect() {
    struct InflightEffectExec {
        effect_started: Arc<Notify>,
        release_effect: Arc<Notify>,
        crit_completed: Arc<AtomicBool>,
    }
    #[async_trait::async_trait]
    impl RemoteTaskExecutor for InflightEffectExec {
        async fn execute(
            &self,
            dispatch: pb::TaskDispatch,
            ctx: RemoteTaskContext,
        ) -> Result<serde_json::Value, RemoteTaskFailure> {
            let input: serde_json::Value =
                serde_json::from_str(&dispatch.input_json).unwrap_or_default();
            if input.get("priority").and_then(|v| v.as_str()) == Some("critical") {
                self.crit_completed.store(true, Ordering::SeqCst);
                return Ok(serde_json::json!({ "critical": true }));
            }
            let eff_id = Uuid::new_v4().to_string();
            let _ = ctx
                .begin_effect(&eff_id, "https://billing.example/charge", "")
                .await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            self.effect_started.notify_waiters();
            self.release_effect.notified().await;
            let _ = ctx
                .complete_effect(&eff_id, true, serde_json::json!({"tx":"ok"}), "")
                .await;
            Ok(serde_json::json!({ "low_done": true }))
        }
    }

    let mut cluster = TestCluster::start(15_000, 1).await;
    let effect_started = Arc::new(Notify::new());
    let release_effect = Arc::new(Notify::new());
    let crit_completed = Arc::new(AtomicBool::new(false));

    cluster
        .connect_worker(
            Uuid::new_v4(),
            &[],
            &[],
            1,
            true,
            Arc::new(InflightEffectExec {
                effect_started: Arc::clone(&effect_started),
                release_effect: Arc::clone(&release_effect),
                crit_completed: Arc::clone(&crit_completed),
            }),
        )
        .await;

    let low_task = cluster.submit_task("low", &[]).await;
    tokio::time::timeout(Duration::from_secs(3), effect_started.notified())
        .await
        .expect("low task should begin in_flight effect");

    let crit_task = cluster.submit_task("critical", &[]).await;
    // Wait briefly Ã¢â‚¬â€ INV-05 MUST block preemption while effect is in_flight!
    tokio::time::sleep(Duration::from_millis(350)).await;
    let crit_mid = cluster.store.get_task(crit_task).await.unwrap().unwrap();
    assert_eq!(crit_mid.record.state, TaskState::Queued);
    assert!(!crit_completed.load(Ordering::SeqCst));

    let metrics_mid: MetricsSnapshotResponse =
        reqwest::get(format!("http://{}/v1/metrics", cluster.http_addr))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(metrics_mid.preemptions_total, 0);

    // Release effect Ã¢â‚¬â€ Low finishes cleanly, then Critical runs and completes!
    release_effect.notify_waiters();
    cluster
        .wait_for_state(low_task, TaskState::Completed, 4_000)
        .await;
    cluster
        .wait_for_state(crit_task, TaskState::Completed, 4_000)
        .await;
    assert!(crit_completed.load(Ordering::SeqCst));

    cluster.shutdown().await;
}
