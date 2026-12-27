//! HTTP API E2E tests for Phase 3.3:
//! - `POST /v1/context/compact` + `GET /v1/artifacts/{digest}/slice` reversibility
//! - `POST /v1/tools/search` (zero unauthorized leakage)
//! - `POST /v1/tools/batch` (concurrent read-only + `MUTATING_TOOL_NOT_ALLOWED_IN_BATCH`)
//! - Strict cross-tenant `404` isolation on all 3 routes
//! - `X-Orbit-Compacted` & `X-Orbit-Compaction-Tokens-Saved` headers on `/v1/llm/chat/completions`
//! - `GET /v1/analytics/timeseries?range=24h` compaction & batch totals

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use orbit_api::auth::generate_orbit_api_key;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    CompactionConfig, ContentDigest, GrantId, IdempotencyKey, ModelCapability, ModelCostTier,
    ModelHealthStatus, ModelSpec, ProviderAuthScheme, ProviderProtocol, ProviderQuirks,
    ProviderSpec, Role, TaskId, TaskTransitionTrigger, TenantId, TenantRecord, TenantStatus,
    ToolId, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolSpec, ToolTrustLevel,
    WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayConfig, LlmGateway, PricingTable, RateLimitConfig,
    RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
};
use orbit_protocol::{
    AnalyticsTimeseriesResponse, CompactContextResponse, InvokeToolBatchResponse,
    SearchToolsResponse,
};
use orbit_state::{
    CreateApiKeyParams, LocalArtifactStore, SqliteConfig, SqliteStore, StateStore, SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

fn sha256_hex(bytes: &[u8]) -> ContentDigest {
    ContentDigest::new(hex::encode(Sha256::digest(bytes))).unwrap()
}

#[tokio::test]
async fn compaction_search_batch_headers_cross_tenant_and_analytics_e2e() {
    // 1. Local mock LLM + mock HTTP tools
    let mock_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "chatcmpl-api33",
                        "object": "chat.completion",
                        "model": "api-comp-model",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 90, "completion_tokens": 10, "total_tokens": 100}
                    })),
                )
            }),
        )
        .route(
            "/tool/read",
            post(|Json(body): Json<Value>| async move {
                (StatusCode::OK, Json(json!({ "echo": body["target"] })))
            }),
        )
        .route(
            "/tool/write",
            post(|| async { (StatusCode::OK, Json(json!({ "written": true }))) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("api33.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let now = OffsetDateTime::now_utc();

    // Register provider + model with small 1200-token context window
    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "api33_prov".to_string(),
                display_name: "API33 Mock".to_string(),
                protocol: ProviderProtocol::OpenAiCompatible,
                base_url: format!("http://{mock_addr}/v1"),
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                auth_scheme: ProviderAuthScheme::None,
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
    store
        .register_model(
            &ModelSpec {
                model_id: "api-comp-model".to_string(),
                provider: "api33_prov".to_string(),
                display_name: "API Comp Model".to_string(),
                capabilities: vec![ModelCapability::Coding],
                context_window_tokens: 1_200,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 10,
                output_nano_usd_per_token: 20,
                expected_latency_ms: 20,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: Some("api-comp-model".to_string()),
            },
            now,
        )
        .await
        .unwrap();

    // Register 2 ReadOnly tools + 1 Mutating tool + 1 Unauthorized tool
    let schema = json!({"type": "object", "properties": {"target": {"type": "string"}}});
    let mk_tool = |name: &str, desc: &str, path: &str, se: ToolSideEffectClass| ToolSpec {
        tool_id: ToolId::from_uuid(Uuid::new_v4()),
        name: name.to_string(),
        kind: ToolKind::Http,
        description: desc.to_string(),
        input_schema_json: serde_json::to_string(&schema).unwrap(),
        pinned_definition_digest: compute_tool_definition_digest(name, desc, &schema).unwrap(),
        trust_level: ToolTrustLevel::Trusted,
        side_effect_class: se,
        default_replay_policy: ToolReplayPolicy::Replay,
        endpoint_url: Some(format!("http://{mock_addr}{path}")),
        root_dir: None,
        quarantined: false,
        timeout_ms: 5_000,
        sandbox_policy: None,
        wasm_artifact_ref: None,
        created_at: now,
    };
    store
        .register_tool(&mk_tool(
            "read_repo_file",
            "Read repository file lines",
            "/tool/read",
            ToolSideEffectClass::ReadOnly,
        ))
        .await
        .unwrap();
    store
        .register_tool(&mk_tool(
            "read_repo_diff",
            "Read repository git diff",
            "/tool/read",
            ToolSideEffectClass::ReadOnly,
        ))
        .await
        .unwrap();
    store
        .register_tool(&mk_tool(
            "write_repo_file",
            "Mutate repository file",
            "/tool/write",
            ToolSideEffectClass::Mutating,
        ))
        .await
        .unwrap();
    store
        .register_tool(&ToolSpec {
            endpoint_url: Some("https://forbidden.internal.local/admin".to_string()),
            ..mk_tool(
                "secret_admin_tool",
                "Forbidden admin tool",
                "/tool/write",
                ToolSideEffectClass::Mutating,
            )
        })
        .await
        .unwrap();

    // Seed API keys for default tenant and foreign "globex" tenant
    let (default_key, d_pfx, d_hash) = generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "default-admin".to_string(),
            project_id: None,
            key_prefix: d_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: d_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    let globex_tid = TenantId::new("globex").unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: globex_tid.clone(),
            display_name: "Globex".to_string(),
            status: TenantStatus::Active,
            quota: Default::default(),
            created_at: now,
        })
        .await
        .unwrap();
    let (globex_key, g_pfx, g_hash) = generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: globex_tid,
            name: "globex-admin".to_string(),
            project_id: None,
            key_prefix: g_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: g_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    let comp_cfg = CompactionConfig {
        context_window_tokens: 1_200,
        stage1_trigger_ratio: 0.65,
        stage2_trigger_ratio: 0.80,
        preserve_recent_turns: 2,
        min_mask_bytes: 200,
        preview_chars: 40,
        ..CompactionConfig::default()
    };
    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            GatewayConfig {
                max_identical_calls: 20,
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap()
        .with_artifacts(Arc::clone(&artifacts) as Arc<dyn orbit_state::ArtifactStore>)
        .with_compaction_config(comp_cfg),
    );
    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            Arc::clone(&artifacts) as Arc<dyn orbit_state::ArtifactStore>,
            Arc::new(SecretVault::new()),
            ToolGatewayConfig::default(),
        )
        .unwrap(),
    );

    let sup = Supervisor::new(
        Arc::clone(&store) as Arc<dyn StateStore>,
        SupervisorConfig::new(
            PathBuf::from("orbit_mock_worker"),
            default_ipc_address(tmp.path(), Uuid::new_v4()),
        ),
    );
    let app = build_router(AppState {
        store: Arc::clone(&store) as Arc<dyn StateStore>,
        artifacts: Arc::clone(&artifacts) as Arc<dyn orbit_state::ArtifactStore>,
        supervisor: sup.handle(),
        gateway: Some(gateway),
        tool_gateway: Some(tool_gateway),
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
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    // Create task in default tenant
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let mut caps = CapabilitySet::new();
    for cap in [
        Capability::llm("api-comp-model", WildcardPolicy::Deny).unwrap(),
        Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
    ] {
        caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: cap,
            expires_at: now + TimeDuration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".to_string(),
            name: "api33-agent".to_string(),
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
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("api33-{tid}")).unwrap(),
            request_digest: sha256_hex(b"{}"),
            input_json: json!({}),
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

    // 2. POST /v1/context/compact + GET /v1/artifacts/{digest}/slice reversibility
    let bulky = "TRACE_ROW_".repeat(340);
    let compact_payload = json!({
        "task_id": tid.to_string(),
        "attempt_epoch": running.attempt_epoch.as_u64(),
        "context_window_tokens": 1200,
        "preserve_recent_turns": 2,
        "messages": [
            {"role": "system", "content": "System"},
            {"role": "tool", "tool_call_id": "c1", "content": bulky},
            {"role": "user", "content": "Next"},
            {"role": "assistant", "content": "Ok"}
        ]
    });
    let comp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/context/compact")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&compact_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comp_resp.status(), StatusCode::OK);
    let comp_dto: CompactContextResponse =
        serde_json::from_slice(&comp_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(comp_dto.stage, "stage1_observation_masking");
    assert!(comp_dto.tokens_saved > 0);
    let digest = &comp_dto.offloads[0].digest;

    let slice_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/v1/artifacts/{digest}/slice?offset=0&limit=65536"))
                .header("authorization", format!("Bearer {default_key}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(slice_resp.status(), StatusCode::OK);
    let slice_json: Value =
        serde_json::from_slice(&slice_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(slice_json["content"], bulky);

    // 3. POST /v1/tools/search -> zero unauthorized leakage
    let search_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/tools/search")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "task_id": tid.to_string(),
                        "attempt_epoch": running.attempt_epoch.as_u64(),
                        "query": "read_repo_diff",
                        "max_results": 5
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(search_resp.status(), StatusCode::OK);
    let search_dto: SearchToolsResponse =
        serde_json::from_slice(&search_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(search_dto.total_authorized, 3);
    assert_eq!(search_dto.matches[0].name, "read_repo_diff");

    let leak_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/tools/search")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "task_id": tid.to_string(),
                        "attempt_epoch": running.attempt_epoch.as_u64(),
                        "query": "secret_admin_tool"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let leak_dto: SearchToolsResponse =
        serde_json::from_slice(&leak_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(leak_dto.matches.is_empty());

    // 4. POST /v1/tools/batch -> ReadOnly succeeds, Mutating fails closed
    let batch_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/tools/batch")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "task_id": tid.to_string(),
                        "attempt_epoch": running.attempt_epoch.as_u64(),
                        "max_concurrency": 2,
                        "calls": [
                            {"tool_name": "read_repo_file", "step_key": "b0", "arguments": {"target": "a.rs"}},
                            {"tool_name": "read_repo_diff", "step_key": "b1", "arguments": {"target": "b.rs"}}
                        ]
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch_ok.status(), StatusCode::OK);
    let batch_dto: InvokeToolBatchResponse =
        serde_json::from_slice(&batch_ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(batch_dto.succeeded, 2);

    let batch_mut = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/tools/batch")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "task_id": tid.to_string(),
                        "attempt_epoch": running.attempt_epoch.as_u64(),
                        "calls": [
                            {"tool_name": "write_repo_file", "step_key": "bm0", "arguments": {"target": "x"}}
                        ]
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch_mut.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let mut_err: Value =
        serde_json::from_slice(&batch_mut.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(mut_err["code"], "MUTATING_TOOL_NOT_ALLOWED_IN_BATCH");

    // 5. Strict cross-tenant 404 isolation on all 3 new routes
    for (uri, payload) in [
        ("/v1/context/compact", compact_payload.clone()),
        (
            "/v1/tools/search",
            json!({"task_id": tid.to_string(), "attempt_epoch": running.attempt_epoch.as_u64(), "query": "read"}),
        ),
        (
            "/v1/tools/batch",
            json!({"task_id": tid.to_string(), "attempt_epoch": running.attempt_epoch.as_u64(), "calls": []}),
        ),
    ] {
        let x_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("authorization", format!("Bearer {globex_key}"))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            x_resp.status(),
            StatusCode::NOT_FOUND,
            "cross-tenant {uri} must 404"
        );
    }

    // 6. X-Orbit-Compacted & X-Orbit-Compaction-Tokens-Saved headers on /v1/llm/chat/completions
    let llm_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/llm/chat/completions")
                .header("authorization", format!("Bearer {default_key}"))
                .header("content-type", "application/json")
                .header("x-orbit-task-id", tid.to_string())
                .header("x-orbit-attempt-epoch", running.attempt_epoch.to_string())
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "model": "api-comp-model",
                        "messages": [
                            {"role": "system", "content": "System"},
                            {"role": "tool", "tool_call_id": "c1", "content": bulky},
                            {"role": "user", "content": "Next"},
                            {"role": "assistant", "content": "Ok"}
                        ]
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(llm_resp.status(), StatusCode::OK);
    assert_eq!(
        llm_resp
            .headers()
            .get("x-orbit-compacted")
            .and_then(|v| v.to_str().ok()),
        Some("stage1_observation_masking")
    );
    let saved_hdr = llm_resp
        .headers()
        .get("x-orbit-compaction-tokens-saved")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    assert!(saved_hdr > 0);

    // 7. GET /v1/analytics/timeseries?range=24h reflects compaction & batch totals
    let an_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/v1/analytics/timeseries?range=24h")
                .header("authorization", format!("Bearer {default_key}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(an_resp.status(), StatusCode::OK);
    let an_dto: AnalyticsTimeseriesResponse =
        serde_json::from_slice(&an_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(an_dto.totals.compactions_triggered >= 2);
    assert!(an_dto.totals.compaction_tokens_saved > 0);
    assert_eq!(an_dto.totals.tool_batches_executed, 1);
    assert_eq!(an_dto.totals.tool_batch_items_executed, 2);
}
