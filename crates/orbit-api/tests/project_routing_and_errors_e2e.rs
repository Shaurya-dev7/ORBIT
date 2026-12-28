//! Phase P1 E2E Tests:
//! 1. Optional project budgets (unlimited default + clear-to-null + name edit preserves budget)
//! 2. Actionable fail-fast GatewayErrorResponse (`PROVIDER_KEY_MISSING`, `TENANT_BYOK_REQUIRED`)
//! 3. 3-of-5 pinned keys + `X-Orbit-Role` routing + `PROJECT_KEY_NOT_PINNED`
//! 4. `@<key_alias>/<model>` shorthand routing & prefix stripping
//! 5. Shared workspace `orb_...` key vs project-locked `orb_...` key (`PROJECT_SCOPE_MISMATCH`)
//! 6. Zero secret leakage in error responses & headers

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    GrantId, OrbitClock, ProjectRoutingConfig, ProviderAuthScheme, ProviderProtocol,
    ProviderQuirks, ProviderSpec, Role, RoleRouteTarget, TenantId, TenantQuota, TenantRecord,
    TenantStatus, VirtualClock,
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

struct MockRecorder {
    hits: AtomicUsize,
    last_auth: tokio::sync::Mutex<Option<String>>,
    last_model: tokio::sync::Mutex<Option<String>>,
}

async fn mock_upstream(
    axum::extract::State(rec): axum::extract::State<Arc<MockRecorder>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    rec.hits.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("")
        .to_string();
    *rec.last_auth.lock().await = Some(auth);
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    *rec.last_model.lock().await = Some(model.clone());

    if headers.contains_key("anthropic-version") {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "msg_p1",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{ "type": "text", "text": "anthropic ok" }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 10, "output_tokens": 5 }
            })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-p1",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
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

struct TestRig {
    _dir: TempDir,
    base_url: String,
    tenant_id: String,
    admin_key: String,
    task_id: String,
    task_id_2: String,
    attempt_epoch: u64,
    recorder: Arc<MockRecorder>,
    store: Arc<dyn StateStore>,
}

