//! Comprehensive edge-case & security E2E tests for ORBIT Cloud Console Workflow:
//! 1-key default, 1..N named BYOK keys, same-provider failover, cross-provider cascade,
//! key renaming/disabling/reordering/deletion, project daily caps, project-locked orb_... keys,
//! and cross-tenant IDOR isolation.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, GrantId, ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec,
    OrbitClock, ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec, Role, TenantId,
    TenantQuota, TenantRecord, TenantStatus, VirtualClock,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn mock_smart_upstream(
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("");

    if auth.contains("rate-limit-429") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": { "message": "rate limited 429" } })),
        );
    }
    if auth.contains("overloaded-503") {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "message": "service unavailable 503" } })),
        );
    }
    if auth.contains("revoked-401") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "message": "invalid api key 401" } })),
        );
    }

    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("gpt-4o-mini");

    // Anthropic response shape if /v1/messages or anthropic-version header present
    if headers.contains_key("anthropic-version") {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "msg_mock_1",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{ "type": "text", "text": format!("ok-anthropic:{auth}") }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 12, "output_tokens": 8 }
            })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-mock-1",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": format!("ok-openai:{auth}") },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20 }
        })),
    )
}

async fn mock_models_probe(headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("");
    if auth.contains("invalid-401") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "message": format!("bad key {auth}") } })),
        );
    }
    if auth.contains("credits-402") {
        return (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({ "error": { "message": "insufficient credits" } })),
        );
    }
    if auth.contains("rate-limit-429") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": { "message": "rate limited" } })),
        );
    }
    if auth.contains("error-503") {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "message": "upstream unavailable" } })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "data": [{ "id": "gpt-4o-mini" }] })),
    )
}

