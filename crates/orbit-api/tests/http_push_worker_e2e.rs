use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::Method;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::auth::{AuthConfig, AuthMode, OidcConfig};
use orbit_api::handlers::AppState;
use orbit_api::router::build_router;
use orbit_core::{
    constant_time_eq_bytes, hmac_sha256_hex, AgentId, AgentSpec, AgentStatus, BudgetLimits,
    Capability, CapabilityGrant, CapabilitySet, ContentDigest, GrantId, IdempotencyKey, TaskId,
    TaskState, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    ContextBuilderService, GatewayConfig, LlmGateway, PlanningEngine, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
    VerificationEngine,
};
use orbit_state::{ArtifactStore, LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn post_json(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<hyper::body::Bytes>>,
    url: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let bytes = serde_json::to_vec(&body).unwrap();
    let mut builder = hyper::Request::builder()
        .method(Method::POST)
        .uri(url)
        .header("content-type", "application/json");
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = builder
        .body(Full::new(hyper::body::Bytes::from(bytes)))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn serverless_http_push_ssrf_sync_async_fencing_and_crash_recovery() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("http_push.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let worker_secret = "u41-http-push-secret".to_string();

    // Local mock serverless endpoint tracking signed requests
    type AsyncCaptureMap = Arc<Mutex<HashMap<String, (u64, String, String)>>>;
    let captured_async: AsyncCaptureMap = Arc::new(Mutex::new(HashMap::new()));
    let crash_attempts = Arc::new(AtomicUsize::new(0));
    let secret_clone = worker_secret.clone();
    let async_clone = Arc::clone(&captured_async);
    let crash_clone = Arc::clone(&crash_attempts);

    let mock_app = Router::new()
        .route(
            "/sync",
            post(move |headers: HeaderMap, body: Bytes| {
                let sec = secret_clone.clone();
                async move {
                    let sig = headers
                        .get("x-orbit-signature")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    let expected =
                        format!("sha256={}", hmac_sha256_hex(sec.as_bytes(), &body));
                    assert!(
                        constant_time_eq_bytes(sig.as_bytes(), expected.as_bytes()),
                        "invalid X-Orbit-Signature"
                    );
                    let val: Value = serde_json::from_slice(&body).unwrap();
                    let raw_str = String::from_utf8_lossy(&body);
                    assert!(!raw_str.contains("OPENAI_API_KEY"));
                    assert!(val["task_token"].as_str().is_some());
                    (
                        StatusCode::OK,
                        Json(json!({ "status": "completed", "output": { "mode": "sync", "echo": val["input"]["msg"] } })),
                    )
                }
            }),
        )
        .route(
            "/async",
            post(move |body: Bytes| {
                let map = Arc::clone(&async_clone);
                async move {
                    let val: Value = serde_json::from_slice(&body).unwrap();
                    let tid = val["task_id"].as_str().unwrap().to_string();
                    let epoch = val["attempt_epoch"].as_u64().unwrap();
                    let tok = val["task_token"].as_str().unwrap().to_string();
                    let cb = val["control_plane_http_url"].as_str().unwrap().to_string();
                    map.lock().unwrap().insert(tid, (epoch, tok, cb));
                    (StatusCode::ACCEPTED, Json(json!({ "accepted": true })))
                }
            }),
        )
        .route(
            "/flaky",
            post(move |body: Bytes| {
                let cnt = Arc::clone(&crash_clone);
                async move {
                    let val: Value = serde_json::from_slice(&body).unwrap();
                    let n = cnt.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": "cold start 503" })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "status": "completed",
                                "output": { "recovered_epoch": val["attempt_epoch"] }
                            })),
                        )
                    }
                }
            }),
        );

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    // Bind control plane listener first so we can pass gateway_url to Supervisor
    let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let base_url = format!("http://{api_addr}");

    let mut sup_cfg = SupervisorConfig::new(
        std::env::current_exe().unwrap(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    sup_cfg.gateway_url = Some(base_url.clone());
    sup_cfg.worker_auth_token = Some(worker_secret.clone());
    sup_cfg.allow_local_http_push = true;
    sup_cfg.tick_interval = Duration::from_millis(20);

    let sup = Arc::new(Supervisor::new(Arc::clone(&store), sup_cfg));
    let sup_handle = sup.handle();
    let shutdown = CancellationToken::new();
    let sup_tok = shutdown.clone();
    tokio::spawn(async move {
        let _ = sup.run(sup_tok).await;
    });

    let vault = Arc::new(SecretVault::default());
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            Arc::clone(&vault),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap(),
    );
    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )
        .unwrap(),
    );
    let planner = Arc::new(PlanningEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
    ));
    let context_builder = Arc::new(ContextBuilderService::new(
        Arc::clone(&store),
        Arc::clone(&artifacts),
    ));
    let verifier = Arc::new(VerificationEngine::new(
        Arc::clone(&store),
        Arc::clone(&gateway),
        Arc::clone(&planner),
    ));

    let router = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: Some(gateway),
        tool_gateway: Some(tool_gateway),
        planner: Some(planner),
        context_builder: Some(context_builder),
        verifier: Some(verifier),
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: Some(worker_secret.clone()),
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    tokio::spawn(async move {
        axum::serve(api_listener, router).await.unwrap();
    });

    let now = OffsetDateTime::now_utc();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant::new(
        GrantId::from_uuid(Uuid::new_v4()),
        Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
        now + time::Duration::hours(1),
    ))
    .unwrap();

    let register_push_agent = |name: &str, url: String| {
        let store = Arc::clone(&store);
        let caps = caps.clone();
        let aid = AgentId::from_uuid(Uuid::new_v4());
        let name = name.to_string();
        async move {
            store
                .register_agent(&AgentSpec {
                    agent_id: aid,
                    version: "1.0.0".into(),
                    name,
                    runtime: "http_push".into(),
                    entrypoint: url,
                    capability_ceiling: caps,
                    default_budget: BudgetLimits::default(),
                    checkpoint_schema_version: 1,
                    status: AgentStatus::Active,
                    created_at: now,
                })
                .await
                .unwrap();
            aid
        }
    };

    let aid_imds =
        register_push_agent("imds", "http://169.254.169.254/latest/meta-data/".into()).await;
    let aid_sync = register_push_agent("sync", format!("http://{mock_addr}/sync")).await;
    let aid_async = register_push_agent("async", format!("http://{mock_addr}/async")).await;
    let aid_flaky = register_push_agent("flaky", format!("http://{mock_addr}/flaky")).await;

    let submit = |aid: AgentId, key: &str, input: Value| {
        let store = Arc::clone(&store);
        let tid = TaskId::from_uuid(Uuid::new_v4());
        let key = key.to_string();
        async move {
            let mut task_caps = CapabilitySet::new();
            task_caps
                .insert(CapabilityGrant::new(
                    GrantId::from_uuid(Uuid::new_v4()),
                    Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
                    now + time::Duration::hours(1),
                ))
                .unwrap();
            store
                .submit_task(SubmitTaskParams {
                    task_id: tid,
                    workflow_id: wf_id,
                    agent_id: aid,
                    agent_version: "1.0.0".into(),
                    priority: "normal".into(),
                    idempotency_key: IdempotencyKey::new(key).unwrap(),
                    request_digest: ContentDigest::new("c".repeat(64)).unwrap(),
                    input_json: input,
                    requested_caps: task_caps,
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
            tid
        }
    };

    let tid_imds = submit(aid_imds, "hp-imds", json!({})).await;
    let tid_sync = submit(aid_sync, "hp-sync", json!({ "msg": "hello-u41" })).await;
    let tid_async = submit(aid_async, "hp-async", json!({ "msg": "async-u41" })).await;
    let tid_flaky = submit(aid_flaky, "hp-flaky", json!({})).await;

    let client: Client<_, Full<hyper::body::Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();

    // Wait for async dispatch to land in captured_async, then test stale epoch -> valid epoch
    let mut async_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if !async_done {
            let entry = captured_async
                .lock()
                .unwrap()
                .get(&tid_async.to_string())
                .cloned();
            if let Some((epoch, tok, cb)) = entry {
                // 1. Stale epoch (0) rejected with 409 STALE_EPOCH
                let (st_stale, b_stale) = post_json(
                    &client,
                    &format!("{cb}/v1/tasks/{tid_async}/worker-complete"),
                    Some(&tok),
                    json!({ "attempt_epoch": 0, "output": { "bad": true } }),
                )
                .await;
                assert_eq!(st_stale, StatusCode::CONFLICT, "body: {b_stale:?}");

                // 2. Valid epoch (1) completes task cleanly
                let (st_ok, b_ok) = post_json(
                    &client,
                    &format!("{cb}/v1/tasks/{tid_async}/worker-complete"),
                    Some(&tok),
                    json!({ "attempt_epoch": epoch, "output": { "mode": "async" } }),
                )
                .await;
                assert_eq!(st_ok, StatusCode::OK, "body: {b_ok:?}");
                async_done = true;
            }
        }

        let s_imds = store
            .get_task(tid_imds)
            .await
            .unwrap()
            .unwrap()
            .record
            .state;
        let s_sync = store
            .get_task(tid_sync)
            .await
            .unwrap()
            .unwrap()
            .record
            .state;
        let s_async = store
            .get_task(tid_async)
            .await
            .unwrap()
            .unwrap()
            .record
            .state;
        let s_flaky = store
            .get_task(tid_flaky)
            .await
            .unwrap()
            .unwrap()
            .record
            .state;
        if s_imds == TaskState::Failed
            && s_sync == TaskState::Completed
            && s_async == TaskState::Completed
            && s_flaky == TaskState::Completed
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    shutdown.cancel();

    let t_imds = store.get_task(tid_imds).await.unwrap().unwrap();
    assert_eq!(t_imds.record.state, TaskState::Failed);

    let t_sync = store.get_task(tid_sync).await.unwrap().unwrap();
    assert_eq!(t_sync.record.state, TaskState::Completed);
    assert_eq!(t_sync.output_json.unwrap()["echo"], "hello-u41");

    let t_async = store.get_task(tid_async).await.unwrap().unwrap();
    assert_eq!(t_async.record.state, TaskState::Completed);
    assert_eq!(t_async.output_json.unwrap()["mode"], "async");

    let t_flaky = store.get_task(tid_flaky).await.unwrap().unwrap();
    assert_eq!(t_flaky.record.state, TaskState::Completed);
    assert_eq!(t_flaky.record.attempt_epoch.as_u64(), 2);
    assert_eq!(t_flaky.output_json.unwrap()["recovered_epoch"], 2);
}