async fn setup_rig() -> TestRig {
    let dir = TempDir::new().unwrap();
    let recorder = Arc::new(MockRecorder {
        hits: AtomicUsize::new(0),
        last_auth: tokio::sync::Mutex::new(None),
        last_model: tokio::sync::Mutex::new(None),
    });

    let up_router = Router::new()
        .route("/v1/chat/completions", post(mock_upstream))
        .route("/v1/messages", post(mock_upstream))
        .with_state(Arc::clone(&recorder));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, up_router).await.unwrap();
    });
    let up_base = format!("http://{up_addr}/v1");

    let db_path = dir.path().join("orbit_p1.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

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

    for pid in ["openai", "anthropic", "groq", "gemini", "mistral"] {
        store
            .upsert_provider(
                &TenantId::default_tenant(),
                &ProviderSpec {
                    provider_id: pid.into(),
                    display_name: pid.into(),
                    base_url: up_base.clone(),
                    env_api_key_names: vec![],
                    secret_prefixes: vec![],
                    protocol: if pid == "anthropic" {
                        ProviderProtocol::AnthropicMessages
                    } else {
                        ProviderProtocol::OpenAiCompatible
                    },
                    auth_scheme: if pid == "anthropic" {
                        ProviderAuthScheme::ApiKeyHeader {
                            header_name: "x-api-key".into(),
                        }
                    } else {
                        ProviderAuthScheme::Bearer
                    },
                    default_headers: if pid == "anthropic" {
                        BTreeMap::from([("anthropic-version".into(), "2023-06-01".into())])
                    } else {
                        BTreeMap::new()
                    },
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
    }

    let tenant_id = "t_p1_test".to_string();
    let tid = TenantId::new(&tenant_id).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: "P1 Test Tenant".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();

    store
        .credit_tenant_balance_idempotent(
            &tid,
            orbit_core::CreditLedgerKind::StarterGrant,
            50_000_000_000, // $50.00
            Some("p1-seed"),
            "P1 seed credits",
            Some(true),
            t0,
        )
        .await
        .unwrap();

    let (admin_key, pfx, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid.clone(),
            name: "p1-admin".into(),
            key_prefix: pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash,
            roles: vec![Role::Admin],
            project_id: None,
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::Llm { model: "*".into() },
        expires_at: t0 + Duration::days(30),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "p1-agent".into(),
            runtime: "mock".into(),
            entrypoint: "echo".into(),
            capability_ceiling: caps,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: t0,
        })
        .await
        .unwrap();
    store
        .set_agent_tenant(agent_id, "1.0.0", &tid)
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
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let auth_val = format!("Bearer {admin_key}");
    let (st_t, _, created_task) = send_req(
        &base_url,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth_val)],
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
    assert_eq!(st_t, StatusCode::CREATED);
    let task_id = created_task["task_id"].as_str().unwrap().to_string();
    let tid_obj = orbit_core::TaskId::from_uuid(Uuid::parse_str(&task_id).unwrap());
    store
        .transition_task(
            tid_obj,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(orbit_core::AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    let (st_t2, _, created_task2) = send_req(
        &base_url,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth_val)],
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
    assert_eq!(st_t2, StatusCode::CREATED);
    let task_id_2 = created_task2["task_id"].as_str().unwrap().to_string();
    let tid_obj2 = orbit_core::TaskId::from_uuid(Uuid::parse_str(&task_id_2).unwrap());
    store
        .transition_task(
            tid_obj2,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(orbit_core::AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    TestRig {
        _dir: dir,
        base_url,
        tenant_id,
        admin_key,
        task_id,
        task_id_2,
        attempt_epoch: 1,
        recorder,
        store,
    }
}

#[tokio::test]
async fn p1_optional_budgets_fail_fast_errors_pinning_roles_aliases_and_scope() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);
    let epoch_str = rig.attempt_epoch.to_string();

    // Scenario 0: 0 keys -> TENANT_BYOK_REQUIRED (403)
    let (st0, _, b0) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st0, StatusCode::FORBIDDEN);
    assert_eq!(b0["error"]["code"], "TENANT_BYOK_REQUIRED");
    assert_eq!(b0["error"]["retryable"], false);
    assert_eq!(rig.recorder.hits.load(Ordering::SeqCst), 0);

    // Add 1 OpenAI key ("OpenAI Main")
    let raw_openai = "sk-secret-openai-main-999111";
    let (st_k1, _, k1_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "OpenAI Main", "provider": "openai", "api_key": raw_openai })),
    )
    .await;
    assert_eq!(st_k1, StatusCode::CREATED);
    let k1_id = k1_body["key_id"].as_str().unwrap().to_string();

    // Scenario 2: OpenAI-Only Key + gemini-4-neon -> PROVIDER_KEY_MISSING (403, $0.00, 0 upstream hits)
    let (st2, _, b2) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
        ],
        Some(json!({ "model": "gemini-4-neon", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st2, StatusCode::FORBIDDEN);
    assert_eq!(b2["error"]["type"], "orbit_configuration_error");
    assert_eq!(b2["error"]["code"], "PROVIDER_KEY_MISSING");
    assert_eq!(b2["error"]["retryable"], false);
    assert_eq!(
        b2["error"]["details"]["available_providers"],
        json!(["openai"])
    );
    assert_eq!(b2["error"]["details"]["resolved_provider"], "gemini");
    assert!(b2["error"]["message"].as_str().unwrap().contains("$0.00"));
    assert_eq!(rig.recorder.hits.load(Ordering::SeqCst), 0);
    assert!(!serde_json::to_string(&b2).unwrap().contains(raw_openai));

    // Scenario 1: Optional Budget (omit budget -> unlimited -> tight budget -> clear to null -> edit name preserves)
    let (st_p1, _, p1_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "research-1" })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::CREATED);
    assert_eq!(p1_body["daily_budget_nano_usd"], Value::Null);
    let p1_id = p1_body["project_id"].as_str().unwrap().to_string();

    // Call succeeds with unlimited project budget
    let (st_ok1, h_ok1, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st_ok1, StatusCode::OK);
    assert_eq!(h_ok1.get("x-orbit-project").unwrap(), "research-1");
    assert_eq!(
        h_ok1.get("x-orbit-selected-key-name").unwrap(),
        "OpenAI Main"
    );

    // Set tight cap = 1 nano_usd -> next call blocked
    let (st_cap, _, cap_body) = send_req(
        &rig.base_url,
        Method::PATCH,
        &format!("/v1/tenants/{}/projects/{p1_id}", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "daily_budget_nano_usd": 1 })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::OK);
    assert_eq!(cap_body["daily_budget_nano_usd"], 1);

    // Edit name without sending budget -> cap preserved!
    let (st_name, _, name_body) = send_req(
        &rig.base_url,
        Method::PATCH,
        &format!("/v1/tenants/{}/projects/{p1_id}", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "Research One" })),
    )
    .await;
    assert_eq!(st_name, StatusCode::OK);
    assert_eq!(name_body["daily_budget_nano_usd"], 1);

    let (st_exhausted, _, b_exh) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st_exhausted, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(b_exh["code"], "PROJECT_BUDGET_EXHAUSTED");

    // Clear budget back to null -> unlimited again!
    let (st_clr, _, clr_body) = send_req(
        &rig.base_url,
        Method::PATCH,
        &format!("/v1/tenants/{}/projects/{p1_id}", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "daily_budget_nano_usd": null })),
    )
    .await;
    assert_eq!(st_clr, StatusCode::OK);
    assert_eq!(clr_body["daily_budget_nano_usd"], Value::Null);

    let (st_ok2, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "research-1"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st_ok2, StatusCode::OK);

    // Add 4 more named keys (total 5)
    let raw_anth = "sk-secret-anth-research-222";
    let raw_groq = "sk-secret-groq-triage-333";
    let raw_gem = "sk-secret-gem-unpinned-444";
    let raw_mis = "sk-secret-mis-unpinned-555";
    let (_, _, k2_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "key1-research", "provider": "anthropic", "api_key": raw_anth })),
    )
    .await;
    let (_, _, k3_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "key2-triage", "provider": "groq", "api_key": raw_groq })),
    )
    .await;
    let _ = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "key4-gemini", "provider": "gemini", "api_key": raw_gem })),
    )
    .await;
    let _ = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "key5-mistral", "provider": "mistral", "api_key": raw_mis })),
    )
    .await;

    let k2_id = k2_body["key_id"].as_str().unwrap().to_string();
    let k3_id = k3_body["key_id"].as_str().unwrap().to_string();

    // Scenario 3: 3-of-5 Pinned Keys Isolation + Role Routing on app-builder
    let mut role_routes = BTreeMap::new();
    role_routes.insert(
        "triage".into(),
        RoleRouteTarget {
            provider_key_id: k3_id.clone(),
            default_model: Some("llama-3.3-70b-versatile".into()),
            fallback_key_ids: vec![],
        },
    );
    role_routes.insert(
        "researcher".into(),
        RoleRouteTarget {
            provider_key_id: k2_id.clone(),
            default_model: Some("claude-3-5-sonnet-20241022".into()),
            fallback_key_ids: vec![],
        },
    );
    role_routes.insert(
        "coder".into(),
        RoleRouteTarget {
            provider_key_id: k1_id.clone(),
            default_model: Some("gpt-4o-mini".into()),
            fallback_key_ids: vec![],
        },
    );
    let cfg = ProjectRoutingConfig {
        role_routes,
        allow_model_override: false,
    };
    let (st_ab, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "slug": "app-builder",
            "name": "App Builder",
            "routing_mode": "advanced_role_routing",
            "pinned_provider_key_ids": [k1_id, k2_id, k3_id],
            "routing_config_json": serde_json::to_string(&cfg).unwrap()
        })),
    )
    .await;
    assert_eq!(st_ab, StatusCode::CREATED);

    for (role, expected_key) in [
        ("triage", "key2-triage"),
        ("researcher", "key1-research"),
        ("coder", "OpenAI Main"),
    ] {
        let (st_r, h_r, b_r) = send_req(
            &rig.base_url,
            Method::POST,
            "/v1/chat/completions",
            &[
                ("authorization", &auth_val),
                ("x-orbit-task-id", &rig.task_id),
                ("x-orbit-attempt-epoch", &epoch_str),
                ("x-orbit-project", "app-builder"),
                ("x-orbit-role", role),
            ],
            Some(json!({ "model": "auto", "messages": [{"role": "user", "content": "hi"}] })),
        )
        .await;
        assert_eq!(st_r, StatusCode::OK, "role={role}: {b_r}");
        assert_eq!(h_r.get("x-orbit-selected-key-name").unwrap(), expected_key);
    }

    // Unpinned key #4 -> 403 PROJECT_KEY_NOT_PINNED listing only the 3 pinned key names
    let (st_pin, _, b_pin) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "app-builder"),
        ],
        Some(
            json!({ "model": "gemini-2.5-flash", "messages": [{"role": "user", "content": "hi"}] }),
        ),
    )
    .await;
    assert_eq!(st_pin, StatusCode::FORBIDDEN);
    assert_eq!(b_pin["error"]["code"], "PROJECT_KEY_NOT_PINNED");
    let pinned_names = b_pin["error"]["details"]["pinned_key_names"]
        .as_array()
        .unwrap();
    assert_eq!(pinned_names.len(), 3);
    assert!(!serde_json::to_string(&b_pin).unwrap().contains(raw_gem));

    // Scenario 4: @key-alias/model shorthand strips prefix
    let (st_al, h_al, b_al) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id_2),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "app-builder"),
        ],
        Some(json!({ "model": "@key1-research/claude-3-5-sonnet-20241022", "messages": [{"role": "user", "content": "Explain @alias routing"}] })),
    )
    .await;
    assert_eq!(st_al, StatusCode::OK, "alias: {b_al}");
    assert_eq!(
        h_al.get("x-orbit-selected-key-name").unwrap(),
        "key1-research"
    );
    assert_eq!(
        *rig.recorder.last_model.lock().await,
        Some("claude-3-5-sonnet-20241022".to_string())
    );

    // Scenario 5 & 6: Shared key vs Project-Locked key (PROJECT_SCOPE_MISMATCH) + Zero secret leakage
    let (_, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "research-2" })),
    )
    .await;
    let (st_lk, _, locked_key_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &[("authorization", &auth_val)],
        Some(json!({ "tenant_id": rig.tenant_id, "name": "locked-r1", "roles": ["operator"], "project_id": p1_id })),
    )
    .await;
    assert_eq!(st_lk, StatusCode::CREATED, "locked key: {locked_key_resp}");
    let locked_orb = locked_key_resp["plaintext_key"].as_str().unwrap();
    let locked_auth = format!("Bearer {locked_orb}");

    let (st_mm, _, b_mm) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &locked_auth),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", &epoch_str),
            ("x-orbit-project", "research-2"),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] })),
    )
    .await;
    assert_eq!(st_mm, StatusCode::FORBIDDEN);
    assert_eq!(b_mm["error"]["code"], "PROJECT_SCOPE_MISMATCH");
    let mm_str = serde_json::to_string(&b_mm).unwrap();
    for secret in [raw_openai, raw_anth, raw_groq, raw_gem, raw_mis] {
        assert!(!mm_str.contains(secret));
    }
}

