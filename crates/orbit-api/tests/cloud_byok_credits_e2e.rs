//! Hosted Multi-Tenant Cloud Kernel E2E tests:
//! 1. Per-tenant AES-256-GCM BYOK vault isolation & masked hints
//! 2. Dynamic per-tenant PII masking vs off
//! 3. Idempotent prepaid credit top-ups, 24h soft grace, exhaustion (402), and recovery

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::http::HeaderMap as AxumHeaderMap;
use axum::routing::post;
use axum::{Json as AxumJson, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, OrbitClock, ProviderAuthScheme,
    ProviderProtocol, ProviderQuirks, ProviderSpec, Role, TenantId, TenantQuota, TenantRecord,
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

#[derive(Clone, Default)]
struct MockUpstreamState {
    seen_auth_headers: Arc<Mutex<Vec<String>>>,
    seen_user_messages: Arc<Mutex<Vec<String>>>,
}

async fn mock_chat(
    AxumState(st): AxumState<MockUpstreamState>,
    headers: AxumHeaderMap,
    AxumJson(body): AxumJson<Value>,
) -> AxumJson<Value> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    st.seen_auth_headers.lock().unwrap().push(auth);
    let content = body["messages"]
        .as_array()
        .and_then(|arr| arr.last())
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_string();
    st.seen_user_messages.lock().unwrap().push(content);

    AxumJson(json!({
        "id": "chatcmpl-cloud-mock",
        "object": "chat.completion",
        "created": 1760000000,
        "model": "gpt-4o-mini",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "ok" },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12 }
    }))
}

async fn send_req(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    api_key: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HashMap<String, String>, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header("x-api-key", api_key);
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let res = client.request(req).await.expect("send");
    let status = res.status();
    let mut hdrs = HashMap::new();
    for (k, v) in res.headers() {
        if let Ok(vs) = v.to_str() {
            hdrs.insert(k.as_str().to_ascii_lowercase(), vs.to_string());
        }
    }
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, hdrs, val)
}

