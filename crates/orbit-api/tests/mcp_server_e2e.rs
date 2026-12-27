use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    encrypt_tenant_secret, OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus,
    VirtualClock,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Date, Month, Time};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn rpc_call(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    url: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Option<String>, Value) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(url)
        .header("content-type", "application/json");
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap();
    let res = client.request(req).await.unwrap();
    let status = res.status();
    let www_auth = res
        .headers()
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, www_auth, val)
}

#[tokio::test]
async fn mcp_streamable_http_auth_tools_isolation_and_no_secret_leak() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("mcp.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let fixed_now = Date::from_calendar_date(2026, Month::December, 23)
        .unwrap()
        .with_time(Time::MIDNIGHT)
        .assume_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(fixed_now));

    for tid in ["tenant_a", "tenant_b"] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: TenantId::new(tid).unwrap(),
                display_name: tid.to_string(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: fixed_now,
            })
            .await
            .unwrap();
    }

    let (key_a, pref_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::new("tenant_a").unwrap(),
            name: "a-op".to_string(),
            project_id: None,
            key_prefix: pref_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Operator],
            expires_at: None,
            created_at: fixed_now,
        })
        .await
        .unwrap();

    let (key_b, pref_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::new("tenant_b").unwrap(),
            name: "b-op".to_string(),
            project_id: None,
            key_prefix: pref_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Operator],
            expires_at: None,
            created_at: fixed_now,
        })
        .await
        .unwrap();

    // Store an encrypted BYOK key on tenant_a to verify orbit_workspace_status never leaks raw secret
    let master_key = [0x11u8; 32];
    let nonce = [0x22u8; 12];
    let raw_byok = "sk-mcp-super-secret-do-not-leak-998877";
    let ct = encrypt_tenant_secret(
        &master_key,
        &nonce,
        &TenantId::new("tenant_a").unwrap(),
        "openai",
        raw_byok,
    )
    .unwrap();
    let nonce_str = format!("{nonce:?}");
    let ct_str = format!("{ct:?}");
    store
        .upsert_tenant_provider_key(
            &TenantId::new("tenant_a").unwrap(),
            "openai",
            "sk-...9877",
            &nonce_str,
            &ct_str,
            1,
            fixed_now,
        )
        .await
        .unwrap();

    // Seed a task owned by tenant_a
    let wf_id = orbit_core::WorkflowId::from_uuid(Uuid::new_v4());
    let ag_id = orbit_core::AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&orbit_core::AgentSpec {
            agent_id: ag_id,
            version: "1.0.0".into(),
            name: "mcp-agent".into(),
            runtime: "python".into(),
            entrypoint: "app:run".into(),
            capability_ceiling: orbit_core::CapabilitySet::new(),
            default_budget: orbit_core::BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: orbit_core::AgentStatus::Active,
            created_at: fixed_now,
        })
        .await
        .unwrap();
    store
        .ensure_workflow(wf_id, &orbit_core::BudgetLimits::default(), fixed_now)
        .await
        .unwrap();
    let task_a_id = orbit_core::TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(orbit_state::SubmitTaskParams {
            task_id: task_a_id,
            workflow_id: wf_id,
            agent_id: ag_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: orbit_core::IdempotencyKey::new("mcp-t1").unwrap(),
            request_digest: orbit_core::ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: orbit_core::CapabilitySet::new(),
            budget_limits: orbit_core::BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now: fixed_now,
        })
        .await
        .unwrap();
    store
        .set_task_tenant(task_a_id, &TenantId::new("tenant_a").unwrap())
        .await
        .unwrap();

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_cloud_credits_enabled(true),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let store_dyn: Arc<dyn StateStore> = store.clone();
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let app = build_router(AppState {
        store: store_dyn,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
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
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base = format!("http://{addr}/v1/mcp");
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();

    // 1. Unauthenticated POST /v1/mcp -> 401 + WWW-Authenticate
    let (st, www, _) = rpc_call(
        &client,
        &base,
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(www.as_deref(), Some("Bearer realm=\"ORBIT\""));

    // 2. initialize -> tools/list (6 tools) -> tools/call
    let (st, _, init_res) = rpc_call(
        &client,
        &base,
        Some(&key_a),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_res["result"]["protocolVersion"], "2025-03-26");

    let (st, _, list_res) = rpc_call(
        &client,
        &base,
        Some(&key_a),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6);

    let (st, _, ws_res) = rpc_call(
        &client,
        &base,
        Some(&key_a),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "orbit_workspace_status", "arguments": {} } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_res["result"]["isError"], false);
    let ws_text = ws_res["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!ws_text.contains(raw_byok), "raw BYOK key must never leak");
    assert!(ws_text.contains("sk-...9877"));

    let (st, _, diag_res) = rpc_call(
        &client,
        &base,
        Some(&key_a),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "orbit_diagnose_error", "arguments": { "error_code": "TENANT_CREDITS_EXHAUSTED", "http_status": 402 } } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(diag_res["result"]["isError"], false);
    let diag_text = diag_res["result"]["content"][0]["text"].as_str().unwrap();
    assert!(diag_text.contains("https://orbitkernel.dev/docs/errors/#tenant-credits-exhausted"));

    // 3. Cross-tenant isolation: tenant_b cannot read or steer tenant_a's task
    let (st, _, b_trace) = rpc_call(
        &client,
        &base,
        Some(&key_b),
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "orbit_get_task_trace", "arguments": { "task_id": task_a_id.to_string() } } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_trace["result"]["isError"], true);

    let (st, _, b_steer) = rpc_call(
        &client,
        &base,
        Some(&key_b),
        json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "orbit_steer_task", "arguments": { "task_id": task_a_id.to_string(), "message": "hijack" } } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_steer["result"]["isError"], true);
}