#[tokio::test]
async fn zero_header_dropin_gateway_routing_fail_fast_and_handoff() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    // Register one OpenAI provider key only (no Gemini key).
    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI DropIn",
            "provider": "openai",
            "api_key": "sk-dropin-test-openai-secret-9999",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    // 1. Bare OpenAI-style call (NO X-Orbit-Task-Id, NO X-Orbit-Attempt-Epoch) -> 200
    let (st1, h1, b1) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "Call 1 research"}]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "drop-in call 1 failed: {b1}");
    let run1_id = h1
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .expect("missing x-orbit-run-id")
        .to_string();
    assert_eq!(
        h1.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("OpenAI DropIn")
    );
    assert!(h1.get("x-orbit-selected-model").is_some());

    // 2. Unconfigured provider (gemini-4-neon) without task headers -> 403 PROVIDER_KEY_MISSING ($0.00 charged)
    let (st_ff, _, b_ff) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "messages": [{"role": "user", "content": "should fail fast"}]
        })),
    )
    .await;
    assert_eq!(st_ff, StatusCode::FORBIDDEN, "expected 403: {b_ff}");
    assert_eq!(b_ff["error"]["code"], "PROVIDER_KEY_MISSING");
    assert!(b_ff["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("$0.00"));

    // 3. 2-step handoff via X-Orbit-Context-From without task headers -> links both runs
    let (st2, h2, b2) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-context-from", &run1_id),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "Call 2 coder"}]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK, "drop-in call 2 failed: {b2}");
    let run2_id = h2
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .expect("missing x-orbit-run-id on call 2")
        .to_string();

    let (st_runs, _, runs_body) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/gateway/runs?limit=10",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_runs, StatusCode::OK);
    let runs = runs_body["runs"].as_array().expect("runs array");
    let r2 = runs
        .iter()
        .find(|r| r["run_id"].as_str() == Some(run2_id.as_str()))
        .expect("run2 not found in /v1/gateway/runs");
    assert!(r2["parent_run_ids"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p.as_str() == Some(run1_id.as_str())));
}

#[tokio::test]
async fn zero_header_dropin_15_distinct_calls_never_trip_watchdog_and_fail_fast_works() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    // Register one OpenAI provider key only (no Gemini key).
    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI DropIn 15",
            "provider": "openai",
            "api_key": "sk-dropin-15-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    // Fire 15 distinct zero-header drop-in calls in a row -> all 15 MUST return 200.
    for i in 1..=15 {
        let (st, _, body) = send_req(
            &rig.base_url,
            Method::POST,
            "/v1/chat/completions",
            &[("authorization", &auth_val)],
            Some(json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": format!("Distinct drop-in request #{i}")}]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "drop-in call #{i} failed: {body}");
    }

    // Call #16 targeting unconfigured provider -> clean 403 PROVIDER_KEY_MISSING ($0.00 charged).
    let (st_ff, _, b_ff) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "messages": [{"role": "user", "content": "fail fast after 15 calls"}]
        })),
    )
    .await;
    assert_eq!(st_ff, StatusCode::FORBIDDEN, "expected 403: {b_ff}");
    assert_eq!(b_ff["error"]["code"], "PROVIDER_KEY_MISSING");
    assert!(b_ff["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("$0.00"));
}

#[tokio::test]
async fn streaming_sse_stamps_x_orbit_project_header() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI Stream Header",
            "provider": "openai",
            "api_key": "sk-stream-header-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    let (st_p, _, p_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({ "name": "Stream Proj", "slug": "stream-proj" })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CREATED, "create project: {p_body}");

    let (st_s, hdrs, _) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-project", "stream-proj"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{"role": "user", "content": "check x-orbit-project header"}]
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-orbit-project").and_then(|v| v.to_str().ok()),
        Some("stream-proj"),
        "streaming SSE chat completions must stamp x-orbit-project"
    );
    assert!(hdrs
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/event-stream"));
}

