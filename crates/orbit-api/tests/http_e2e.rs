//! End-to-end HTTP Control Plane tests booting the Axum router on `127.0.0.1:0`
//! and executing real spawned OS worker processes.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{AgentId, BudgetLimits, IdempotencyKey, TaskState, WorkflowId};
use orbit_protocol::{
    AgentResponse, ExecutionEventsResponse, HealthResponse, RegisterAgentRequest,
    SubmitTaskRequest, TaskPriority, TaskResponse,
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

async fn http_json<B: serde::Serialize, R: serde::de::DeserializeOwned>(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    body: Option<&B>,
) -> (StatusCode, R) {
    let bytes = match body {
        Some(b) => serde_json::to_vec(b).unwrap(),
        None => Vec::new(),
    };
    let req = Request::builder()
        .method(method)
        .uri(url)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(bytes)))
        .unwrap();

    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: R = serde_json::from_slice(&raw).unwrap_or_else(|e| {
        panic!(
            "failed to parse JSON ({status}): {e} Ã¢â‚¬â€ body: {}",
            String::from_utf8_lossy(&raw)
        )
    });
    (status, parsed)
}

#[tokio::test]
async fn http_e2e_agent_task_idempotency_and_event_timeline() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit_http.db");
    let store: Arc<dyn orbit_state::StateStore> =
        Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg.tick_interval = Duration::from_millis(15);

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

    // 1. Health check (including Phase 2.1 storage diagnostics)
    let (st, health): (StatusCode, HealthResponse) =
        http_json::<(), _>(&client, Method::GET, &format!("{base}/v1/health"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(health.wal_enabled);
    let storage = health.storage.expect("storage diagnostics present");
    assert_eq!(storage.status, "healthy");
    assert!(
        storage.reader_pool_ok
            && storage.writer_pool_ok
            && storage.integrity_ok
            && storage.artifact_store_ok
    );

    // 2. Register agent
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let reg_req = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".to_string(),
        name: "http-agent".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "http:run".to_string(),
        capability_ceiling: vec![],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let (st, agent_resp): (StatusCode, AgentResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/agents"),
        Some(&reg_req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(agent_resp.agent_id, agent_id);

    // 3. Submit task twice with same idempotency_key -> identical task_id
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let sub_req = SubmitTaskRequest {
        workflow_id: wf_id,
        agent_id,
        agent_version: "1.0.0".to_string(),
        idempotency_key: IdempotencyKey::new("http-idem-1").unwrap(),
        priority: TaskPriority::High,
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
    let (st1, t1): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&sub_req),
    )
    .await;
    let (st2, t2): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&sub_req),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED);
    assert_eq!(st2, StatusCode::CREATED);
    assert_eq!(t1.task_id, t2.task_id);

    // 4. Poll until COMPLETED
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (st, cur): (StatusCode, TaskResponse) = http_json::<(), _>(
            &client,
            Method::GET,
            &format!("{base}/v1/tasks/{}", t1.task_id),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if cur.state == TaskState::Completed {
            assert_eq!(cur.attempt_epoch.as_u64(), 1);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for HTTP task"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 5. Verify gapless event timeline
    let (st, evs): (StatusCode, ExecutionEventsResponse) = http_json::<(), _>(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{}/events", t1.task_id),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(evs.events.len() >= 4); // Created, Queued, Running, CheckpointCommitted, Completed
    for w in evs.events.windows(2) {
        assert!(w[0].seq_id < w[1].seq_id);
    }

    shutdown.cancel();
    let _ = srv_task.await;
    let _ = sup_task.await;
}
