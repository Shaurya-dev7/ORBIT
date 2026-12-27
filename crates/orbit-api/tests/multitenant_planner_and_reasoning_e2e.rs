//! E2E Regression Tests for:
//! 1. Non-`default` tenant propagation on `POST /v1/agents`, `POST /v1/plans`, `POST /v1/tasks`,
//!    and Blackboard CAS (`PUT /v1/state/workflow/{wf_id}/{key}`) under `AuthMode::ApiKey`
//!    with `require_tenant_byok = true`.
//! 2. Reasoning-model (`content: null`, `reasoning_content: "..."`) output extraction into
//!    `gateway_runs.summary_text` + `payload_bytes > 0` and injection into follow-up calls via
//!    `X-Orbit-Context-From`.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    OrbitClock, ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec, Role, TenantId,
    TenantQuota, TenantRecord, TenantStatus, VirtualClock,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PlanningEngine, PricingTable, ProviderHealthRegistry,
    RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

struct MockState {
    last_messages: Mutex<Option<Value>>,
}

async fn mock_upstream(
    axum::extract::State(st): axum::extract::State<Arc<MockState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    *st.last_messages.lock().await = body.get("messages").cloned();
    let user_msg = body
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|arr| arr.last())
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // Planner call: return valid strict plan proposal JSON.
    if user_msg.contains("\"goal\"") && user_msg.contains("\"available_agents\"") {
        let parsed: Value = serde_json::from_str(user_msg).unwrap_or_default();
        let agent_id = parsed["available_agents"][0]["agent_id"]
            .as_str()
            .unwrap_or("00000000-0000-0000-0000-000000000000");
        let plan_json = json!({
            "tasks": [{
                "node_key": "step_1",
                "agent_id": agent_id,
                "description": "Audit specimen",
                "input": { "ok": true },
                "depends_on": [],
                "required_capabilities": [],
                "priority": "normal",
                "estimated_cost_nano_usd": 1000,
                "acceptance_criteria": ["completed"]
            }]
        });
        return (
            StatusCode::OK,
            Json(json!({
                "id": "chatcmpl-plan",
                "object": "chat.completion",
                "model": "test-model",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": plan_json.to_string() },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 }
            })),
        );
    }

    // Reasoning-only model call (content: null, reasoning_content populated).
    if user_msg.contains("REASONING_ONLY") {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "chatcmpl-reasoning",
                "object": "chat.completion",
                "model": "reasoning-model",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "reasoning_content": "VERDICT: REJECT - Prompt injection detected"
                    },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 8, "completion_tokens": 12, "total_tokens": 20 }
            })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-ok",
            "object": "chat.completion",
            "model": "test-model",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "followup ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        })),
    )
}

async fn send_req(
    base_url: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base_url}{path}"));
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder
            .body(Full::new(Bytes::from(serde_json::to_vec(&b).unwrap())))
            .unwrap()
    } else {
        builder.body(Full::new(Bytes::new())).unwrap()
    };
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, resp_headers, val)
}