#[tokio::test]
async fn streaming_fail_fast_returns_structured_provider_key_missing_and_refunds() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    // Register one OpenAI provider key only (no Gemini key).
    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI Stream FF",
            "provider": "openai",
            "api_key": "sk-stream-ff-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    let (st_cb, _, cb) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK, "credits before: {cb}");
    let before = cb["balance_nano_usd"]
        .as_i64()
        .or_else(|| cb["balance_coins"].as_i64())
        .expect("balance field before");

    // 1. Streaming /v1/chat/completions for unconfigured provider (gemini-4-neon)
    let (st_chat, _, b_chat) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "stream": true,
            "messages": [{"role": "user", "content": "fail fast streaming chat"}]
        })),
    )
    .await;
    assert_eq!(st_chat, StatusCode::FORBIDDEN, "stream chat: {b_chat}");
    assert_eq!(
        b_chat["error"]["code"], "PROVIDER_KEY_MISSING",
        "expected PROVIDER_KEY_MISSING on stream chat: {b_chat}"
    );
    assert_eq!(b_chat["error"]["retryable"], false);
    assert_eq!(
        b_chat["error"]["details"]["docs_url"], "/docs/errors/#PROVIDER_KEY_MISSING",
        "missing docs_url on stream chat: {b_chat}"
    );

    // 2. Streaming /v1/responses for unconfigured provider (gemini-4-neon)
    let (st_resp, _, b_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/responses",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "stream": true,
            "input": "fail fast streaming responses"
        })),
    )
    .await;
    assert_eq!(st_resp, StatusCode::FORBIDDEN, "stream responses: {b_resp}");
    assert_eq!(
        b_resp["error"]["code"], "PROVIDER_KEY_MISSING",
        "expected PROVIDER_KEY_MISSING on stream responses: {b_resp}"
    );
    assert_eq!(b_resp["error"]["retryable"], false);
    assert_eq!(
        b_resp["error"]["details"]["docs_url"], "/docs/errors/#PROVIDER_KEY_MISSING",
        "missing docs_url on stream responses: {b_resp}"
    );

    // Confirm $0.00 credit delta across both streaming fail-fast rejections
    let (st_ca, _, ca) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_ca, StatusCode::OK, "credits after: {ca}");
    let after = ca["balance_nano_usd"]
        .as_i64()
        .or_else(|| ca["balance_coins"].as_i64())
        .expect("balance field after");
    assert_eq!(
        after, before,
        "streaming fail-fast must refund credits ($0.00 charged)"
    );
}

#[tokio::test]
async fn concurrent_10way_bare_dropin_burst_never_hits_stale_epoch() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI Burst",
            "provider": "openai",
            "api_key": "sk-burst-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    // Launch 10 concurrent bare drop-in calls (NO X-Orbit-Task-Id headers),
    // mixing /v1/chat/completions and /v1/responses, non-stream and stream.
    let mut handles = Vec::with_capacity(10);
    for i in 0..10 {
        let base_url = rig.base_url.clone();
        let auth = auth_val.clone();
        let use_responses = i % 2 == 1;
        let use_stream = i >= 6;
        handles.push(tokio::spawn(async move {
            let (path, payload) = if use_responses {
                (
                    "/v1/responses",
                    json!({
                        "model": "gpt-4o-mini",
                        "stream": use_stream,
                        "input": format!("concurrent bare responses call #{i}")
                    }),
                )
            } else {
                (
                    "/v1/chat/completions",
                    json!({
                        "model": "gpt-4o-mini",
                        "stream": use_stream,
                        "messages": [{"role": "user", "content": format!("concurrent bare chat call #{i}")}]
                    }),
                )
            };
            let (st, _, body) = send_req(
                &base_url,
                Method::POST,
                path,
                &[("authorization", &auth)],
                Some(payload),
            )
            .await;
            (i, path, use_stream, st, body)
        }));
    }

    for h in handles {
        let (i, path, use_stream, st, body) = h.await.expect("join burst task");
        assert_eq!(
            st,
            StatusCode::OK,
            "burst call #{i} ({path}, stream={use_stream}) failed: {body}"
        );
    }
}

#[tokio::test]
async fn dropin_calls_ignore_user_agents_without_llm_capability() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    // Register an OpenAI provider key only (no Gemini key).
    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI DropIn UserAgentTest",
            "provider": "openai",
            "api_key": "sk-user-agent-test-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    // FIRST register a user agent with ONLY state_read/state_write (NO llm:* capability!).
    let wf_id = Uuid::new_v4();
    let (st_ag, _, ag_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/agents",
        &[("authorization", &auth_val)],
        Some(json!({
            "agent_id": Uuid::new_v4(),
            "version": "1.0.0",
            "name": "kyc_researcher",
            "runtime": "python",
            "entrypoint": "kyc:run",
            "capability_ceiling": [
                {
                    "grant_id": Uuid::new_v4(),
                    "capability": { "kind": "state_read", "scope": "workflow", "namespace": format!("workflow.{wf_id}.kyc.*") },
                    "expires_at": "2030-01-01T00:00:00Z"
                },
                {
                    "grant_id": Uuid::new_v4(),
                    "capability": { "kind": "state_write", "scope": "workflow", "namespace": format!("workflow.{wf_id}.kyc.*") },
                    "expires_at": "2030-01-01T00:00:00Z"
                }
            ],
            "default_budget": {},
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(
        st_ag,
        StatusCode::CREATED,
        "register non-LLM agent: {ag_body}"
    );

    // Valid bare drop-in calls (chat + responses, non-stream + stream) MUST return 200 OK
    for (path, payload) in [
        (
            "/v1/chat/completions",
            json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "hi"}] }),
        ),
        (
            "/v1/chat/completions",
            json!({ "model": "gpt-4o-mini", "stream": true, "messages": [{"role": "user", "content": "hi"}] }),
        ),
        (
            "/v1/responses",
            json!({ "model": "gpt-4o-mini", "input": "hi" }),
        ),
        (
            "/v1/responses",
            json!({ "model": "gpt-4o-mini", "stream": true, "input": "hi" }),
        ),
    ] {
        let (st, _, body) = send_req(
            &rig.base_url,
            Method::POST,
            path,
            &[("authorization", &auth_val)],
            Some(payload),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "bare drop-in {path} must ignore non-LLM user agent: {body}"
        );
    }

    // Unconfigured provider (gemini-4-neon) MUST return 403 PROVIDER_KEY_MISSING with docs_url
    let (st_ff, _, b_ff) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "messages": [{"role": "user", "content": "fail fast"}]
        })),
    )
    .await;
    assert_eq!(st_ff, StatusCode::FORBIDDEN, "gemini-4-neon: {b_ff}");
    assert_eq!(b_ff["error"]["code"], "PROVIDER_KEY_MISSING");
    assert_eq!(
        b_ff["error"]["details"]["docs_url"],
        "/docs/errors/#PROVIDER_KEY_MISSING"
    );
}