async fn setup_test_env() -> (
    TempDir,
    String,
    Arc<dyn StateStore>,
    String,
    String,
    String,
    orbit_core::TaskId,
    orbit_core::TaskId,
) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("console_wf.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let upstream_app = Router::new()
        .route("/v1/chat/completions", post(mock_smart_upstream))
        .route("/v1/messages", post(mock_smart_upstream))
        .route("/v1/models", get(mock_models_probe));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, upstream_app).await.unwrap();
    });

    let t0 = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(t0));
    let master_key = [0x55u8; 32];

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

    // Register openai & anthropic providers + models pointing to mock server
    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "openai".to_string(),
                display_name: "OpenAI Mock".to_string(),
                protocol: ProviderProtocol::OpenAiCompatible,
                base_url: format!("http://{up_addr}/v1"),
                env_api_key_names: vec![],
                secret_prefixes: vec![],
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

    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "anthropic".to_string(),
                display_name: "Anthropic Mock".to_string(),
                protocol: ProviderProtocol::AnthropicMessages,
                base_url: format!("http://{up_addr}/v1"),
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                auth_scheme: ProviderAuthScheme::ApiKeyHeader {
                    header_name: "x-api-key".to_string(),
                },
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

    store
        .register_model(
            &ModelSpec {
                model_id: "gpt-4o-mini".to_string(),
                provider: "openai".to_string(),
                display_name: "gpt-4o-mini".to_string(),
                capabilities: vec![ModelCapability::FastCheap],
                context_window_tokens: 128_000,
                cost_tier: ModelCostTier::Economy,
                input_nano_usd_per_token: 150,
                output_nano_usd_per_token: 600,
                expected_latency_ms: 40,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            t0,
        )
        .await
        .unwrap();

    store
        .register_model(
            &ModelSpec {
                model_id: "claude-3-5-haiku-latest".to_string(),
                provider: "anthropic".to_string(),
                display_name: "claude-3-5-haiku".to_string(),
                capabilities: vec![ModelCapability::FastCheap],
                context_window_tokens: 200_000,
                cost_tier: ModelCostTier::Economy,
                input_nano_usd_per_token: 200,
                output_nano_usd_per_token: 800,
                expected_latency_ms: 40,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            t0,
        )
        .await
        .unwrap();

    let ta = TenantId::new("tenant_a").unwrap();
    let tb = TenantId::new("tenant_b").unwrap();
    for (tid, name) in [(&ta, "Tenant A"), (&tb, "Tenant B")] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: name.into(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: t0,
            })
            .await
            .unwrap();
        store
            .credit_tenant_balance_idempotent(
                tid,
                orbit_core::CreditLedgerKind::StarterGrant,
                5_000_000_000, // $5.00
                Some("init"),
                "Initial test credit",
                Some(true),
                t0,
            )
            .await
            .unwrap();
    }

    let (key_a, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta.clone(),
            name: "key-a".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let (key_b, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tb.clone(),
            name: "key-b".into(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(true),
    );

    let app_state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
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
    };

    let router = build_router(app_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{api_addr}");

    // Create 1 running task for tenant_a and 1 for tenant_b via HTTP
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::Llm { model: "*".into() },
        expires_at: t0 + Duration::days(30),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();

    let mut task_ids = Vec::new();
    for (tid, bearer) in [(&ta, &key_a), (&tb, &key_b)] {
        let agent_id = AgentId::from_uuid(Uuid::new_v4());
        store
            .register_agent(&AgentSpec {
                agent_id,
                version: "1.0.0".into(),
                name: "agent".into(),
                runtime: "mock".into(),
                entrypoint: "echo".into(),
                capability_ceiling: caps.clone(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: t0,
            })
            .await
            .unwrap();
        store
            .set_agent_tenant(agent_id, "1.0.0", tid)
            .await
            .unwrap();

        let (st, _, created_task) = api_req(
            &base,
            Method::POST,
            "/v1/tasks",
            bearer,
            &[],
            Some(json!({
                "workflow_id": Uuid::new_v4(),
                "agent_id": agent_id.to_string(),
                "agent_version": "1.0.0",
                "input": {},
                "idempotency_key": format!("ik-{}", Uuid::new_v4()),
                "requested_capabilities": [{
                    "grant_id": Uuid::new_v4(),
                    "capability": { "kind": "llm", "model": "*" },
                    "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
                }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created_task}");
        let tid_uuid = Uuid::parse_str(created_task["task_id"].as_str().unwrap()).unwrap();
        let task_id = orbit_core::TaskId::from_uuid(tid_uuid);
        store
            .transition_task(
                task_id,
                orbit_core::TaskTransitionTrigger::Dispatched,
                Some(AttemptEpoch::new(0)),
                t0,
            )
            .await
            .unwrap();
        task_ids.push(task_id);
    }

    (
        dir,
        base,
        store,
        key_a,
        key_b,
        up_addr.to_string(),
        task_ids[0],
        task_ids[1],
    )
}

async fn api_req(
    base: &str,
    method: Method,
    path: &str,
    bearer: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base}{path}"))
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json");
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let bytes = body
        .map(|b| Bytes::from(serde_json::to_vec(&b).unwrap()))
        .unwrap_or_default();
    let req = builder.body(Full::new(bytes)).unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let json_val = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, headers, json_val)
}

#[tokio::test]
async fn console_workflow_one_key_n_keys_failover_projects_and_idor() {
    let (_dir, base, store, key_a, key_b, _up, task_a, _task_b) = setup_test_env().await;

    // 1. 1-Key Zero-Friction Path + 2 Independent Projects
    let (st, _, k1) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "My Main Key",
            "provider": "openai",
            "api_key": "sk-good-main-key-1234"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let k1_id = k1["key_id"].as_str().unwrap().to_string();
    assert_eq!(k1["name"], "My Main Key");

    let (st, _, p1) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({
            "slug": "research-1",
            "name": "Research 1",
            "daily_budget_nano_usd": 1_000_000 // $0.001 (allows 2 calls @ $0.0005)
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let p1_id = p1["project_id"].as_str().unwrap().to_string();

    let (st, _, _p2) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({
            "slug": "research-2",
            "name": "Research 2",
            "daily_budget_nano_usd": 5_000_000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let tid_str = task_a.to_string();
    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hi 1" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-project").unwrap(), "research-1");
    assert_eq!(hdrs.get("x-orbit-key-name").unwrap(), "My Main Key");
    assert_eq!(hdrs.get("x-orbit-failover-attempts").unwrap(), "0");

    // 2. Key Naming, Conflict, Validation & Cross-Tenant IDOR
    let (st, _, dup) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "my main key",
            "provider": "openai",
            "api_key": "sk-other-9999"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(dup["code"], "PROVIDER_KEY_NAME_CONFLICT");

    for bad_name in ["", "   ", "<script>alert(1)</script>", &"x".repeat(100)] {
        let (st, _, _) = api_req(
            &base,
            Method::POST,
            "/v1/tenants/tenant_a/provider-keys",
            &key_a,
            &[],
            Some(json!({
                "name": bad_name,
                "provider": "openai",
                "api_key": "sk-bad-name-1234"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Cross-tenant IDOR on provider-keys & projects
    let (st, _, _) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_a/provider-keys/{k1_id}"),
        &key_b,
        &[],
        Some(json!({ "name": "Hacked" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, _) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_b/provider-keys/{k1_id}"),
        &key_b,
        &[],
        Some(json!({ "name": "Hacked Own Scope" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. + Add Key Same-Provider Multi-Key Failover (Primary 429 -> Backup 200)
    // Rotate k1 to a rate-limited secret and add k2 for the SAME provider ("openai")
    let (st, _, _) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_a/provider-keys/{k1_id}"),
        &key_a,
        &[],
        Some(json!({
            "name": "OpenAI Primary",
            "api_key": "sk-rate-limit-429-0001"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, k2) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "OpenAI Backup",
            "provider": "openai",
            "api_key": "sk-good-backup-0002"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let k2_id = k2["key_id"].as_str().unwrap().to_string();

    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hi 2" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-key-name").unwrap(), "OpenAI Backup");
    assert_eq!(hdrs.get("x-orbit-failover-attempts").unwrap(), "1");

    // 4. research-1 daily budget now exhausted ($0.001 spent == $0.001 cap) -> 402 PROJECT_BUDGET_EXHAUSTED
    let (st, _, err_b) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "over budget" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(err_b["code"], "PROJECT_BUDGET_EXHAUSTED");

    // research-2 STILL succeeds immediately!
    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "research-2 ok" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-project").unwrap(), "research-2");

    // 5. Cross-provider N-key cascade: k2 -> 503, k3 (Anthropic) -> 200 OK
    let (st, _, _) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_a/provider-keys/{k2_id}"),
        &key_a,
        &[],
        Some(json!({ "api_key": "sk-overloaded-503-0002" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, k3) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "Anthropic Fallback",
            "provider": "anthropic",
            "api_key": "sk-ant-good-0003"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let k3_id = k3["key_id"].as_str().unwrap().to_string();

    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "cascade" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-key-name").unwrap(), "Anthropic Fallback");
    assert_eq!(hdrs.get("x-orbit-provider-used").unwrap(), "anthropic");
    assert_eq!(hdrs.get("x-orbit-failover-attempts").unwrap(), "2");

    // 6. Verify + Reorder + Disable + Project-locked orb_... API key
    let (st, _, ver) = api_req(
        &base,
        Method::POST,
        &format!("/v1/tenants/tenant_a/provider-keys/{k3_id}/verify"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ver["status"], "live");

    let (st, _, _) = api_req(
        &base,
        Method::PUT,
        "/v1/tenants/tenant_a/provider-keys/order",
        &key_a,
        &[],
        Some(json!({ "key_ids": [k3_id, k2_id, k1_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Next call hits k3 FIRST with 0 failover attempts!
    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({
            "model": "claude-3-5-haiku-latest",
            "messages": [{ "role": "user", "content": "reordered" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-key-name").unwrap(), "Anthropic Fallback");
    assert_eq!(hdrs.get("x-orbit-failover-attempts").unwrap(), "0");

    // Project-locked orb_... key for research-1 + rename without rotating secret
    let (st, _, minted) = api_req(
        &base,
        Method::POST,
        "/v1/auth/keys",
        &key_a,
        &[],
        Some(json!({
            "tenant_id": "tenant_a",
            "name": "Cursor Laptop",
            "project_id": p1_id,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_token = minted["plaintext_key"].as_str().unwrap().to_string();
    let locked_id = minted["key"]["key_id"].as_str().unwrap().to_string();

    let (st, _, renamed) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_a/api-keys/{locked_id}"),
        &key_a,
        &[],
        Some(json!({ "name": "Cursor Renamed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(renamed["name"], "Cursor Renamed");

    // Locked key calling research-2 -> 403 PROJECT_SCOPE_MISMATCH
    let (st, _, scope_err) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &locked_token,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "wrong project" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(scope_err["error"]["code"], "PROJECT_SCOPE_MISMATCH");

    // Disable ALL keys -> 403 permission denied / byok_key_required
    for kid in [&k1_id, &k2_id, &k3_id] {
        let (st, _, _) = api_req(
            &base,
            Method::PATCH,
            &format!("/v1/tenants/tenant_a/provider-keys/{kid}"),
            &key_a,
            &[],
            Some(json!({ "enabled": false })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "no enabled keys" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Invalid project slug & negative budget rejected with 400
    let (st, _, _) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({ "slug": "../bad", "name": "Bad" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, _) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({ "slug": "neg-bud", "name": "Neg", "daily_budget_nano_usd": -10 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Dashboard Accuracy Proof (totals, failovers, model bill, ledger, and project filter)
    let (st, _, dash) = api_req(
        &base,
        Method::GET,
        "/v1/tenants/tenant_a/dashboard?range=7d",
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dashboard failed: {dash}");
    let tot_reqs = dash["kpis"]["total_requests"].as_i64().unwrap();
    assert!(
        tot_reqs >= 3,
        "expected >= 3 recorded gateway requests, got {tot_reqs}"
    );
    assert!(
        dash["kpis"]["failovers_recovered"].as_i64().unwrap() >= 1,
        "expected >= 1 failover_recovered"
    );
    assert!(
        dash["kpis"]["approx_provider_bill_nano_usd"]
            .as_i64()
            .unwrap()
            > 0,
        "expected positive approx_provider_bill_nano_usd"
    );
    assert!(dash["kpis"]["tokens_in"].as_i64().unwrap() > 0);
    assert!(dash["kpis"]["tokens_out"].as_i64().unwrap() > 0);
    assert_eq!(dash["provider_key_stats"].as_array().unwrap().len(), 3);
    assert!(!dash["model_bill_breakdown"].as_array().unwrap().is_empty());
    assert!(!dash["incident_feed"].as_array().unwrap().is_empty());
    assert!(!dash["ledger"].as_array().unwrap().is_empty());

    let (st, _, dash_p1) = api_req(
        &base,
        Method::GET,
        "/v1/tenants/tenant_a/dashboard?range=7d&project_id=research-1",
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let p1_reqs = dash_p1["kpis"]["total_requests"].as_i64().unwrap();
    assert!(
        p1_reqs > 0 && p1_reqs < tot_reqs,
        "expected strict project filter: p1={p1_reqs}, all={tot_reqs}"
    );

    drop(store);
}

#[tokio::test]
async fn live_byok_key_verification_probes_upstream_and_persists_honest_status() {
    let (_dir, base, store, key_a, _key_b, _admin, _ta, _tb) = setup_test_env().await;

    // 1. Live 200 key -> ok: true, status: "live", persisted as last_health_status = "live"
    let (st, _, k_live) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "Live Key",
            "provider": "openai",
            "api_key": "sk-live-ok-1234567890"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(k_live["last_health_status"].is_null());
    let live_id = k_live["key_id"].as_str().unwrap().to_string();

    let (st, _, v_live) = api_req(
        &base,
        Method::POST,
        &format!("/v1/tenants/tenant_a/provider-keys/{live_id}/verify"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_live["ok"], true);
    assert_eq!(v_live["status"], "live");
    assert_eq!(v_live["http_status"], 200);

    // 2. Invalid 401 key -> ok: false, status: "invalid_key", raw key never echoed
    let (st, _, k_bad) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "Fake Key",
            "provider": "openai",
            "api_key": "sk-invalid-401-secret-token"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bad_id = k_bad["key_id"].as_str().unwrap().to_string();

    let (st, _, v_bad) = api_req(
        &base,
        Method::POST,
        &format!("/v1/tenants/tenant_a/provider-keys/{bad_id}/verify"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_bad["ok"], false);
    assert_eq!(v_bad["status"], "invalid_key");
    assert_eq!(v_bad["http_status"], 401);
    assert!(!v_bad.to_string().contains("sk-invalid-401-secret-token"));

    // 3. 402 out_of_credits & 429 rate_limited & 503 provider_error
    for (secret, exp_ok, exp_status, exp_code) in [
        ("sk-credits-402-token", false, "out_of_credits", 402),
        ("sk-rate-limit-429-token", true, "rate_limited", 429),
        ("sk-error-503-token", false, "provider_error", 503),
    ] {
        let (_, _, created) = api_req(
            &base,
            Method::POST,
            "/v1/tenants/tenant_a/provider-keys",
            &key_a,
            &[],
            Some(json!({ "name": exp_status, "provider": "openai", "api_key": secret })),
        )
        .await;
        let kid = created["key_id"].as_str().unwrap();
        let (st, _, v) = api_req(
            &base,
            Method::POST,
            &format!("/v1/tenants/tenant_a/provider-keys/{kid}/verify"),
            &key_a,
            &[],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["ok"], exp_ok);
        assert_eq!(v["status"], exp_status);
        assert_eq!(v["http_status"], exp_code);
    }

    // 4. Closed port -> status: "unreachable", ok: false
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "groq".to_string(),
                display_name: "Groq Closed".to_string(),
                protocol: ProviderProtocol::OpenAiCompatible,
                base_url: format!("http://{closed_addr}/v1"),
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                auth_scheme: ProviderAuthScheme::Bearer,
                default_headers: Default::default(),
                quirks: ProviderQuirks::default(),
                default_rpm: None,
                default_tpm: None,
                enabled: true,
                builtin: false,
            },
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let (_, _, k_unreach) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(
            json!({ "name": "Unreachable", "provider": "groq", "api_key": "gsk_closed_port_test" }),
        ),
    )
    .await;
    let uid = k_unreach["key_id"].as_str().unwrap();
    let (st, _, v_unreach) = api_req(
        &base,
        Method::POST,
        &format!("/v1/tenants/tenant_a/provider-keys/{uid}/verify"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_unreach["ok"], false);
    assert_eq!(v_unreach["status"], "unreachable");
    assert!(v_unreach["http_status"].is_null());

    // Confirm persisted last_health_status on GET /provider-keys
    let (_, _, list_res) = api_req(
        &base,
        Method::GET,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        None,
    )
    .await;
    let keys = list_res["keys"].as_array().unwrap();
    let live_row = keys.iter().find(|k| k["key_id"] == live_id).unwrap();
    let bad_row = keys.iter().find(|k| k["key_id"] == bad_id).unwrap();
    assert_eq!(live_row["last_health_status"], "live");
    assert_eq!(live_row["last_health_http_status"], 200);
    assert_eq!(bad_row["last_health_status"], "invalid_key");
    assert_eq!(bad_row["last_health_http_status"], 401);
    assert!(!bad_row["last_health_message"]
        .as_str()
        .unwrap_or_default()
        .is_empty());

    drop(store);
}

#[tokio::test]
async fn project_key_pinning_enforces_strict_bound_keys_without_silent_failover() {
    let (_dir, base, store, key_a, _key_b, _admin, ta_task_id, _tb) = setup_test_env().await;

    // Create two OpenAI keys: Key A and Key B
    let (st, _, ka) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "Pinned Key A",
            "provider": "openai",
            "api_key": "sk-good-pinned-a-0001"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ka_id = ka["key_id"].as_str().unwrap().to_string();

    let (st, _, kb) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/provider-keys",
        &key_a,
        &[],
        Some(json!({
            "name": "Unpinned Key B",
            "provider": "openai",
            "api_key": "sk-good-unpinned-b-0002"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let _kb_id = kb["key_id"].as_str().unwrap().to_string();

    // Create project pinned ONLY to Key A, with default_model = "gpt-4o-mini"
    let (st, _, proj) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({
            "slug": "strict-pin",
            "name": "Strict Pin",
            "pinned_provider_key_ids": [ka_id],
            "default_model": "gpt-4o-mini"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(proj["default_model"], "gpt-4o-mini");

    let tid_str = ta_task_id.to_string();

    // Call WITHOUT specifying model -> uses default_model & routes via Pinned Key A
    let (st, hdrs, _) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "strict-pin"),
        ],
        Some(json!({
            "messages": [{ "role": "user", "content": "hello pin" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get("x-orbit-key-name").unwrap(), "Pinned Key A");

    // Disable Key A (Key B is still enabled, but NOT pinned to strict-pin!)
    let (st, _, _) = api_req(
        &base,
        Method::PATCH,
        &format!("/v1/tenants/tenant_a/provider-keys/{ka_id}"),
        &key_a,
        &[],
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Must fail with 403 PROJECT_NO_ELIGIBLE_PROVIDER_KEY instead of silently using Key B
    let (st, _, err_body) = api_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "strict-pin"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "must not use B" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(
        err_body.to_string().contains("PROJECT_KEY_NOT_PINNED"),
        "expected PROJECT_KEY_NOT_PINNED, got: {err_body}"
    );

    drop(store);
}

#[tokio::test]
async fn project_isolated_memory_namespaces_reads_writes_searches_and_clear() {
    let (_dir, base, store, key_a, _key_b, _admin, _ta_task_id, _tb) = setup_test_env().await;
    let t0 = OffsetDateTime::now_utc();
    let state_agent_id = AgentId::from_uuid(Uuid::new_v4());
    let mut state_caps = CapabilitySet::new();
    state_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::StateWrite {
                namespace: "*".into(),
            },
            expires_at: t0 + Duration::days(30),
            revoked: false,
            bound_params: Default::default(),
        })
        .unwrap();
    state_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::StateRead {
                namespace: "*".into(),
            },
            expires_at: t0 + Duration::days(30),
            revoked: false,
            bound_params: Default::default(),
        })
        .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id: state_agent_id,
            version: "1.0.0".into(),
            name: "state-agent".into(),
            runtime: "mock".into(),
            entrypoint: "echo".into(),
            capability_ceiling: state_caps,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: t0,
        })
        .await
        .unwrap();
    let tid_a = TenantId::new("tenant_a").unwrap();
    store
        .set_agent_tenant(state_agent_id, "1.0.0", &tid_a)
        .await
        .unwrap();
    let (st, _, created_task) = api_req(
        &base,
        Method::POST,
        "/v1/tasks",
        &key_a,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": state_agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("ik-{}", Uuid::new_v4()),
            "requested_capabilities": [
                {
                    "grant_id": Uuid::new_v4(),
                    "capability": { "kind": "state_write", "namespace": "*" },
                    "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
                },
                {
                    "grant_id": Uuid::new_v4(),
                    "capability": { "kind": "state_read", "namespace": "*" },
                    "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
                }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_task}");
    let state_tid = orbit_core::TaskId::from_uuid(
        Uuid::parse_str(created_task["task_id"].as_str().unwrap()).unwrap(),
    );
    store
        .transition_task(
            state_tid,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    let (st, _, pa) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({ "slug": "alpha", "name": "Alpha" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let alpha_id = pa["project_id"].as_str().unwrap().to_string();

    let (st, _, pb) = api_req(
        &base,
        Method::POST,
        "/v1/tenants/tenant_a/projects",
        &key_a,
        &[],
        Some(json!({ "slug": "beta", "name": "Beta" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let beta_id = pb["project_id"].as_str().unwrap().to_string();

    let tid_str = state_tid.to_string();

    // Write same key "greeting" under alpha and beta
    let (st, _, put_a) = api_req(
        &base,
        Method::PUT,
        "/v1/state/shared_project/mem/greeting",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "alpha"),
        ],
        Some(json!({ "value": { "msg": "hello-alpha" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put_a failed: {put_a}");
    assert_eq!(put_a["key"], "greeting");

    let (st, _, put_b) = api_req(
        &base,
        Method::PUT,
        "/v1/state/shared_project/mem/greeting",
        &key_a,
        &[
            ("x-orbit-task-id", &tid_str),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "beta"),
        ],
        Some(json!({ "value": { "msg": "hello-beta" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put_b failed: {put_b}");
    assert_eq!(put_b["key"], "greeting");

    // Read under alpha -> sees hello-alpha
    let (st, _, get_a) = api_req(
        &base,
        Method::GET,
        "/v1/state/shared_project/mem/greeting",
        &key_a,
        &[("x-orbit-project", "alpha")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(get_a["value"]["msg"], "hello-alpha");
    assert_eq!(get_a["key"], "greeting");

    // List project memory for alpha -> only 1 entry with stripped key
    let (st, _, mem_a) = api_req(
        &base,
        Method::GET,
        &format!("/v1/tenants/tenant_a/projects/{alpha_id}/memory"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_a["total_count"], 1);
    assert_eq!(mem_a["entries"][0]["key"], "greeting");

    // Clear alpha memory -> deleted_count: 1; beta remains intact!
    let (st, _, clr_a) = api_req(
        &base,
        Method::DELETE,
        &format!("/v1/tenants/tenant_a/projects/{alpha_id}/memory"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(clr_a["deleted_count"], 1);

    let (st, _, mem_b) = api_req(
        &base,
        Method::GET,
        &format!("/v1/tenants/tenant_a/projects/{beta_id}/memory"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_b["total_count"], 1);
    assert_eq!(mem_b["entries"][0]["key"], "greeting");

    drop(store);
}