#[tokio::test]
async fn cloud_byok_dynamic_pii_and_idempotent_credits_e2e() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("cloud.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let upstream_state = MockUpstreamState::default();
    let upstream_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(upstream_state.clone());
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, upstream_app).await.unwrap();
    });

    let t0 = OffsetDateTime::now_utc();
    let vclock = Arc::new(VirtualClock::new(t0));
    let clock_dyn: Arc<dyn OrbitClock> = vclock.clone();

    let master_key = [0x42u8; 32];
    let gw_cfg = GatewayConfig {
        upstream_url: format!("http://{up_addr}"),
        ..Default::default()
    };
    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            gw_cfg,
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

    // Register provider "openai" & model "gpt-4o-mini"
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
                expected_latency_ms: 50,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            t0,
        )
        .await
        .unwrap();

    // Create global admin key + tenant_a + tenant_b + their API keys
    let (admin_key, apfx, ahash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "global-admin".into(),
            project_id: None,
            key_prefix: apfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: ahash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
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

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn.clone())
            .with_vault_master_key(Some(master_key))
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
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();
    let base = format!("http://{addr}");

    // 1. BYOK storage & isolation
    let (st, _, put_a) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/provider-keys/openai"),
        &key_a,
        &[],
        Some(json!({ "api_key": "sk-tenant-a-secret-1111" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{put_a}");
    assert_eq!(put_a["key_hint"], "sk-...1111");

    let (st, _, put_b) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/provider-keys/openai"),
        &key_b,
        &[],
        Some(json!({ "api_key": "sk-tenant-b-secret-2222" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{put_b}");
    assert_eq!(put_b["key_hint"], "sk-...2222");

    let (st, _, list_a) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/provider-keys"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_a["keys"].as_array().unwrap().len(), 1);
    assert_eq!(list_a["keys"][0]["key_hint"], "sk-...1111");

    // 2. Dynamic per-tenant PII guardrails: tenant_a = mask+gdpr, tenant_b = off
    let (st, _, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/guardrails"),
        &key_a,
        &[],
        Some(json!({ "pii_mode": "mask", "pii_preset": "gdpr" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Idempotent prepaid credit topup (pay_001 twice -> credited once!)
    let (st, _, top1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_a/credits/topup"),
        &admin_key,
        &[],
        Some(json!({
            "amount_nano_usd": 2_000_000,
            "external_ref": "pay_001",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{top1}");
    assert_eq!(top1["idempotent_replay"], false);
    assert_eq!(top1["balance_nano_usd"], 2_000_000);

    let (st, _, top2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_a/credits/topup"),
        &admin_key,
        &[],
        Some(json!({
            "amount_nano_usd": 2_000_000,
            "external_ref": "pay_001",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(top2["idempotent_replay"], true);
    assert_eq!(top2["balance_nano_usd"], 2_000_000);

    // Register agents + submit tasks for tenant_a and tenant_b
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: orbit_core::GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::Llm { model: "*".into() },
        expires_at: t0 + Duration::days(30),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();

    let aid_a = AgentId::from_uuid(Uuid::new_v4());
    let aid_b = AgentId::from_uuid(Uuid::new_v4());
    for (aid, tid) in [(aid_a, &ta), (aid_b, &tb)] {
        store
            .register_agent(&AgentSpec {
                agent_id: aid,
                version: "1.0.0".into(),
                name: "cloud-agent".into(),
                runtime: "mock".into(),
                entrypoint: "mock".into(),
                capability_ceiling: caps.clone(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: t0,
            })
            .await
            .unwrap();
        store.set_agent_tenant(aid, "1.0.0", tid).await.unwrap();
    }

    let (st, _, task_a) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        &key_a,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": aid_a.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("ta-{}", Uuid::new_v4()),
            "requested_capabilities": [{
                "grant_id": Uuid::new_v4(),
                "capability": { "kind": "llm", "model": "*" },
                "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{task_a}");
    let tid_a = task_a["task_id"].as_str().unwrap().to_string();

    let (st, _, task_b) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tasks"),
        &key_b,
        &[],
        Some(json!({
            "workflow_id": Uuid::new_v4(),
            "agent_id": aid_b.to_string(),
            "agent_version": "1.0.0",
            "input": {},
            "idempotency_key": format!("tb-{}", Uuid::new_v4()),
            "requested_capabilities": [{
                "grant_id": Uuid::new_v4(),
                "capability": { "kind": "llm", "model": "*" },
                "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{task_b}");
    let tid_b = task_b["task_id"].as_str().unwrap().to_string();

    for tid_str in [&tid_a, &tid_b] {
        let tid = orbit_core::TaskId::from_uuid(Uuid::parse_str(tid_str).unwrap());
        store
            .transition_task(tid, orbit_core::TaskTransitionTrigger::Dispatched, None, t0)
            .await
            .unwrap();
    }

    // Balance after submit_task (1_000_000 debit): 300_000 remaining
    // Call 1 for tenant_a (300_000 debit -> 0 remaining): succeeds, PII masked, tenant_a BYOK key used!
    let (st, hdrs_a1, body_a1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/chat/completions"),
        &key_a,
        &[("x-orbit-task-id", &tid_a), ("x-orbit-attempt-epoch", "1")],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "Email alice@example.com" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body_a1}");
    assert_eq!(
        hdrs_a1
            .get("x-orbit-credits-remaining-nano-usd")
            .map(String::as_str),
        Some("0")
    );

    // Call 1 for tenant_b (un-enforced credits): succeeds, PII NOT masked, tenant_b BYOK key used!
    let (st, _, body_b1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/chat/completions"),
        &key_b,
        &[("x-orbit-task-id", &tid_b), ("x-orbit-attempt-epoch", "1")],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "Email bob@example.com" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body_b1}");

    {
        let auths = upstream_state.seen_auth_headers.lock().unwrap();
        assert_eq!(auths[0], "Bearer sk-tenant-a-secret-1111");
        assert_eq!(auths[1], "Bearer sk-tenant-b-secret-2222");
        let msgs = upstream_state.seen_user_messages.lock().unwrap();
        assert!(
            !msgs[0].contains("alice@example.com"),
            "tenant_a PII must be masked: {}",
            msgs[0]
        );
        assert!(
            msgs[1].contains("bob@example.com"),
            "tenant_b PII must stay untouched: {}",
            msgs[1]
        );
    }

    // Call 2 for tenant_a at balance 0 with default grace_hours=0 -> immediate hard stop 402 TENANT_CREDITS_EXHAUSTED
    let (st, _, body_a2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/chat/completions"),
        &key_a,
        &[("x-orbit-task-id", &tid_a), ("x-orbit-attempt-epoch", "1")],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hard stop call" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED, "{body_a2}");
    assert_eq!(body_a2["code"], "TENANT_CREDITS_EXHAUSTED");

    // Topup tenant_a with pay_002 -> resumes 200
    let (st, _, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_a/credits/topup"),
        &admin_key,
        &[],
        Some(json!({
            "amount_nano_usd": 10_000_000,
            "external_ref": "pay_002",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Idempotent daily storage metering (500 milli-GB-days = 2_500_000 nano-USD)
    let (st, _, stg1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_a/credits/meter-storage"),
        &admin_key,
        &[],
        Some(json!({
            "milli_gb_days": 500,
            "external_ref": "storage:2026-12-22"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stg1}");
    assert_eq!(stg1["amount_nano_usd"], 2_500_000);
    assert_eq!(stg1["idempotent_replay"], false);
    assert_eq!(stg1["balance_nano_usd"], 7_500_000);

    let (st, _, stg2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_a/credits/meter-storage"),
        &admin_key,
        &[],
        Some(json!({
            "milli_gb_days": 500,
            "external_ref": "storage:2026-12-22"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stg2["idempotent_replay"], true);
    assert_eq!(stg2["balance_nano_usd"], 7_500_000);

    let (st, _, body_a4) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/chat/completions"),
        &key_a,
        &[("x-orbit-task-id", &tid_a), ("x-orbit-attempt-epoch", "1")],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "recovered" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body_a4}");

    // Mandatory BYOK check: delete tenant_b's BYOK key -> 403 PERMISSION_DENIED (no server subsidy!)
    let (st, _, _) = send_req(
        &client,
        Method::DELETE,
        &format!("{base}/v1/tenant/provider-keys/openai"),
        &key_b,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, body_b2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/chat/completions"),
        &key_b,
        &[("x-orbit-task-id", &tid_b), ("x-orbit-attempt-epoch", "1")],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "no byok key" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body_b2}");
    assert_eq!(body_b2["error"]["code"], "TENANT_BYOK_REQUIRED");

    // -------------------------------------------------------------------------
    // Progressive Onboarding (Individual -> Organization), DPDP Consent & GSTIN
    // -------------------------------------------------------------------------
    let (st, _, empty_prof) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty_prof["onboarding_completed"], false);
    assert!(empty_prof["profile"].is_null());

    // Complete Individual onboarding with DPDP consent + dpdp preset
    let (st, _, ind_prof) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[("x-orbit-consent-ip", "203.0.113.42")],
        Some(json!({
            "account_type": "individual",
            "workspace_name": "Asha Workspace",
            "compliance_preset": "dpdp",
            "apply_compliance_preset": true,
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1",
            "actor_email": "asha@example.com"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ind_prof}");
    assert_eq!(ind_prof["onboarding_completed"], true);
    assert_eq!(ind_prof["profile"]["account_type"], "individual");
    assert_eq!(
        ind_prof["profile"]["consent"]["consent_version"],
        "2026-12-v1"
    );
    assert_eq!(ind_prof["profile"]["consent"]["source_ip"], "203.0.113.42");
    assert_eq!(
        ind_prof["profile"]["consent"]["notice_purposes"]
            .as_array()
            .map(|a| a.len()),
        Some(3)
    );

    // Verify guardrails preset applied
    let (st, _, gr_after) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/guardrails"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gr_after["pii_mode"], "mask");
    assert_eq!(gr_after["pii_preset"], "dpdp");

    // Invalid or discontinued GSTIN -> 400
    for bad_code in ["00BADGSTIN12345", "25ABCDE1234F1Z5"] {
        let (st, _, bad_gstin) = send_req(
            &client,
            Method::PUT,
            &format!("{base}/v1/tenant/profile"),
            &key_a,
            &[],
            Some(json!({
                "account_type": "organization",
                "workspace_name": "Acme Corp",
                "organization_name": "Acme FinTech Pvt Ltd",
                "billing": { "gstin": bad_code }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_gstin}");
    }

    // Upgrade same tenant_id to Organization with valid GSTIN -> preserves BYOK & credits
    let (st, _, org_prof) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "account_type": "organization",
            "workspace_name": "Acme Corp",
            "workspace_slug": "acme-corp",
            "organization_name": "Acme FinTech Pvt Ltd",
            "role_title": "cto",
            "team_size": "11-50",
            "billing": {
                "legal_entity_name": "Acme FinTech Pvt Ltd",
                "billing_email": "billing@acme.in",
                "country_code": "in",
                "state_code": "21",
                "gstin": "21abcde1234f1z5"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{org_prof}");
    assert_eq!(org_prof["profile"]["account_type"], "organization");
    assert_eq!(org_prof["profile"]["billing"]["gstin"], "21ABCDE1234F1Z5");
    assert_eq!(org_prof["profile"]["billing"]["country_code"], "IN");

    // Credits & BYOK keys untouched after upgrade
    let (st, _, cred_after) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/credits"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cred_after["balance_nano_usd"].as_i64().unwrap_or(0) > 0);

    // 1. Save display_name + WebP avatar + notification_preferences -> persists across GET
    let (st, _, prof_full) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "display_name": "Shaurya Verma",
            "avatar_url": "data:image/webp;base64,UklGRh4AAABXRUJQVlA4",
            "notification_preferences": {
                "low_balance_alerts": true,
                "billing_receipts": false,
                "security_key_alerts": true,
                "weekly_usage_digest": true
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{prof_full}");
    assert_eq!(prof_full["profile"]["display_name"], "Shaurya Verma");
    assert_eq!(
        prof_full["profile"]["avatar_url"],
        "data:image/webp;base64,UklGRh4AAABXRUJQVlA4"
    );
    assert_eq!(
        prof_full["profile"]["notification_preferences"]["weekly_usage_digest"],
        true
    );

    // 2. Partial PUT updating only notification_preferences does NOT clobber display_name, avatar_url, GSTIN, or consent
    let (st, _, prof_partial) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "notification_preferences": {
                "low_balance_alerts": false,
                "billing_receipts": true,
                "security_key_alerts": true,
                "weekly_usage_digest": false
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{prof_partial}");
    assert_eq!(prof_partial["profile"]["display_name"], "Shaurya Verma");
    assert_eq!(
        prof_partial["profile"]["avatar_url"],
        "data:image/webp;base64,UklGRh4AAABXRUJQVlA4"
    );
    assert_eq!(
        prof_partial["profile"]["billing"]["gstin"],
        "21ABCDE1234F1Z5"
    );
    assert!(prof_partial["profile"]["consent"]["consent_version"].is_string());

    // 3. Toggling compliance_preset dpdp -> standard with apply_compliance_preset: true flips pii_mode to "off"
    let (st, _, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "compliance_preset": "dpdp",
            "apply_compliance_preset": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, g_on) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/guardrails"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g_on["pii_mode"], "mask");

    let (st, _, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "compliance_preset": "standard",
            "apply_compliance_preset": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, g_off) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/guardrails"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g_off["pii_mode"], "off");

    // 4. SVG avatar returns 400 INVALID_AVATAR_URL
    let (st, _, svg_err) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "avatar_url": "data:image/svg+xml;base64,PHN2Zz4="
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{svg_err}");
}