#[tokio::test]
async fn dropin_calls_succeed_after_ceiling_registration_clock_advance() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI ClockAdvance",
            "provider": "openai",
            "api_key": "sk-clock-advance-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    let (st1, _, b1) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "call 1"}]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "call 1: {b1}");

    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;

    let (st2, _, b2) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "call 2 after clock advance"}]
        })),
    )
    .await;
    assert_eq!(
        st2,
        StatusCode::OK,
        "call 2 must NOT fail with CAPABILITY_CEILING_EXCEEDED: {b2}"
    );
}

#[tokio::test]
async fn dropin_burst_never_leaks_running_tasks_or_starves_worker_dispatch() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI NoLeak",
            "provider": "openai",
            "api_key": "sk-noleak-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    let running_before = rig
        .store
        .count_running_tasks_grouped()
        .await
        .expect("count running before")
        .total_running;

    // Fire 12 bare drop-in calls (mixing /v1/chat/completions & /v1/responses,
    // non-streaming & streaming) — 3x the default max_global_concurrency = 4.
    for i in 0..12 {
        let use_responses = i % 2 == 1;
        let use_stream = i >= 8;
        let (path, payload) = if use_responses {
            (
                "/v1/responses",
                json!({
                    "model": "gpt-4o-mini",
                    "stream": use_stream,
                    "input": format!("no-leak responses #{i}")
                }),
            )
        } else {
            (
                "/v1/chat/completions",
                json!({
                    "model": "gpt-4o-mini",
                    "stream": use_stream,
                    "messages": [{"role": "user", "content": format!("no-leak chat #{i}")}]
                }),
            )
        };
        let (st, _, body) = send_req(
            &rig.base_url,
            Method::POST,
            path,
            &[("authorization", &auth_val)],
            Some(payload),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "drop-in call #{i} ({path}, stream={use_stream}) failed: {body}"
        );
    }

    // Also fire a fail-fast error call (unconfigured provider) to confirm errors finalize too.
    let (st_ff, _, b_ff) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &auth_val)],
        Some(json!({
            "model": "gemini-4-neon",
            "messages": [{"role": "user", "content": "fail fast no-leak"}]
        })),
    )
    .await;
    assert_eq!(st_ff, StatusCode::FORBIDDEN, "expected 403: {b_ff}");
    assert_eq!(b_ff["error"]["code"], "PROVIDER_KEY_MISSING");

    let running_after = rig
        .store
        .count_running_tasks_grouped()
        .await
        .expect("count running after")
        .total_running;
    assert_eq!(
        running_after, running_before,
        "bare drop-in calls leaked running tasks (before={running_before}, after={running_after})"
    );
    assert!(
        running_after < 4,
        "bare drop-in burst saturated max_global_concurrency=4 (running_after={running_after})"
    );

    // Verify a queued task can immediately be dispatched when max_global_concurrency = 4.
    let now = OffsetDateTime::now_utc();
    let tid = TenantId::new(&rig.tenant_id).unwrap();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    rig.store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "queued-dispatch-agent".into(),
            runtime: "mock".into(),
            entrypoint: "echo".into(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    rig.store
        .set_agent_tenant(agent_id, "1.0.0", &tid)
        .await
        .unwrap();

    let (st_q, _, b_q) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth_val)],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_id.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("ik-noleak-{}", Uuid::new_v4()),
            "requested_capabilities": []
        })),
    )
    .await;
    assert_eq!(st_q, StatusCode::CREATED, "submit queued task: {b_q}");
    let queued_task_id =
        orbit_core::TaskId::from_uuid(Uuid::parse_str(b_q["task_id"].as_str().unwrap()).unwrap());

    let dispatched = rig
        .store
        .transition_task(
            queued_task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(orbit_core::AttemptEpoch::new(0)),
            now,
        )
        .await
        .expect("dispatch queued task immediately");
    assert_eq!(dispatched.id, queued_task_id);
    assert_eq!(dispatched.state, orbit_core::TaskState::Running);
    assert_eq!(dispatched.attempt_epoch.as_u64(), 1);
}

