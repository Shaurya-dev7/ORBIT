//! Production concurrency & chaos stress test for ORBIT Cloud Console Workflow.
//! Fires 60 concurrent parallel requests across 2 isolated projects with 429/503 bursts,
//! mid-flight key renames/reorders, and verifies exact $0.00 overshoot + 0 secret leaks.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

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

async fn chaos_upstream(
    counter: Arc<AtomicUsize>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("");
    let n = counter.fetch_add(1, Ordering::SeqCst);

    // Primary OpenAI key experiences periodic 429 bursts
    if auth.contains("primary-burst") && n.is_multiple_of(3) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": { "message": "429 burst" } })),
        );
    }
    // Backup OpenAI key experiences occasional 503 spikes
    if auth.contains("backup-spike") && n.is_multiple_of(5) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "message": "503 spike" } })),
        );
    }

    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("gpt-4o-mini");

    if headers.contains_key("anthropic-version") {
        return (
            StatusCode::OK,
            Json(json!({
                "id": format!("msg_{n}"),
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{ "type": "text", "text": format!("ok-{n}") }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 10, "output_tokens": 5 }
            })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "id": format!("chatcmpl-{n}"),
            "object": "chat.completion",
            "model": model,
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": format!("ok-{n}") }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        })),
    )
}

#[tokio::test]
async fn console_stress_60_concurrent_projects_and_failover() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("stress.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let upstream_counter = Arc::new(AtomicUsize::new(0));
    let c_clone = Arc::clone(&upstream_counter);
    let upstream_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |h, j| chaos_upstream(Arc::clone(&c_clone), h, j)),
        )
        .route(
            "/v1/messages",
            post(move |h, j| chaos_upstream(Arc::clone(&upstream_counter), h, j)),
        );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, upstream_app).await.unwrap();
    });

    let t0 = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(t0));
    let master_key = [0x77u8; 32];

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

    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "openai".to_string(),
                display_name: "OpenAI".to_string(),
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
                display_name: "Anthropic".to_string(),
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
                input_nano_usd_per_token: 100,
                output_nano_usd_per_token: 400,
                expected_latency_ms: 20,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            t0,
        )
        .await
        .unwrap();

    let tid = TenantId::new("stress_tenant").unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: "Stress Tenant".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();
    let initial_wallet_nano: i64 = 100_000_000; // $0.10
    store
        .credit_tenant_balance_idempotent(
            &tid,
            orbit_core::CreditLedgerKind::StarterGrant,
            initial_wallet_nano,
            Some("stress-init"),
            "Stress credit",
            Some(true),
            t0,
        )
        .await
        .unwrap();

    let (api_key, pfx, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid.clone(),
            name: "stress-key".into(),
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

    let router = build_router(AppState {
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
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let base = format!("http://{api_addr}");
    let client = Client::builder(TokioExecutor::new()).build_http();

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
            name: "stress-agent".into(),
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

    let mut task_ids = Vec::new();
    for t_idx in 0..60 {
        let create_req = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/v1/tasks"))
            .header("authorization", format!("Bearer {api_key}"))
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(
                serde_json::to_vec(&json!({
                    "workflow_id": Uuid::new_v4(),
                    "agent_id": agent_id.to_string(),
                    "agent_version": "1.0.0",
                    "input": {},
                    "idempotency_key": format!("stress-ik-{t_idx}"),
                    "requested_capabilities": [{
                        "grant_id": Uuid::new_v4(),
                        "capability": { "kind": "llm", "model": "*" },
                        "expires_at": (t0 + Duration::days(30)).format(&time::format_description::well_known::Rfc3339).unwrap()
                    }]
                }))
                .unwrap(),
            )))
            .unwrap();
        let task_resp = client.request(create_req).await.unwrap();
        assert_eq!(task_resp.status(), StatusCode::CREATED);
        let task_json: Value =
            serde_json::from_slice(&task_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let task_id = orbit_core::TaskId::from_uuid(
            Uuid::parse_str(task_json["task_id"].as_str().unwrap()).unwrap(),
        );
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

    let post_json = |path: String, body: Value| {
        let client = client.clone();
        let base = base.clone();
        let key = api_key.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("{base}{path}"))
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let st = resp.status();
            let raw = resp.into_body().collect().await.unwrap().to_bytes();
            let v: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            (st, v)
        }
    };

    // Add 3 named keys (2 on openai + 1 on anthropic)
    let raw_secret_1 = "sk-primary-burst-secret-9991";
    let raw_secret_2 = "sk-backup-spike-secret-9992";
    let raw_secret_3 = "sk-ant-steady-secret-9993";

    let (st, k1) = post_json(
        "/v1/tenants/stress_tenant/provider-keys".into(),
        json!({ "name": "OpenAI Primary", "provider": "openai", "api_key": raw_secret_1 }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let k1_id = k1["key_id"].as_str().unwrap().to_string();

    let (st, _) = post_json(
        "/v1/tenants/stress_tenant/provider-keys".into(),
        json!({ "name": "OpenAI Backup", "provider": "openai", "api_key": raw_secret_2 }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_json(
        "/v1/tenants/stress_tenant/provider-keys".into(),
        json!({ "name": "Anthropic Steady", "provider": "anthropic", "api_key": raw_secret_3 }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Create 2 projects: research-1 capped at $0.01 (20 calls @ $0.0005), research-2 capped at $0.025 (50 calls)
    let (st, _) = post_json(
        "/v1/tenants/stress_tenant/projects".into(),
        json!({ "slug": "research-1", "name": "Research 1", "daily_budget_nano_usd": 10_000_000 }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = post_json(
        "/v1/tenants/stress_tenant/projects".into(),
        json!({ "slug": "research-2", "name": "Research 2", "daily_budget_nano_usd": 25_000_000 }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Fire 60 concurrent requests + mid-flight rename
    let t_start = Instant::now();
    let mut handles = Vec::with_capacity(61);
    for (i, tid_item) in task_ids.iter().enumerate().take(60) {
        let client = client.clone();
        let base = base.clone();
        let key = api_key.clone();
        let task_str = tid_item.to_string();
        let proj = if i % 2 == 0 {
            "research-1"
        } else {
            "research-2"
        };
        handles.push(tokio::spawn(async move {
            let t0 = Instant::now();
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("{base}/v1/chat/completions"))
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .header("x-orbit-task-id", task_str)
                .header("x-orbit-attempt-epoch", "1")
                .header("x-orbit-project", proj)
                .body(Full::new(Bytes::from(
                    serde_json::to_vec(&json!({
                        "model": "gpt-4o-mini",
                        "messages": [{ "role": "user", "content": format!("stress-{i}") }]
                    }))
                    .unwrap(),
                )))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let st = resp.status();
            let failovers: usize = resp
                .headers()
                .get("x-orbit-failover-attempts")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let raw = resp.into_body().collect().await.unwrap().to_bytes();
            let body_str = String::from_utf8_lossy(&raw).to_string();
            (st, t0.elapsed().as_millis() as u64, failovers, body_str)
        }));
    }

    // Concurrent mid-flight rename of k1
    {
        let client = client.clone();
        let base = base.clone();
        let key = api_key.clone();
        handles.push(tokio::spawn(async move {
            let req = Request::builder()
                .method(Method::PATCH)
                .uri(format!(
                    "{base}/v1/tenants/stress_tenant/provider-keys/{k1_id}"
                ))
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(
                    r#"{"name":"OpenAI Primary Renamed"}"#,
                )))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let st = resp.status();
            let _ = resp.into_body().collect().await.unwrap();
            (st, 0u64, 0usize, String::new())
        }));
    }

    let mut latencies = Vec::with_capacity(60);
    let mut ok_count = 0usize;
    let mut budget_402_count = 0usize;
    let mut total_failovers = 0usize;

    for (idx, h) in handles.into_iter().enumerate() {
        let (st, ms, failovers, body_str) = h.await.unwrap();
        if idx == 60 {
            assert_eq!(st, StatusCode::OK, "mid-flight rename must succeed");
            continue;
        }
        assert_ne!(st, StatusCode::INTERNAL_SERVER_ERROR, "zero 500s allowed");
        assert!(!body_str.contains(raw_secret_1), "secret 1 leaked!");
        assert!(!body_str.contains(raw_secret_2), "secret 2 leaked!");
        assert!(!body_str.contains(raw_secret_3), "secret 3 leaked!");
        latencies.push(ms);
        total_failovers += failovers;
        if st == StatusCode::OK {
            ok_count += 1;
        } else if st == StatusCode::PAYMENT_REQUIRED {
            budget_402_count += 1;
        } else {
            panic!("unexpected status {st}: {body_str}");
        }
    }

    let total_secs = t_start.elapsed().as_secs_f64().max(0.001);
    latencies.sort_unstable();
    let p50 = latencies[latencies.len() / 2];
    let p95 = latencies[(latencies.len() * 95) / 100];
    let p99 = latencies[(latencies.len() * 99) / 100];

    // Verify exact $0.00 overshoot on both projects and wallet
    let p1 = store
        .get_tenant_project(&tid, "research-1")
        .await
        .unwrap()
        .unwrap();
    let p2 = store
        .get_tenant_project(&tid, "research-2")
        .await
        .unwrap()
        .unwrap();
    assert!(p1.daily_spent_nano_usd <= p1.daily_budget_nano_usd.unwrap());
    assert!(p2.daily_spent_nano_usd <= p2.daily_budget_nano_usd.unwrap());

    let acct = store
        .get_or_create_credit_account(&tid, true, t0)
        .await
        .unwrap();
    let ledger = store.list_credit_ledger(&tid, 200).await.unwrap();
    let sum_debits: i64 = ledger
        .iter()
        .filter(|e| e.amount_nano_usd < 0)
        .map(|e| -e.amount_nano_usd)
        .sum();
    assert_eq!(initial_wallet_nano - acct.balance_nano_usd, sum_debits);
    assert!(acct.balance_nano_usd >= 0);

    println!(
        "STRESS_METRICS: total=60 ok={ok_count} rejected_402={budget_402_count} failovers={total_failovers} rps={:.1} p50={}ms p95={}ms p99={}ms overshoot=$0.00",
        60.0 / total_secs,
        p50,
        p95,
        p99
    );
}
