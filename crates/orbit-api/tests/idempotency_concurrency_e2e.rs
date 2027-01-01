use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{AgentId, BudgetLimits, IdempotencyKey, TaskPriority, WorkflowId};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{RegisterAgentRequest, SubmitTaskRequest};
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn concurrent_identical_idempotency_key_creates_strictly_one_task() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("idem_race.db");
    let store: Arc<dyn StateStore> =
        Arc::new(SqliteStore::connect(&db_path, false).await.expect("sqlite"));
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(SecretVault::new());
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            vault,
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gateway"),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(OpsRuntimeState::from_env(AuthMode::Local));
    let state = AppState {
        store,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::Local,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        draining: Arc::new(AtomicBool::new(false)),
        ops,
        cors_origins: vec![],
        ui_dir: None,
    };
    let app = build_router(state);

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let reg_req = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".to_string(),
        name: "idem-agent".to_string(),
        runtime: "python".to_string(),
        entrypoint: "mod:fn".to_string(),
        capability_ceiling: vec![],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let reg_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/agents")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_string(&reg_req).expect("json")))
                .expect("reg req"),
        )
        .await
        .expect("reg resp");
    assert_eq!(reg_res.status(), StatusCode::CREATED);

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let sub_req = SubmitTaskRequest {
        workflow_id: wf_id,
        agent_id,
        agent_version: "1.0.0".to_string(),
        idempotency_key: IdempotencyKey::new(format!("idem-race-{}", Uuid::new_v4())).expect("key"),
        priority: TaskPriority::Normal,
        input: serde_json::json!({ "hello": "world" }),
        requested_capabilities: vec![],
        budget_override: None,
        deadline_at: None,
        required_tags: vec![],
        supervision_policy: None,
        auto_steer_topics: Vec::new(),
        worker_card_id: None,
        expected_card_digest: None,
    };
    let task_body = serde_json::to_string(&sub_req).expect("task json");

    let mut handles = Vec::with_capacity(10);
    for _ in 0..10 {
        let app_c = app.clone();
        let body_c = task_body.clone();
        handles.push(tokio::spawn(async move {
            let res = app_c
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/tasks")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body_c))
                        .expect("task req"),
                )
                .await
                .expect("task resp");
            let status = res.status();
            let bytes = res.into_body().collect().await.expect("body").to_bytes();
            let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            (status, val)
        }));
    }

    let mut task_ids = std::collections::HashSet::new();
    let mut created_count = 0usize;
    for h in handles {
        let (status, val) = h.await.expect("join");
        assert!(
            status == StatusCode::CREATED
                || status == StatusCode::OK
                || status == StatusCode::CONFLICT,
            "Unexpected status {status}: {val}"
        );
        if status == StatusCode::CREATED {
            created_count += 1;
        }
        if let Some(tid) = val.get("task_id").and_then(|v| v.as_str()) {
            task_ids.insert(tid.to_string());
        }
    }

    assert!(
        created_count >= 1,
        "At least one request must create the task"
    );
    assert_eq!(
        task_ids.len(),
        1,
        "10 concurrent requests with identical idempotency_key must produce strictly 1 task_id, got {task_ids:?}"
    );
}