#[tokio::test]
async fn cross_epoch_step_key_llm_replay_costs_zero_and_fences_zombie() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI Replay",
            "provider": "openai",
            "api_key": "sk-replay-secret-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    let hits_before = rig.recorder.hits.load(Ordering::SeqCst);
    let task_uuid = Uuid::parse_str(&rig.task_id).unwrap();
    let task_id = orbit_core::TaskId::from_uuid(task_uuid);

    // 1. Live call on epoch=1 with X-Orbit-Step-Key: s1 -> succeeds, replayed=false, credits debited
    let (st1, h1, b1) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-step-key", "s1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "step 1 original"}]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "epoch=1 call failed: {b1}");
    assert_eq!(
        h1.get("x-orbit-replayed").and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let ep1_run_id = h1
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .expect("epoch=1 must return x-orbit-run-id")
        .to_string();
    assert_eq!(rig.recorder.hits.load(Ordering::SeqCst), hits_before + 1);

    // 2. Recover task to epoch=2 (Running -> Recovering -> Queued -> Running epoch=2)
    let now = OffsetDateTime::now_utc();
    rig.store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::RecoveryTriggered {
                reason: "simulated SIGKILL".into(),
            },
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    rig.store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::RecoveryReadyToRequeue,
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    let ep2 = rig
        .store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    assert_eq!(ep2.attempt_epoch.as_u64(), 2);

    // Snapshot credits BEFORE zombie & replay calls
    let (st_cb, _, cb) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK, "credits before replay: {cb}");
    let balance_before_replay = cb["balance_nano_usd"]
        .as_i64()
        .or_else(|| cb["balance_coins"].as_i64())
        .expect("balance_nano_usd before replay");

    // 3. Zombie call presenting stale epoch=1 -> MUST get 409 STALE_EPOCH (never replayed!)
    let (st_z, _, b_z) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-step-key", "s1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "zombie retry"}]
        })),
    )
    .await;
    assert_eq!(st_z, StatusCode::CONFLICT, "zombie must get 409: {b_z}");
    assert_eq!(
        b_z["error"]["code"]
            .as_str()
            .or_else(|| b_z["code"].as_str()),
        Some("STALE_EPOCH"),
        "expected STALE_EPOCH: {b_z}"
    );
    assert_eq!(rig.recorder.hits.load(Ordering::SeqCst), hits_before + 1);

    // 4. Recovery call on epoch=2 with X-Orbit-Step-Key: s1 -> 200, x-orbit-replayed: true,
    //    ZERO upstream HTTP calls, and EXACT 0 nUSD credit delta!
    let (st2, h2, b2) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-task-id", &rig.task_id),
            ("x-orbit-attempt-epoch", "2"),
            ("x-orbit-step-key", "s1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "step 1 recovery"}]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK, "epoch=2 replay failed: {b2}");
    assert_eq!(
        h2.get("x-orbit-replayed").and_then(|v| v.to_str().ok()),
        Some("true"),
        "epoch=2 recovery with matching X-Orbit-Step-Key must return x-orbit-replayed: true"
    );
    assert_eq!(
        rig.recorder.hits.load(Ordering::SeqCst),
        hits_before + 1,
        "replayed call must make ZERO additional upstream HTTP calls"
    );

    let (st_ca, _, ca) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_ca, StatusCode::OK, "credits after replay: {ca}");
    let balance_after_replay = ca["balance_nano_usd"]
        .as_i64()
        .or_else(|| ca["balance_coins"].as_i64())
        .expect("balance_nano_usd after replay");
    assert_eq!(
        balance_after_replay, balance_before_replay,
        "replayed LLM checkpoint must have exact 0 nUSD credit delta"
    );

    // 5. Replayed response MUST preserve the persisted epoch=1 x-orbit-run-id,
    //    which resolves in GET /v1/gateway/runs and links cleanly as a parent_run_id.
    let ep2_run_id = h2
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .expect("epoch=2 replay must preserve x-orbit-run-id")
        .to_string();
    assert_eq!(
        ep2_run_id, ep1_run_id,
        "replayed response must return original epoch=1 x-orbit-run-id"
    );
    let (st_gr, _, gr_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/gateway/runs/{ep2_run_id}"),
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_gr, StatusCode::OK, "get replayed run: {gr_body}");

    let (st_ds, h_ds, b_ds) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-context-from", &ep2_run_id),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "downstream using replayed lineage"}]
        })),
    )
    .await;
    assert_eq!(st_ds, StatusCode::OK, "downstream call failed: {b_ds}");
    let ds_run_id = h_ds
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .expect("downstream must return x-orbit-run-id");
    let (st_dsg, _, dsg_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/gateway/runs/{ds_run_id}"),
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_dsg, StatusCode::OK, "get downstream run: {dsg_body}");
    let parents = dsg_body["parent_run_ids"]
        .as_array()
        .expect("parent_run_ids array");
    assert!(
        parents.iter().any(|v| v.as_str() == Some(&ep2_run_id)),
        "expected replayed run_id {ep2_run_id} in downstream parent_run_ids: {dsg_body}"
    );
}

#[tokio::test]
async fn anthropic_messages_endpoint_translates_and_fail_fasts() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);

    let (st_k, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "OpenAI AnthropicBridge",
            "provider": "openai",
            "api_key": "sk-anthropic-bridge-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED);

    // 1. Live POST /v1/messages returns compliant Anthropic Messages JSON + x-orbit-* headers
    let (st_ok, h_ok, b_ok) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/messages",
        &[
            ("x-api-key", &rig.admin_key),
            ("anthropic-version", "2023-06-01"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "max_tokens": 64,
            "system": "Be concise.",
            "messages": [{"role": "user", "content": "Say hello"}]
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "POST /v1/messages failed: {b_ok}");
    assert_eq!(b_ok["type"], "message");
    assert_eq!(b_ok["role"], "assistant");
    assert_eq!(b_ok["content"][0]["type"], "text");
    assert!(b_ok["usage"]["input_tokens"].as_u64().unwrap_or(0) > 0);
    assert!(b_ok["usage"]["output_tokens"].as_u64().unwrap_or(0) > 0);
    assert_eq!(
        h_ok.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("OpenAI AnthropicBridge")
    );
    assert!(h_ok
        .get("x-orbit-run-id")
        .and_then(|v| v.to_str().ok())
        .is_some());

    // 2. Unconfigured provider -> 403 PROVIDER_KEY_MISSING at $0.00
    let (st_cb, _, cb) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK);
    let before = cb["balance_nano_usd"]
        .as_i64()
        .or_else(|| cb["balance_coins"].as_i64())
        .unwrap();

    let (st_ff, _, b_ff) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/messages",
        &[
            ("x-api-key", &rig.admin_key),
            ("anthropic-version", "2023-06-01"),
        ],
        Some(json!({
            "model": "gemini-4-neon",
            "max_tokens": 32,
            "messages": [{"role": "user", "content": "fail fast"}]
        })),
    )
    .await;
    assert_eq!(st_ff, StatusCode::FORBIDDEN, "expected 403: {b_ff}");
    assert_eq!(b_ff["error"]["code"], "PROVIDER_KEY_MISSING");

    let (st_ca, _, ca) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_ca, StatusCode::OK);
    let after = ca["balance_nano_usd"]
        .as_i64()
        .or_else(|| ca["balance_coins"].as_i64())
        .unwrap();
    assert_eq!(after, before, "PROVIDER_KEY_MISSING must cost $0.00");
}

