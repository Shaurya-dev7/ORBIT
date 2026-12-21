//! HTTP control-plane tests for `GET /v1/providers`, `POST /v1/providers`,
//! `GET /v1/providers/{provider_id}`, and `HealthResponse.configured_providers`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use orbit_api::{build_router, AppState, AuthConfig};
use orbit_core::{ProviderAuthScheme, ProviderProtocol, ProviderQuirks};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{
    HealthResponse, ListProvidersResponse, ProviderResponse, RegisterProviderRequest,
};
use orbit_state::{LocalArtifactStore, SqliteConfig, SqliteStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn providers_http_lists_24_presets_registers_custom_and_hides_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("providers.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));

    let vault = Arc::new(SecretVault::new());
    vault.register("anthropic", "sk-ant-secret-must-never-appear-in-http");
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
            GatewayConfig::default(),
            vault,
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );

    let sup_cfg = SupervisorConfig::new(
        PathBuf::from("orbit_mock_worker"),
        default_ipc_address(tmp.path(), Uuid::new_v4()),
    );
    let sup = Supervisor::new(
        Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        sup_cfg,
    );
    let sup_handle = sup.handle();
    let cancel = CancellationToken::new();
    let app = build_router(AppState {
        store: Arc::clone(&store) as Arc<dyn orbit_state::StateStore>,
        artifacts,
        supervisor: sup_handle,
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    // 1. GET /v1/providers returns all 24 built-in presets without secrets
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/providers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body_str = String::from_utf8_lossy(&body_bytes);
    assert!(!body_str.contains("sk-ant-secret-must-never-appear-in-http"));
    let list: ListProvidersResponse = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(list.providers.len(), 24);
    assert!(
        list.providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .unwrap()
            .configured
    );
    assert!(
        list.providers
            .iter()
            .find(|p| p.provider_id == "ollama")
            .unwrap()
            .configured
    );

    // 2. POST /v1/providers registers custom provider
    let custom_req = RegisterProviderRequest {
        provider_id: "corp-gateway".to_string(),
        display_name: "Corp Private Gateway".to_string(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:9123/v1".to_string(),
        auth_scheme: ProviderAuthScheme::None,
        default_headers: BTreeMap::new(),
        quirks: ProviderQuirks::default(),
        default_rpm: Some(120),
        default_tpm: Some(250_000),
        enabled: true,
    };
    let post_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&custom_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::CREATED);
    let created: ProviderResponse =
        serde_json::from_slice(&post_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(created.provider_id, "corp-gateway");
    assert!(created.configured);
    assert!(!created.builtin);

    // 3. GET /v1/health includes configured_providers
    let h_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(h_resp.status(), StatusCode::OK);
    let health: HealthResponse =
        serde_json::from_slice(&h_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let cfg_provs = health.configured_providers.expect("configured_providers");
    assert!(cfg_provs.contains(&"anthropic".to_string()));
    assert!(cfg_provs.contains(&"corp-gateway".to_string()));
    cancel.cancel();
}

#[tokio::test]
async fn providers_http_exposes_live_health_and_503_retry_after_header() {
    use axum::extract::State as AxumState;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::{Json, Router};
    use orbit_core::{
        AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
        ContentDigest, GrantId, IdempotencyKey, ModelCapability, ModelCostTier, ModelHealthStatus,
        ModelSpec, TaskId, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
    };
    use orbit_state::{StateStore, SubmitTaskParams};
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use time::{Duration as TimeDuration, OffsetDateTime};
    use tokio::net::TcpListener;

    let calls = Arc::new(AtomicUsize::new(0));
    async fn mock_handler(
        AxumState(calls): AxumState<Arc<AtomicUsize>>,
    ) -> (StatusCode, HeaderMap, Json<serde_json::Value>) {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        let mut h = HeaderMap::new();
        if n == 0 {
            return (
                StatusCode::OK,
                h,
                Json(serde_json::json!({
                    "id": "chatcmpl-1",
                    "object": "chat.completion",
                    "model": "health-model",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                })),
            );
        }
        h.insert("retry-after", "25".parse().unwrap());
        (
            StatusCode::TOO_MANY_REQUESTS,
            h,
            Json(serde_json::json!({"error": {"message": "rate limit"}})),
        )
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_app = Router::new()
        .route("/v1/chat/completions", post(mock_handler))
        .with_state(calls);
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(
            &tmp.path().join("prov_health.db"),
            SqliteConfig::default(),
        )
        .await
        .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap(),
    );
    let sup_cfg = SupervisorConfig::new(
        PathBuf::from("orbit_mock_worker"),
        default_ipc_address(tmp.path(), Uuid::new_v4()),
    );
    let sup = Supervisor::new(Arc::clone(&store) as Arc<dyn StateStore>, sup_cfg);
    let cancel = CancellationToken::new();
    let app = build_router(AppState {
        store: Arc::clone(&store) as Arc<dyn StateStore>,
        artifacts,
        supervisor: sup.handle(),
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let now = OffsetDateTime::now_utc();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("health-model", WildcardPolicy::Deny).unwrap(),
        expires_at: now + TimeDuration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".to_string(),
            name: "health-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "ok".to_string(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    let digest = ContentDigest::new(hex::encode(Sha256::digest(b"{}"))).unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("ph-{tid}")).unwrap(),
            request_digest: digest,
            input_json: serde_json::json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            required_tags: vec![],
            deadline_at: None,
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let running = store
        .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // Register custom provider + model
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&RegisterProviderRequest {
                        provider_id: "health-prov".to_string(),
                        display_name: "Health Mock".to_string(),
                        protocol: ProviderProtocol::OpenAiCompatible,
                        base_url: format!("http://{mock_addr}/v1"),
                        auth_scheme: ProviderAuthScheme::None,
                        default_headers: BTreeMap::new(),
                        quirks: ProviderQuirks::default(),
                        default_rpm: None,
                        default_tpm: None,
                        enabled: true,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    store
        .register_model(
            &ModelSpec {
                model_id: "health-model".to_string(),
                provider: "health-prov".to_string(),
                display_name: "Health Model".to_string(),
                capabilities: vec![ModelCapability::Coding],
                context_window_tokens: 32_000,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 10,
                output_nano_usd_per_token: 20,
                expected_latency_ms: 50,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: Some("health-model".to_string()),
            },
            now,
        )
        .await
        .unwrap();

    // 1. Mock 200 call -> GET /v1/providers and GET /v1/providers/{id} show closed + ewma > 0
    let chat_body = serde_json::json!({
        "model": "health-model",
        "messages": [{"role": "user", "content": "hi"}]
    });
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/llm/chat/completions")
                .header("content-type", "application/json")
                .header("x-orbit-task-id", tid.to_string())
                .header("x-orbit-attempt-epoch", running.attempt_epoch.to_string())
                .body(Body::from(serde_json::to_vec(&chat_body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/providers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_dto: ListProvidersResponse =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let p_list_item = list_dto
        .providers
        .iter()
        .find(|p| p.provider_id == "health-prov")
        .unwrap();
    let h_list = p_list_item.health.as_ref().expect("live health on list");
    assert_eq!(h_list.circuit_state, "closed");
    assert!(h_list.total_requests >= 1);
    assert!(h_list.ewma_latency_ms > 0.0);

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/providers/health-prov")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_dto: ProviderResponse =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(get_dto.health.as_ref().unwrap().circuit_state, "closed");

    // 2. Mock 429 Retry-After: 25 -> GET /v1/providers/health-prov reports open + cooldown + rate_limits >= 1
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/llm/chat/completions")
                .header("content-type", "application/json")
                .header("x-orbit-task-id", tid.to_string())
                .header("x-orbit-attempt-epoch", running.attempt_epoch.to_string())
                .body(Body::from(serde_json::to_vec(&chat_body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::TOO_MANY_REQUESTS);

    let get_open = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/providers/health-prov")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let open_dto: ProviderResponse =
        serde_json::from_slice(&get_open.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let open_h = open_dto.health.as_ref().unwrap();
    assert_eq!(open_h.circuit_state, "open");
    assert!(open_h.cooldown_remaining_secs > 0);
    assert!(open_h.total_rate_limits >= 1);

    // 3. Subsequent call while cooling down -> 503 with Retry-After header & PROVIDERS_COOLING_DOWN
    let r3 = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/llm/chat/completions")
                .header("content-type", "application/json")
                .header("x-orbit-task-id", tid.to_string())
                .header("x-orbit-attempt-epoch", running.attempt_epoch.to_string())
                .body(Body::from(serde_json::to_vec(&chat_body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::SERVICE_UNAVAILABLE);
    let retry_hdr = r3
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .expect("Retry-After header on 503");
    assert!(retry_hdr > 0);
    let err_json: serde_json::Value =
        serde_json::from_slice(&r3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(err_json["code"], "PROVIDERS_COOLING_DOWN");
    cancel.cancel();
}
