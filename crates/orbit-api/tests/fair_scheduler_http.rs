//! HTTP admission backpressure (`429 BACKPRESSURE`) and scheduler metrics E2E test.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{AgentId, BudgetLimits, IdempotencyKey, WorkflowId};
use orbit_protocol::{
    ApiErrorResponse, MetricsSnapshotResponse, RegisterAgentRequest, SubmitTaskRequest,
    TaskPriority, TaskResponse,
};
use orbit_state::{LocalArtifactStore, SqliteStore};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn find_mock_worker_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

async fn http_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    body: Option<&Req>,
) -> (StatusCode, Resp) {
    let mut builder = Request::builder().method(method).uri(url);
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(serde_json::to_vec(b).unwrap()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = client
        .request(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).expect("valid JSON response");
    (status, parsed)
}

#[tokio::test]
async fn admission_backpressure_returns_429_and_tracks_metrics() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 1,
        max_per_agent_concurrency: 1,
    };
    cfg.max_queue_depth = 3;
    cfg.tick_interval = Duration::from_millis(50);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let sup_handle = supervisor.handle();
    let shutdown = CancellationToken::new();
    let sup_shut = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        supervisor.run(sup_shut).await.unwrap();
    });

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

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_shut = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                srv_shut.cancelled().await;
            })
            .await
            .unwrap();
    });

    let client = Client::builder(TokioExecutor::new()).build_http();
    let base = format!("http://{addr}");

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let reg = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".into(),
        name: "bp-agent".into(),
        runtime: "rust-mock".into(),
        entrypoint: "mock:run".into(),
        capability_ceiling: vec![],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let (st, _): (StatusCode, serde_json::Value) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/agents"),
        Some(&reg),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Submit 1 slow running blocker + wait until it enters Running, then fill max_queue_depth = 3
    let blocker_req = SubmitTaskRequest {
        workflow_id: wf_id,
        agent_id,
        agent_version: "1.0.0".into(),
        idempotency_key: IdempotencyKey::new("bp-blocker").unwrap(),
        priority: TaskPriority::Normal,
        input: serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 600}),
        requested_capabilities: vec![],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: None,
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let (st, _): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&blocker_req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Wait briefly until the blocker leaves Queued and becomes Running
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !store
            .list_tasks_by_state(orbit_core::TaskState::Running)
            .await
            .unwrap()
            .is_empty()
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Queue 3 tasks (max_queue_depth = 3)
    for i in 0..3 {
        let req = SubmitTaskRequest {
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            idempotency_key: IdempotencyKey::new(format!("bp-q-{i}")).unwrap(),
            priority: TaskPriority::Normal,
            input: serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 400}),
            requested_capabilities: vec![],
            budget_override: None,
            deadline_at: None,
            required_tags: vec![],
            supervision_policy: None,
            auto_steer_topics: Vec::new(),
            worker_card_id: None,
            expected_card_digest: None,
        };
        let (st, _): (StatusCode, TaskResponse) = http_json(
            &client,
            Method::POST,
            &format!("{base}/v1/tasks"),
            Some(&req),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // 4th queued task must be rejected with HTTP 429 + retryable BACKPRESSURE
    let overflow_req = SubmitTaskRequest {
        workflow_id: wf_id,
        agent_id,
        agent_version: "1.0.0".into(),
        idempotency_key: IdempotencyKey::new("bp-overflow").unwrap(),
        priority: TaskPriority::Normal,
        input: serde_json::json!({"behavior": "succeed"}),
        requested_capabilities: vec![],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: None,
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&overflow_req),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err.code, "BACKPRESSURE");
    assert!(err.retryable);

    let (st, metrics): (StatusCode, MetricsSnapshotResponse) =
        http_json::<(), _>(&client, Method::GET, &format!("{base}/v1/metrics"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(metrics.backpressure_rejections_total >= 1);
    assert_eq!(metrics.queue_depth, 3);
    assert_eq!(metrics.per_priority_queued.normal, 3);

    shutdown.cancel();
    let _ = sup_task.await;
    let _ = srv_task.await;
}