#[tokio::test]
async fn openrouter_bare_slugs_and_project_locked_key_write_rbac() {
    let rig = setup_rig().await;
    let ws_auth = format!("Bearer {}", rig.admin_key);

    // 0. Register openrouter mock provider
    let now = OffsetDateTime::now_utc();
    let up_base = rig
        .store
        .get_provider("openai")
        .await
        .unwrap()
        .unwrap()
        .spec
        .base_url;
    rig.store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "openrouter".into(),
                display_name: "OpenRouter".into(),
                base_url: up_base,
                env_api_key_names: vec![],
                secret_prefixes: vec!["sk-or-".into()],
                protocol: ProviderProtocol::OpenAiCompatible,
                auth_scheme: ProviderAuthScheme::Bearer,
                default_headers: BTreeMap::new(),
                quirks: ProviderQuirks::default(),
                default_rpm: None,
                default_tpm: None,
                enabled: true,
                builtin: false,
            },
            now,
        )
        .await
        .unwrap();

    // 1. Workspace key (orb_ws_...) CAN create provider key + project + mint locked orb_proj_ key
    let (st_pk, _, pk_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &ws_auth)],
        Some(json!({
            "name": "OR Primary",
            "provider": "openrouter",
            "api_key": "sk-or-v1-test-openrouter-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(
        st_pk,
        StatusCode::CREATED,
        "ws create provider key: {pk_body}"
    );
    let pk_id = pk_body["key_id"]
        .as_str()
        .or_else(|| pk_body["id"].as_str())
        .expect("provider key id")
        .to_string();

    let (st_pr, _, pr_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &ws_auth)],
        Some(json!({ "name": "OR Project", "slug": "or-proj" })),
    )
    .await;
    assert_eq!(st_pr, StatusCode::CREATED, "ws create project: {pr_body}");
    let project_id = pr_body["project_id"].as_str().unwrap().to_string();

    let (st_lk, _, lk_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &[("authorization", &ws_auth)],
        Some(json!({
            "tenant_id": rig.tenant_id,
            "name": "OR Locked Key",
            "project_id": project_id,
            "roles": ["admin"]
        })),
    )
    .await;
    assert_eq!(st_lk, StatusCode::CREATED, "mint locked key: {lk_body}");
    let locked_raw = lk_body["plaintext_key"].as_str().unwrap().to_string();
    let locked_auth = format!("Bearer {locked_raw}");

    // 2. Bare "openrouter/free" and "recursive/flint-v1.1:free" resolve to openrouter automatically
    for slug in ["openrouter/free", "recursive/flint-v1.1:free"] {
        let (st, h, b) = send_req(
            &rig.base_url,
            Method::POST,
            "/v1/chat/completions",
            &[("authorization", &locked_auth)],
            Some(json!({
                "model": slug,
                "messages": [{"role": "user", "content": "hi"}]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "bare slug {slug} failed: {b}");
        assert_eq!(
            h.get("x-orbit-provider-used").and_then(|v| v.to_str().ok()),
            Some("openrouter"),
            "slug {slug} must route to openrouter"
        );
        assert_eq!(
            h.get("x-orbit-selected-key-name")
                .and_then(|v| v.to_str().ok()),
            Some("OR Primary")
        );
    }

    // 3. Project-locked orb_proj_ key CANNOT perform workspace-level project or provider-key writes
    let (st_cp, _, b_cp) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &locked_auth)],
        Some(json!({ "name": "Rogue Project", "slug": "rogue-proj" })),
    )
    .await;
    assert_eq!(
        st_cp,
        StatusCode::FORBIDDEN,
        "locked create project: {b_cp}"
    );
    assert_eq!(
        b_cp["error"]["code"]
            .as_str()
            .or_else(|| b_cp["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_cp}"
    );

    let (st_up, _, b_up) = send_req(
        &rig.base_url,
        Method::PATCH,
        &format!("/v1/tenants/{}/projects/{project_id}", rig.tenant_id),
        &[("authorization", &locked_auth)],
        Some(json!({ "name": "Hijacked Name" })),
    )
    .await;
    assert_eq!(st_up, StatusCode::FORBIDDEN, "locked patch project: {b_up}");
    assert_eq!(
        b_up["error"]["code"]
            .as_str()
            .or_else(|| b_up["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_up}"
    );

    let (st_dp, _, b_dp) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{}/projects/{project_id}", rig.tenant_id),
        &[("authorization", &locked_auth)],
        None,
    )
    .await;
    assert_eq!(
        st_dp,
        StatusCode::FORBIDDEN,
        "locked delete project: {b_dp}"
    );
    assert_eq!(
        b_dp["error"]["code"]
            .as_str()
            .or_else(|| b_dp["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_dp}"
    );

    let (st_ck, _, b_ck) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &locked_auth)],
        Some(json!({
            "name": "Evil Key",
            "provider": "openai",
            "api_key": "sk-evil-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(
        st_ck,
        StatusCode::FORBIDDEN,
        "locked create provider key: {b_ck}"
    );
    assert_eq!(
        b_ck["error"]["code"]
            .as_str()
            .or_else(|| b_ck["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_ck}"
    );

    let (st_uk, _, b_uk) = send_req(
        &rig.base_url,
        Method::PATCH,
        &format!("/v1/tenants/{}/provider-keys/{pk_id}", rig.tenant_id),
        &[("authorization", &locked_auth)],
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(
        st_uk,
        StatusCode::FORBIDDEN,
        "locked patch provider key: {b_uk}"
    );
    assert_eq!(
        b_uk["error"]["code"]
            .as_str()
            .or_else(|| b_uk["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_uk}"
    );

    let (st_dk, _, b_dk) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{}/provider-keys/{pk_id}", rig.tenant_id),
        &[("authorization", &locked_auth)],
        None,
    )
    .await;
    assert_eq!(
        st_dk,
        StatusCode::FORBIDDEN,
        "locked delete provider key: {b_dk}"
    );
    assert_eq!(
        b_dk["error"]["code"]
            .as_str()
            .or_else(|| b_dk["code"].as_str()),
        Some("PROJECT_SCOPE_MISMATCH"),
        "unexpected body: {b_dk}"
    );

    // 4. Workspace key CAN cleanly delete the provider key and project
    let (st_wdk, _, _) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{}/provider-keys/{pk_id}", rig.tenant_id),
        &[("authorization", &ws_auth)],
        None,
    )
    .await;
    assert_eq!(st_wdk, StatusCode::OK);

    let (st_wdp, _, _) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!(
            "/v1/tenants/{}/projects/{project_id}?force=true",
            rig.tenant_id
        ),
        &[("authorization", &ws_auth)],
        None,
    )
    .await;
    assert_eq!(st_wdp, StatusCode::OK);
}

#[tokio::test]
async fn streaming_pinning_routing_config_persist_and_alias_with_spaces() {
    let rig = setup_rig().await;
    let auth_val = format!("Bearer {}", rig.admin_key);
    let now = OffsetDateTime::now_utc();
    let up_base = rig
        .store
        .get_provider("openai")
        .await
        .unwrap()
        .unwrap()
        .spec
        .base_url;
    for pid in ["nvidia", "openrouter"] {
        rig.store
            .upsert_provider(
                &TenantId::default_tenant(),
                &ProviderSpec {
                    provider_id: pid.into(),
                    display_name: pid.into(),
                    base_url: up_base.clone(),
                    env_api_key_names: vec![],
                    secret_prefixes: vec![],
                    protocol: ProviderProtocol::OpenAiCompatible,
                    auth_scheme: ProviderAuthScheme::Bearer,
                    default_headers: BTreeMap::new(),
                    quirks: ProviderQuirks::default(),
                    default_rpm: None,
                    default_tpm: None,
                    enabled: true,
                    builtin: false,
                },
                now,
            )
            .await
            .unwrap();
    }

    let (st_nv, _, nv_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "Stress NVIDIA",
            "provider": "nvidia",
            "api_key": "nvapi-pin-test-0001",
            "enabled": true,
            "priority_rank": 1,
        })),
    )
    .await;
    assert_eq!(st_nv, StatusCode::CREATED, "nvidia key: {nv_body}");
    let nv_id = nv_body["key_id"].as_str().unwrap().to_string();

    let (st_or, _, or_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/provider-keys", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "Stress OpenRouter",
            "provider": "openrouter",
            "api_key": "sk-or-v1-pin-test-0002",
            "enabled": true,
            "priority_rank": 2,
        })),
    )
    .await;
    assert_eq!(st_or, StatusCode::CREATED, "openrouter key: {or_body}");
    let or_id = or_body["key_id"].as_str().unwrap().to_string();

    let (st_p1, _, p1_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "Pinned NV Only",
            "slug": "pinned-nv",
            "pinned_provider_key_ids": [nv_id],
        })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::CREATED, "pinned project: {p1_body}");
    let p1_id = p1_body["project_id"].as_str().unwrap().to_string();

    let hits_before = rig.recorder.hits.load(Ordering::SeqCst);
    let (_, _, cb) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    let bal_before = cb["balance_nano_usd"]
        .as_i64()
        .or_else(|| cb["balance_coins"].as_i64())
        .unwrap();

    // 1a. stream: true requesting "openrouter/free" on pinned-nv -> 403 PROJECT_KEY_NOT_PINNED ($0.00, 0 upstream)
    let (st_s, _, b_s) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-project", "pinned-nv"),
        ],
        Some(json!({
            "model": "openrouter/free",
            "stream": true,
            "messages": [{"role": "user", "content": "should be blocked"}]
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::FORBIDDEN, "stream pinning failed: {b_s}");
    assert_eq!(b_s["error"]["code"], "PROJECT_KEY_NOT_PINNED");
    assert_eq!(rig.recorder.hits.load(Ordering::SeqCst), hits_before);

    // 1b. Unpinned @Stress OpenRouter/openrouter/free AND @stress-openrouter/openrouter/free -> 403 PROJECT_KEY_NOT_PINNED
    for alias_model in [
        "@Stress OpenRouter/openrouter/free",
        "@stress-openrouter/openrouter/free",
    ] {
        let (st_a, _, b_a) = send_req(
            &rig.base_url,
            Method::POST,
            "/v1/chat/completions",
            &[
                ("authorization", &auth_val),
                ("x-orbit-project", "pinned-nv"),
            ],
            Some(json!({
                "model": alias_model,
                "messages": [{"role": "user", "content": "alias blocked"}]
            })),
        )
        .await;
        assert_eq!(st_a, StatusCode::FORBIDDEN, "{alias_model}: {b_a}");
        assert_eq!(
            b_a["error"]["code"], "PROJECT_KEY_NOT_PINNED",
            "{alias_model} must return PROJECT_KEY_NOT_PINNED, got: {b_a}"
        );
    }

    let (_, _, ca) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/tenant/credits",
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    let bal_after = ca["balance_nano_usd"]
        .as_i64()
        .or_else(|| ca["balance_coins"].as_i64())
        .unwrap();
    assert_eq!(
        bal_after, bal_before,
        "blocked pinning/alias calls must cost $0.00"
    );

    let (st_l, _, lb) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/tenants/{}/projects/{p1_id}/logs", rig.tenant_id),
        &[("authorization", &auth_val)],
        None,
    )
    .await;
    assert_eq!(st_l, StatusCode::OK);
    assert!(
        lb["logs"].as_array().unwrap().iter().any(
            |l| l["code"] == "PROJECT_KEY_NOT_PINNED" && l["cost_nano_usd"].as_u64() == Some(0)
        ),
        "expected zero-cost PROJECT_KEY_NOT_PINNED in project logs: {lb}"
    );

    // 2. Create project with routing_mode + routing_config object directly -> persisted immediately!
    let (st_p2, _, p2_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_id),
        &[("authorization", &auth_val)],
        Some(json!({
            "name": "Dual Role Project",
            "slug": "dual-role",
            "routing_mode": "advanced_role_routing",
            "pinned_provider_key_ids": [nv_id, or_id],
            "routing_config": {
                "allow_model_override": true,
                "role_routes": {
                    "triage": { "provider_key_id": or_id, "default_model": "openrouter/free" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::CREATED, "create dual role: {p2_body}");
    assert_eq!(p2_body["routing_mode"], "advanced_role_routing");
    assert_eq!(
        p2_body["routing_config"]["role_routes"]["triage"]["provider_key_id"],
        or_id
    );

    // 2a. X-Orbit-Role: triage with model: "auto" routes to openrouter key
    let (st_r, h_r, b_r) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_val),
            ("x-orbit-project", "dual-role"),
            ("x-orbit-role", "triage"),
        ],
        Some(json!({
            "model": "auto",
            "messages": [{"role": "user", "content": "route triage"}]
        })),
    )
    .await;
    assert_eq!(st_r, StatusCode::OK, "triage auto route: {b_r}");
    assert_eq!(
        h_r.get("x-orbit-selected-key-name")
            .and_then(|v| v.to_str().ok()),
        Some("Stress OpenRouter")
    );

    // 2b. Pinned @Stress OpenRouter/openrouter/free AND @stress-openrouter/openrouter/free both succeed (200 OK)
    for alias_model in [
        "@Stress OpenRouter/openrouter/free",
        "@stress-openrouter/openrouter/free",
    ] {
        let (st_a2, h_a2, b_a2) = send_req(
            &rig.base_url,
            Method::POST,
            "/v1/chat/completions",
            &[
                ("authorization", &auth_val),
                ("x-orbit-project", "dual-role"),
            ],
            Some(json!({
                "model": alias_model,
                "messages": [{"role": "user", "content": "alias ok"}]
            })),
        )
        .await;
        assert_eq!(st_a2, StatusCode::OK, "{alias_model}: {b_a2}");
        assert_eq!(
            h_a2.get("x-orbit-selected-key-name")
                .and_then(|v| v.to_str().ok()),
            Some("Stress OpenRouter")
        );
    }
}
