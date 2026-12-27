//! Phase 6 Step 6.3: Dashboard Summary, Pending Approvals, Tenant-Scoped SSE, CORS & SPA Hosting.

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilitySet,
    ContentDigest, EffectId, EffectRecord, EffectStatus, EffectTransition, EventKind,
    ExecutionMode, IdempotencyKey, Role, TaskId, TaskTransitionTrigger, TenantId, TenantRecord,
    TenantStatus, ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolSpec,
    ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_state::{
    CreateApiKeyParams, LocalArtifactStore, RecordEventParams, SqliteStore, StateStore,
    SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_ui_server(
    auth_config: AuthConfig,
    ui_dir: Option<std::path::PathBuf>,
    cors_origins: Vec<String>,
) -> (String, Arc<dyn StateStore>, TempDir) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("ui.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config,
        ui_dir,
        cors_origins,
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), store, dir)
}

#[tokio::test]
async fn dashboard_approvals_cors_and_static_spa_hosting() {
    let ui_tmp = TempDir::new().unwrap();
    std::fs::create_dir_all(ui_tmp.path().join("assets")).unwrap();
    std::fs::write(
        ui_tmp.path().join("index.html"),
        "<!doctype html><html><body>ORBIT OPS</body></html>",
    )
    .unwrap();
    std::fs::write(ui_tmp.path().join("assets/app.js"), "console.log('orbit');").unwrap();

    let (base, store, _dir) = spawn_ui_server(
        AuthConfig::default(),
        Some(ui_tmp.path().to_path_buf()),
        vec!["http://localhost:5173".into()],
    )
    .await;

    let now = OffsetDateTime::now_utc();
    let aid = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".into(),
            name: "dash-agent".into(),
            runtime: "mock".into(),
            entrypoint: "mock:ok".into(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("dash-1").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();

    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            tid,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();

    // Seed an OUTCOME_UNKNOWN effect + a quarantined tool
    let eid = EffectId::from_uuid(Uuid::new_v4());
    store
        .begin_effect(
            &EffectRecord {
                effect_id: eid,
                task_id: tid,
                attempt_epoch: AttemptEpoch::new(1),
                capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny)
                    .unwrap(),
                idempotency_key: IdempotencyKey::new("eff-1").unwrap(),
                request_digest: ContentDigest::new("1".repeat(64)).unwrap(),
                status: EffectStatus::Pending,
                receipt_ref: None,
                resolution_source: None,
                updated_at: now,
            },
            now,
        )
        .await
        .unwrap();
    store
        .transition_effect(
            eid,
            Some(AttemptEpoch::new(1)),
            EffectTransition::MarkOutcomeUnknown,
            now,
        )
        .await
        .unwrap();

    let tool_id = ToolId::from_uuid(Uuid::new_v4());
    store
        .register_tool(&ToolSpec {
            tool_id,
            name: "quarantined_mcp".into(),
            kind: ToolKind::Mcp,
            description: "mcp".into(),
            input_schema_json: json!({"type": "object"}).to_string(),
            pinned_definition_digest: ContentDigest::new("2".repeat(64)).unwrap(),
            trust_level: ToolTrustLevel::UntrustedExternal,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Block,
            endpoint_url: Some("http://127.0.0.1:9999".into()),
            root_dir: None,
            quarantined: true,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let client = Client::builder(TokioExecutor::new()).build_http();

    // 1. Dashboard summary
    let resp = client
        .request(
            Request::builder()
                .method(Method::GET)
                .uri(format!("{base}/v1/dashboard/summary"))
                .header("origin", "http://localhost:5173")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:5173")
    );
    let summary: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(summary["health"]["ui_enabled"], true);
    assert_eq!(summary["pending_approvals_count"], 2);

    // 2. Pending approvals
    let resp = client
        .request(
            Request::builder()
                .method(Method::GET)
                .uri(format!("{base}/v1/approvals/pending"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let approvals: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        approvals["outcome_unknown_effects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(approvals["quarantined_tools"].as_array().unwrap().len(), 1);

    // 3. Static SPA hosting + fallback + traversal rejection + /v1 JSON 404
    let r_root = client
        .request(
            Request::builder()
                .uri(format!("{base}/tasks/123"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_root.status(), StatusCode::OK);
    let body_root = String::from_utf8(
        r_root
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body_root.contains("ORBIT OPS"));

    let r_js = client
        .request(
            Request::builder()
                .uri(format!("{base}/assets/app.js"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_js.status(), StatusCode::OK);

    let r_trav = client
        .request(
            Request::builder()
                .uri(format!("{base}/../secret.txt"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_trav.status(), StatusCode::FORBIDDEN);

    let r_api_404 = client
        .request(
            Request::builder()
                .uri(format!("{base}/v1/nonexistent"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_api_404.status(), StatusCode::NOT_FOUND);
    let err_json: Value =
        serde_json::from_slice(&r_api_404.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(err_json["code"], "NOT_FOUND");

    let r_openapi = client
        .request(
            Request::builder()
                .uri(format!("{base}/v1/openapi.json"))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_openapi.status(), StatusCode::OK);
    let openapi_json: Value =
        serde_json::from_slice(&r_openapi.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(openapi_json["openapi"], "3.1.0");
}

#[tokio::test]
async fn sse_stream_is_tenant_scoped_and_resumes_via_last_event_id() {
    let (base, store, _dir) = spawn_ui_server(
        AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        None,
        vec![],
    )
    .await;

    let now = OffsetDateTime::now_utc();
    for tid in ["tenant-a", "tenant-b"] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: TenantId::new(tid).unwrap(),
                display_name: tid.into(),
                status: TenantStatus::Active,
                quota: Default::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }
    let (key_a, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::new("tenant-a").unwrap(),
            name: "a-viewer".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Viewer],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .record_tenant_event(
            &TenantId::new("tenant-a").unwrap(),
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TenantCreated,
                detail: json!({"msg": "a-event-1"}),
            },
        )
        .await
        .unwrap();
    store
        .record_tenant_event(
            &TenantId::new("tenant-b").unwrap(),
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TenantCreated,
                detail: json!({"msg": "b-secret-event"}),
            },
        )
        .await
        .unwrap();
    store
        .record_tenant_event(
            &TenantId::new("tenant-a").unwrap(),
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::AuditExported,
                detail: json!({"msg": "a-event-2"}),
            },
        )
        .await
        .unwrap();

    let http = reqwest::Client::new();
    // Connect with Last-Event-ID = 1 so only a-event-2 (seq 3) is emitted, never a-event-1 or b-secret-event
    let mut resp = http
        .get(format!("{base}/v1/events/stream?poll_ms=50"))
        .bearer_auth(&key_a)
        .header("last-event-id", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let chunk = tokio::time::timeout(std::time::Duration::from_secs(3), resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&chunk);
    assert!(text.contains("orbit_event"), "got chunk: {text}");
    assert!(text.contains("a-event-2"), "expected a-event-2 in {text}");
    assert!(
        !text.contains("a-event-1"),
        "Last-Event-ID should skip seq 1"
    );
    assert!(
        !text.contains("b-secret-event"),
        "tenant-b event leaked to tenant-a SSE stream"
    );
}

#[tokio::test]
async fn workflows_analytics_and_demo_simulate_are_tenant_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("wf.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let sup = Supervisor::new(
        Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        sup_cfg,
    );

    let now = OffsetDateTime::now_utc();
    for tid in ["tenant-a", "tenant-b"] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: TenantId::new(tid).unwrap(),
                display_name: tid.into(),
                status: TenantStatus::Active,
                quota: Default::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }
    let (key_a, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::new("tenant-a").unwrap(),
            name: "a-admin".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    let (key_b, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::new("tenant-b").unwrap(),
            name: "b-viewer".into(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Viewer],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    let app = build_router(AppState {
        store: Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        artifacts,
        supervisor: sup.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            ..Default::default()
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();

    // 1. tenant-a triggers POST /v1/demo/simulate
    let sim_resp = http
        .post(format!("{base}/v1/demo/simulate"))
        .bearer_auth(&key_a)
        .send()
        .await
        .unwrap();
    assert_eq!(sim_resp.status(), StatusCode::CREATED);
    let sim_json: orbit_protocol::DemoSimulationResponse = sim_resp.json().await.unwrap();
    assert_eq!(sim_json.task_ids.len(), 4);

    // 2. tenant-a sees its workflow + analytics + safety shield failover
    let wf_resp: orbit_protocol::ListWorkflowsResponse = http
        .get(format!("{base}/v1/workflows"))
        .bearer_auth(&key_a)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wf_resp.workflows.len(), 1);
    assert_eq!(wf_resp.workflows[0].total_tasks, 4);
    assert!(wf_resp.workflows[0].saved_nano_usd > 0);
    assert!(wf_resp.workflows[0].eta_ms.is_none()); // < 1 completed task => honest None ETA

    let ts_resp: orbit_protocol::AnalyticsTimeseriesResponse = http
        .get(format!("{base}/v1/analytics/timeseries?range=24h"))
        .bearer_auth(&key_a)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ts_resp.range, "24h");
    assert_eq!(ts_resp.buckets.len(), 24);
    assert!(ts_resp.totals.spent_measured_nano_usd > 0);
    assert!(ts_resp.totals.saved_replay_nano_usd > 0);
    assert_eq!(ts_resp.safety_shield.provider_failovers, 1);

    // 3. tenant-b sees ZERO workflows and ZERO spend/savings
    let wf_b: orbit_protocol::ListWorkflowsResponse = http
        .get(format!("{base}/v1/workflows"))
        .bearer_auth(&key_b)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(wf_b.workflows.is_empty());

    let ts_b: orbit_protocol::AnalyticsTimeseriesResponse = http
        .get(format!("{base}/v1/analytics/timeseries?range=24h"))
        .bearer_auth(&key_b)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ts_b.totals.spent_measured_nano_usd, 0);
    assert_eq!(ts_b.totals.total_saved_nano_usd, 0);
}

#[tokio::test]
async fn sse_resync_event_formats_lagged_frame() {
    use axum::response::IntoResponse;
    let ev = orbit_api::handlers::sse_resync_event(42);
    let resp = axum::response::Sse::new(tokio_stream::once(Ok::<_, std::convert::Infallible>(ev)))
        .into_response();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("event: resync"), "got: {text}");
    assert!(text.contains(r#""reason":"lagged""#), "got: {text}");
    assert!(text.contains(r#""skipped":42"#), "got: {text}");
}