#[tokio::test]
async fn non_default_tenant_agent_plan_task_cas_and_reasoning_handoff() {
    let dir = TempDir::new().unwrap();
    let mock_state = Arc::new(MockState {
        last_messages: Mutex::new(None),
    });
    let up_router = Router::new()
        .route("/v1/chat/completions", post(mock_upstream))
        .with_state(Arc::clone(&mock_state));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, up_router).await.unwrap();
    });
    let up_base = format!("http://{up_addr}/v1");

    let db_path = dir.path().join("orbit_mt_plan.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let t0 = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(t0));
    let master_key = [0x66u8; 32];

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: format!("http://{up_addr}"),
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap()
        .with_vault_master_key(Some(master_key))
        .with_require_tenant_byok(true)
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()),
        )),
    );
    let planner = Arc::new(PlanningEngine::new(Arc::clone(&store), Arc::clone(&gw)));

    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "nvidia".into(),
                display_name: "NVIDIA".into(),
                base_url: up_base,
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                protocol: ProviderProtocol::OpenAiCompatible,
                auth_scheme: ProviderAuthScheme::Bearer,
                default_headers: Default::default(),
                quirks: ProviderQuirks::default(),
                default_rpm: None,
                default_tpm: None,
                enabled: true,
                builtin: false,
            },
            t0,
        )
        .await
        .unwrap();

    let tenant_id = "u_test_tenant".to_string();
    let tid = TenantId::new(&tenant_id).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: "Test Tenant".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();
    let (admin_key, pfx, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid.clone(),
            name: "u-admin".into(),
            project_id: None,
            key_prefix: pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let other_tid = TenantId::new("u_other_tenant").unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: other_tid.clone(),
            display_name: "Other Tenant".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();
    let (other_key, opfx, ohash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: other_tid,
            name: "other-admin".into(),
            project_id: None,
            key_prefix: opfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: ohash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let store_ref = Arc::clone(&store);
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(false),
    );
    let app_state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
        tool_gateway: None,
        planner: Some(planner),
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    };
    let router = build_router(app_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let auth = [("x-api-key", admin_key.as_str())];
    let other_auth = [("x-api-key", other_key.as_str())];

    // Add BYOK key ONLY on u_test_tenant (default has zero keys!).
    let (pk_st, _, pk_body) = send_req(
        &base_url,
        Method::POST,
        &format!("/v1/tenants/{tenant_id}/provider-keys"),
        &auth,
        Some(json!({
            "name": "nvidia-main",
            "provider": "nvidia",
            "api_key": "nvapi-mock-test-key-123456"
        })),
    )
    .await;
    assert_eq!(pk_st, StatusCode::CREATED, "add BYOK key: {pk_body}");

    // Register a model, create a project, and mint a project-locked key.
    let (m_st, _, _) = send_req(
        &base_url,
        Method::POST,
        "/v1/models",
        &auth,
        Some(json!({
            "model_id": "nvidia/test-reasoner",
            "provider": "nvidia",
            "display_name": "Test Reasoner",
            "capabilities": ["reasoning", "coding", "structured_output"],
            "context_window_tokens": 65536,
            "cost_tier": "standard",
            "input_nano_usd_per_token": 100,
            "output_nano_usd_per_token": 200,
            "expected_latency_ms": 500,
            "health": "healthy",
            "enabled": true,
            "upstream_model_id": "nvidia/test-reasoner"
        })),
    )
    .await;
    assert_eq!(m_st, StatusCode::CREATED);

    let (pr_st, _, proj) = send_req(
        &base_url,
        Method::POST,
        &format!("/v1/tenants/{tenant_id}/projects"),
        &auth,
        Some(json!({ "name": "Alpha" })),
    )
    .await;
    assert_eq!(pr_st, StatusCode::CREATED);
    let project_id = proj["project_id"].as_str().unwrap().to_string();

    let (k_st, _, k_resp) = send_req(
        &base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth,
        Some(json!({
            "tenant_id": tenant_id,
            "name": "proj-key",
            "project_id": project_id,
            "roles": ["admin"]
        })),
    )
    .await;
    assert_eq!(k_st, StatusCode::CREATED);
    let proj_raw_key = k_resp["plaintext_key"].as_str().unwrap().to_string();
    let proj_auth = [("authorization", format!("Bearer {proj_raw_key}"))];
    let proj_auth_ref = [(proj_auth[0].0, proj_auth[0].1.as_str())];

    // 1. Register agent under u_test_tenant with state.write capability for workflow CAS.
    let agent_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let state_grant = json!({
        "grant_id": Uuid::new_v4(),
        "capability": {
            "kind": "state_write",
            "namespace": format!("workflow.{wf_id}.proj:alpha:kyc.document_ocr")
        },
        "expires_at": (t0 + time::Duration::hours(1))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap()
    });
    let (ag_st, _, ag_body) = send_req(
        &base_url,
        Method::POST,
        "/v1/agents",
        &proj_auth_ref,
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "tenant-agent",
            "runtime": "python",
            "entrypoint": "agent:run",
            "capability_ceiling": [state_grant.clone()],
            "default_budget": {
                "max_tokens": 50000,
                "max_cost_nano_usd": 100000000,
                "max_wall_time_ms": 30000,
                "max_tool_calls": 10
            },
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(ag_st, StatusCode::CREATED, "register agent: {ag_body}");
    assert_eq!(
        store
            .get_agent_tenant(orbit_core::AgentId::from_uuid(agent_id))
            .await
            .unwrap()
            .as_ref()
            .map(|t| t.as_str()),
        Some(tenant_id.as_str())
    );

    // 2. POST /v1/plans resolves u_test_tenant's BYOK key (no TENANT_BYOK_REQUIRED on default).
    let (pl_st, _, pl_body) = send_req(
        &base_url,
        Method::POST,
        "/v1/plans",
        &proj_auth_ref,
        Some(json!({
            "goal": "Audit KYC specimen",
            "workflow_id": wf_id,
            "planner_config": {
                "routing_mode": {
                    "mode": "fixed",
                    "model_id": "nvidia/test-reasoner"
                },
                "max_plan_tasks": 2,
                "require_human_approval": true
            },
            "capability_ceiling": [],
            "available_agent_ids": [agent_id],
            "auto_execute": false
        })),
    )
    .await;
    assert_eq!(pl_st, StatusCode::CREATED, "create plan: {pl_body}");

    // Another tenant cannot read this plan.
    let plan_id = pl_body["plan"]["plan_id"].as_str().unwrap();
    let (cross_st, _, _) = send_req(
        &base_url,
        Method::GET,
        &format!("/v1/plans/{plan_id}"),
        &other_auth,
        None,
    )
    .await;
    assert!(
        cross_st == StatusCode::FORBIDDEN || cross_st == StatusCode::NOT_FOUND,
        "cross-tenant plan read must be denied, got {cross_st}"
    );

    // 3. POST /v1/tasks succeeds (201) using the same workflow_id & agent_id.
    let (tk_st, _, tk_body) = send_req(
        &base_url,
        Method::POST,
        "/v1/tasks",
        &proj_auth_ref,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": "mt-cas-1",
            "priority": "normal",
            "input": { "purpose": "cas" },
            "requested_capabilities": [state_grant]
        })),
    )
    .await;
    assert_eq!(tk_st, StatusCode::CREATED, "submit task: {tk_body}");
    let cas_tid = tk_body["task_id"].as_str().unwrap();
    let dispatched = store_ref
        .transition_task(
            orbit_core::TaskId::from_uuid(Uuid::parse_str(cas_tid).unwrap()),
            orbit_core::TaskTransitionTrigger::Dispatched,
            None,
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let cas_epoch = dispatched.attempt_epoch.as_u64().to_string();

    // 4. Blackboard CAS write (200, version=1) + stale write (409 Conflict).
    let cas_hdrs = [
        (proj_auth[0].0, proj_auth[0].1.as_str()),
        ("x-orbit-task-id", cas_tid),
        ("x-orbit-attempt-epoch", cas_epoch.as_str()),
    ];
    let (bb1_st, _, bb1_body) = send_req(
        &base_url,
        Method::PUT,
        &format!("/v1/state/workflow/{wf_id}/kyc.document_ocr"),
        &cas_hdrs,
        Some(json!({ "value": { "name": "JANE M. DOE" }, "expected_version": 0 })),
    )
    .await;
    assert_eq!(bb1_st, StatusCode::OK, "bb write 1: {bb1_body}");
    assert_eq!(bb1_body["version"].as_u64(), Some(1));

    let (bb2_st, _, _) = send_req(
        &base_url,
        Method::PUT,
        &format!("/v1/state/workflow/{wf_id}/kyc.document_ocr"),
        &cas_hdrs,
        Some(json!({ "value": { "tampered": true }, "expected_version": 0 })),
    )
    .await;
    assert_eq!(bb2_st, StatusCode::CONFLICT, "stale CAS must return 409");

    // 5. Reasoning-only upstream response populates summary_text & payload_bytes > 0 and injects into Call 2.
    let (r1_st, r1_hdrs, r1_body) = send_req(
        &base_url,
        Method::POST,
        "/v1/chat/completions",
        &proj_auth_ref,
        Some(json!({
            "model": "nvidia:nvidia/test-reasoner",
            "messages": [{ "role": "user", "content": "REASONING_ONLY check" }]
        })),
    )
    .await;
    assert_eq!(r1_st, StatusCode::OK, "reasoning call 1: {r1_body}");
    let run1_id = r1_hdrs
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();

    let (gr_st, _, gr_body) = send_req(
        &base_url,
        Method::GET,
        &format!("/v1/gateway/runs/{run1_id}"),
        &proj_auth_ref,
        None,
    )
    .await;
    assert_eq!(gr_st, StatusCode::OK, "get gateway run: {gr_body}");
    let summary = gr_body["summary_text"].as_str().unwrap_or("");
    assert!(
        summary.contains("VERDICT: REJECT - Prompt injection detected"),
        "expected reasoning_content in summary_text, got: {summary:?}"
    );
    assert!(
        gr_body["payload_bytes"].as_u64().unwrap_or(0) > 0,
        "payload_bytes must be > 0"
    );

    let ctx_hdrs = [
        (proj_auth[0].0, proj_auth[0].1.as_str()),
        ("x-orbit-context-from", run1_id.as_str()),
    ];
    let (r2_st, _, _) = send_req(
        &base_url,
        Method::POST,
        "/v1/chat/completions",
        &ctx_hdrs,
        Some(json!({
            "model": "nvidia:nvidia/test-reasoner",
            "messages": [{ "role": "user", "content": "summarize prior reasoning" }]
        })),
    )
    .await;
    assert_eq!(r2_st, StatusCode::OK);
    let injected_msgs = mock_state.last_messages.lock().await.clone().unwrap();
    assert!(
        injected_msgs
            .to_string()
            .contains("VERDICT: REJECT - Prompt injection detected"),
        "follow-up call must receive reasoning text via X-Orbit-Context-From: {injected_msgs}"
    );
}
