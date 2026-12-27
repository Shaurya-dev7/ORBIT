//! Phase P2 E2E Tests:
//! 1. Drop-In Key 1 (Research) -> Key 2 (Coder) Handoff (> 8 KiB offload, prefix preserved, lineage)
//! 2. Streaming SSE Handoff (`stream: true` emits X-Orbit-Run-Id and persists on finish)
//! 3. Taint Carryover (`X-Orbit-Context-Taint`), Cross-Tenant 404 (`HANDOFF_RUN_NOT_FOUND`),
//!    and Project-Locked 403 (`HANDOFF_SCOPE_MISMATCH`)
//! 4. Zero Secret Leakage in `GET /v1/gateway/runs` and handoff blocks

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Body;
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
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, GrantId, OrbitClock, ProjectRoutingConfig, ProviderAuthScheme, ProviderProtocol,
    ProviderQuirks, ProviderSpec, Role, RoleRouteTarget, TaintState, TenantId, TenantQuota,
    TenantRecord, TenantStatus, VirtualClock,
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
    last_messages: tokio::sync::Mutex<Option<Value>>,
}

async fn mock_upstream(
    axum::extract::State(rec): axum::extract::State<Arc<MockRecorder>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    rec.hits.fetch_add(1, Ordering::SeqCst);
    *rec.last_messages.lock().await = body.get("messages").cloned();
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("gpt-4o-mini")
        .to_string();

    if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
        let sse = concat!(
            "data: {\"id\":\"chatcmpl-s1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Streamed research finding.\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":6}}\n\n",
            "data: [DONE]\n\n"
        );
        return (
            StatusCode::OK,
            [("content-type", "text/event-stream")],
            Body::from(sse),
        )
            .into_response();
    }

    if headers.contains_key("anthropic-version") {
        let big_research = "RESEARCH_FINDING: ".to_string() + &"X".repeat(10 * 1024);
        return (
            StatusCode::OK,
            Json(json!({
                "id": "msg_p2",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{ "type": "text", "text": big_research }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 12, "output_tokens": 20 }
            })),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-p2",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "coder implemented fix" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 15, "completion_tokens": 8, "total_tokens": 23 }
        })),
    )
        .into_response()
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
async fn p2_gateway_handoff_streaming_taint_isolation_and_zero_secret_leak() {
    let dir = TempDir::new().unwrap();
    let recorder = Arc::new(MockRecorder {
        hits: AtomicUsize::new(0),
        last_messages: tokio::sync::Mutex::new(None),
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

    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit_p2.db"), false)
            .await
            .unwrap(),
    );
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
        .with_artifacts(Arc::clone(&artifacts))
        .with_require_tenant_byok(true)
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()),
        )),
    );

    for pid in ["openai", "anthropic"] {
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

    let ta = TenantId::new("t_p2_a").unwrap();
    let tb = TenantId::new("t_p2_b").unwrap();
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
                50_000_000_000,
                Some("p2-seed"),
                "P2 seed credits",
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
            name: "p2-a".into(),
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            project_id: None,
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
            name: "p2-b".into(),
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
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
            name: "p2-agent".into(),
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
        .set_agent_tenant(agent_id, "1.0.0", &ta)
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
    let base = format!("http://{addr}");

    let auth_a = format!("Bearer {key_a}");
    let auth_b = format!("Bearer {key_b}");

    // Create task for Tenant A & dispatch to Running(epoch=1)
    let (_, _, task_resp) = send_req(
        &base,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth_a)],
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
    let task_id_a = task_resp["task_id"].as_str().unwrap().to_string();
    let task_uuid_a = orbit_core::TaskId::from_uuid(Uuid::parse_str(&task_id_a).unwrap());
    store
        .transition_task(
            task_uuid_a,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    // Add 2 BYOK keys for Tenant A: Key 1 (Researcher, Anthropic), Key 2 (Coder, OpenAI)
    let raw_k1 = "sk-ant-secret-research-p2-111";
    let raw_k2 = "sk-openai-secret-coder-p2-222";
    let (_, _, k1) = send_req(
        &base,
        Method::POST,
        "/v1/tenants/t_p2_a/provider-keys",
        &[("authorization", &auth_a)],
        Some(json!({ "name": "Key 1 Research", "provider": "anthropic", "api_key": raw_k1 })),
    )
    .await;
    let (_, _, k2) = send_req(
        &base,
        Method::POST,
        "/v1/tenants/t_p2_a/provider-keys",
        &[("authorization", &auth_a)],
        Some(json!({ "name": "Key 2 Coder", "provider": "openai", "api_key": raw_k2 })),
    )
    .await;
    let k1_id = k1["key_id"].as_str().unwrap().to_string();
    let k2_id = k2["key_id"].as_str().unwrap().to_string();

    let mut role_routes = BTreeMap::new();
    role_routes.insert(
        "researcher".into(),
        RoleRouteTarget {
            provider_key_id: k1_id.clone(),
            default_model: Some("claude-3-5-sonnet-20241022".into()),
            fallback_key_ids: vec![],
        },
    );
    role_routes.insert(
        "coder".into(),
        RoleRouteTarget {
            provider_key_id: k2_id.clone(),
            default_model: Some("gpt-4o-mini".into()),
            fallback_key_ids: vec![],
        },
    );
    let cfg = ProjectRoutingConfig {
        role_routes,
        allow_model_override: false,
    };
    let (_, _, proj_a) = send_req(
        &base,
        Method::POST,
        "/v1/tenants/t_p2_a/projects",
        &[("authorization", &auth_a)],
        Some(json!({
            "slug": "p2-proj-a",
            "name": "P2 Project A",
            "routing_mode": "advanced_role_routing",
            "pinned_provider_key_ids": [k1_id, k2_id],
            "routing_config_json": serde_json::to_string(&cfg).unwrap()
        })),
    )
    .await;
    let proj_a_id = proj_a["project_id"].as_str().unwrap().to_string();

    let (_, _, proj_b) = send_req(
        &base,
        Method::POST,
        "/v1/tenants/t_p2_a/projects",
        &[("authorization", &auth_a)],
        Some(json!({ "name": "P2 Project B" })),
    )
    .await;
    let proj_b_id = proj_b["project_id"].as_str().unwrap().to_string();

    // Mark task_a tainted so Call 1 records TaintState and Call 2 carries it over
    store
        .update_task_taint(
            task_uuid_a,
            &TaintState::Tainted {
                sources: vec!["external_web".into()],
            },
            t0,
        )
        .await
        .unwrap();

    // 1. Call 1 (Researcher on Key 1 -> >10 KiB offloaded + X-Orbit-Run-Id)
    let (st1, h1, _) = send_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_a),
            ("x-orbit-task-id", &task_id_a),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "p2-proj-a"),
            ("x-orbit-role", "researcher"),
        ],
        Some(json!({ "model": "auto", "messages": [{"role": "user", "content": "Research X"}] })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let run1_id = h1
        .get("x-orbit-run-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(run1_id.starts_with("run_"));

    // 2. Call 2 (Coder on Key 2 with X-Orbit-Context-From: <run1_id>)
    let (st2, h2, _) = send_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_a),
            ("x-orbit-task-id", &task_id_a),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-project", "p2-proj-a"),
            ("x-orbit-role", "coder"),
            ("x-orbit-context-from", &run1_id),
        ],
        Some(json!({
            "model": "auto",
            "messages": [
                {"role": "system", "content": "IMMUTABLE_CODER_SYSTEM"},
                {"role": "user", "content": "Implement finding"}
            ]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(h2.get("x-orbit-context-applied").unwrap(), &run1_id);
    assert!(h2
        .get("x-orbit-context-taint")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("external_web"));
    let run2_id = h2
        .get("x-orbit-run-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // Verify system prompt prefix preserved + <orbit-handoff> + artifact handle injected
    let msgs = recorder.last_messages.lock().await.clone().unwrap();
    let arr = msgs.as_array().unwrap();
    assert_eq!(arr[0]["role"], "system");
    assert_eq!(arr[0]["content"], "IMMUTABLE_CODER_SYSTEM");
    let handoff_msg = arr[1]["content"].as_str().unwrap();
    assert!(handoff_msg.contains("<orbit-handoff>"));
    assert!(handoff_msg.contains("orbit://artifact/"));
    assert_eq!(arr[2]["content"], "Implement finding");

    // Verify GET /v1/gateway/runs/{run2_id} lineage & zero secret leakage
    let (st_get2, _, run2_dto) = send_req(
        &base,
        Method::GET,
        &format!("/v1/gateway/runs/{run2_id}"),
        &[("authorization", &auth_a)],
        None,
    )
    .await;
    assert_eq!(st_get2, StatusCode::OK);
    assert_eq!(run2_dto["parent_run_ids"], json!([run1_id]));
    let dto_str = serde_json::to_string(&run2_dto).unwrap();
    assert!(!dto_str.contains(raw_k1));
    assert!(!dto_str.contains(raw_k2));
    assert!(!dto_str.contains(&key_a));

    // 3. Streaming SSE Handoff
    let (st_s, hs, _) = send_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_a),
            ("x-orbit-task-id", &task_id_a),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{"role": "user", "content": "Stream test"}]
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::OK);
    let stream_run_id = hs
        .get("x-orbit-run-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    // Give background task a moment to persist gateway_runs after stream EOF
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let (st_s_get, _, s_dto) = send_req(
        &base,
        Method::GET,
        &format!("/v1/gateway/runs/{stream_run_id}"),
        &[("authorization", &auth_a)],
        None,
    )
    .await;
    assert_eq!(st_s_get, StatusCode::OK);
    assert!(s_dto["summary_text"]
        .as_str()
        .unwrap()
        .contains("Streamed research finding"));

    // 4. Cross-Tenant 404 HANDOFF_RUN_NOT_FOUND ($0.00, 0 upstream hits)
    let hits_before_404 = recorder.hits.load(Ordering::SeqCst);
    // Register task for Tenant B
    let agent_b = AgentId::from_uuid(Uuid::new_v4());
    let mut caps_b = CapabilitySet::new();
    caps_b
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::Llm { model: "*".into() },
            expires_at: t0 + Duration::days(30),
            revoked: false,
            bound_params: Default::default(),
        })
        .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id: agent_b,
            version: "1.0.0".into(),
            name: "p2-b".into(),
            runtime: "mock".into(),
            entrypoint: "echo".into(),
            capability_ceiling: caps_b,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: t0,
        })
        .await
        .unwrap();
    store.set_agent_tenant(agent_b, "1.0.0", &tb).await.unwrap();
    let (_, _, tb_task) = send_req(
        &base,
        Method::POST,
        "/v1/tasks",
        &[("authorization", &auth_b)],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": agent_b.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("ik-b-{}", Uuid::new_v4()),
            "requested_capabilities": [{
                "grant_id": Uuid::new_v4(),
                "capability": { "kind": "llm", "model": "*" },
                "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
            }]
        })),
    )
    .await;
    let tid_b = tb_task["task_id"].as_str().unwrap().to_string();
    store
        .transition_task(
            orbit_core::TaskId::from_uuid(Uuid::parse_str(&tid_b).unwrap()),
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            t0,
        )
        .await
        .unwrap();

    let (st_xtenant, _, b_xt) = send_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &auth_b),
            ("x-orbit-task-id", &tid_b),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-context-from", &run1_id),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "steal"}] })),
    )
    .await;
    assert_eq!(st_xtenant, StatusCode::NOT_FOUND);
    assert_eq!(b_xt["error"]["code"], "HANDOFF_RUN_NOT_FOUND");
    assert_eq!(recorder.hits.load(Ordering::SeqCst), hits_before_404);

    // 5. Project-locked orb_... key crossing projects -> 403 HANDOFF_SCOPE_MISMATCH
    let (_, _, lk_b) = send_req(
        &base,
        Method::POST,
        "/v1/auth/keys",
        &[("authorization", &auth_a)],
        Some(json!({
            "tenant_id": "t_p2_a",
            "name": "locked-b",
            "roles": ["operator"],
            "project_id": proj_b_id
        })),
    )
    .await;
    let locked_b_auth = format!("Bearer {}", lk_b["plaintext_key"].as_str().unwrap());
    let _ = proj_a_id;
    let (st_scope, _, b_scope) = send_req(
        &base,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &locked_b_auth),
            ("x-orbit-task-id", &task_id_a),
            ("x-orbit-attempt-epoch", "1"),
            ("x-orbit-context-from", &run1_id),
        ],
        Some(json!({ "model": "gpt-4o-mini", "messages": [{"role": "user", "content": "cross proj"}] })),
    )
    .await;
    assert_eq!(st_scope, StatusCode::FORBIDDEN);
    assert_eq!(b_scope["error"]["code"], "HANDOFF_SCOPE_MISMATCH");
}
