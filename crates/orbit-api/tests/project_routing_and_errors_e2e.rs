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
