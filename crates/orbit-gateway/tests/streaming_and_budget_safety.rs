use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{
    extract::State as AxumState, http::StatusCode, response::IntoResponse, routing::post, Json,
    Router,
};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, GrantId, IdempotencyKey, ModelCapability, ModelCostTier,
    ModelHealthStatus, ModelSpec, NanoUsd, TaskId, TaskPriority, TaskTransitionTrigger, TenantId,
    WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, LlmProxyRequest, PricingTable, RateLimitConfig, RateLimitShaper,
    SecretVault,
};
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn setup_gateway_env(
    upstream_url: String,
) -> (
    tempfile::TempDir,
    Arc<SqliteStore>,
    Arc<LlmGateway<SqliteStore>>,
    TaskId,
) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gw_safety.db");
    let store = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let t0 = OffsetDateTime::now_utc();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::Llm { model: "*".into() },
        expires_at: t0 + Duration::days(30),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "gw-test-agent".into(),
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

    let wf_limits = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::new(1_000_000_000).unwrap()),
        ..Default::default()
    };
    store.ensure_workflow(wf_id, &wf_limits, t0).await.unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("ik-{}", Uuid::new_v4())).unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
            budget_limits: wf_limits,
            deadline_at: None,
            required_tags: vec![],
            now: t0,
        })
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, t0)
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, t0)
        .await
        .unwrap();

    let cfg = GatewayConfig {
        upstream_url,
        ..Default::default()
    };

    let vault = Arc::new(SecretVault::new());
    vault.register("openai", "sk-secret-vault-leak-test-999999");

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            cfg,
            vault,
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap(),
    );
    (dir, store, gw, task_id)
}

#[tokio::test]
async fn budget_reservation_guard_releases_on_early_post_reserve_error() {
    let (_dir, store, gw, task_id) = setup_gateway_env("http://127.0.0.1:9/v1".to_string()).await;

    // Without any BYOK or vault key for a non-default tenant, apply_provider_auth fails
    // AFTER b.reserve(...) via early `?` in both non-streaming and streaming paths!
    let tid = TenantId::new("tenant_missing_byok").unwrap();
    let t0 = OffsetDateTime::now_utc();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let task2 = TaskId::from_uuid(Uuid::new_v4());
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::Llm { model: "*".into() },
        expires_at: t0 + Duration::days(30),
        revoked: false,
        bound_params: Default::default(),
    })
    .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "gw-test-agent-2".into(),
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
    let wf_limits = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::new(1_000_000_000).unwrap()),
        ..Default::default()
    };
    store.ensure_workflow(wf_id, &wf_limits, t0).await.unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id: task2,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("ik-{}", Uuid::new_v4())).unwrap(),
            request_digest: ContentDigest::new("1".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
            budget_limits: wf_limits,
            deadline_at: None,
            required_tags: vec![],
            now: t0,
        })
        .await
        .unwrap();
    store.set_task_tenant(task2, &tid).await.unwrap();
    store
        .transition_task(task2, TaskTransitionTrigger::Admitted, None, t0)
        .await
        .unwrap();
    store
        .transition_task(task2, TaskTransitionTrigger::Dispatched, None, t0)
        .await
        .unwrap();

    // Also verify non-streaming early upstream error / missing key leaves 0 reservations
    let err = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "hello" }]
            }),
        })
        .await
        .unwrap_err();
    assert!(!err.to_string().is_empty());

    let b = gw.budget().lock().await;
    assert_eq!(b.active_reservations_count(), 0);
}

#[tokio::test]
async fn streaming_redacts_secrets_scrubs_reasoning_and_tool_calls_and_flushes_before_finish() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let sse_body = concat!(
                "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"leak sk-secret-vault-leak-test-999999 and email a@b.com\",\"reasoning_content\":\"call c@d.org\",\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"email\\\":\\\"e@f.io\\\"}\"}}]}}]}\n\n",
                "data: {\"id\":\"2\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                sse_body,
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (_dir, store, gw, task_id) = setup_gateway_env(format!("http://{addr}/v1")).await;
    let tid = TenantId::new("default").unwrap();
    let mut pol = store
        .get_tenant_guardrails(&tid)
        .await
        .unwrap()
        .unwrap_or_else(|| {
            orbit_core::TenantGuardrailPolicy::default_for(tid.clone(), OffsetDateTime::now_utc())
        });
    pol.pii_mode = Some("mask".to_string());
    pol.pii_preset = Some("global".to_string());
    store.upsert_tenant_guardrails(&pol).await.unwrap();

    let stream_res = gw
        .chat_completions_stream(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        })
        .await
        .unwrap();

    let mut rx = stream_res.rx;
    let mut frames = Vec::new();
    while let Some(item) = rx.recv().await {
        let bytes = item.unwrap();
        frames.push(String::from_utf8_lossy(&bytes).to_string());
    }
    let joined = frames.join("");
    assert!(
        !joined.contains("sk-secret-vault-leak-test-999999"),
        "raw secret leaked into stream: {joined}"
    );
    assert!(
        !joined.contains("a@b.com") && !joined.contains("c@d.org") && !joined.contains("e@f.io"),
        "PII leaked in content/reasoning/tool_calls: {joined}"
    );
    let finish_pos = joined.find("\"finish_reason\":\"stop\"").unwrap();
    let flushed_pos = joined.find("leak ").unwrap();
    assert!(
        flushed_pos < finish_pos,
        "trailing content must flush before finish_reason:stop"
    );
}

#[tokio::test]
async fn streaming_400_client_fault_does_not_failover_and_uses_db_model_provider() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(
            move |AxumState(cnt): AxumState<Arc<AtomicUsize>>, Json(_b): Json<Value>| {
                let c = Arc::clone(&cnt);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": { "message": "bad schema" } })),
                    )
                        .into_response()
                }
            },
        )
        .with_state(calls_c),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (_dir, store, gw, task_id) = setup_gateway_env(format!("http://{addr}/v1")).await;
    store
        .register_model(
            &ModelSpec {
                model_id: "custom-fast-1".to_string(),
                provider: "openai".to_string(),
                display_name: "Custom Fast 1".to_string(),
                capabilities: vec![ModelCapability::FastCheap],
                context_window_tokens: 32_768,
                cost_tier: ModelCostTier::Economy,
                input_nano_usd_per_token: 100,
                output_nano_usd_per_token: 200,
                expected_latency_ms: 150,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    let res = gw
        .chat_completions_stream(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "custom-fast-1",
                "stream": true,
                "messages": [{ "role": "user", "content": "bad" }]
            }),
        })
        .await;
    let err = match res {
        Ok(_) => panic!("expected 400 error"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("400"));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "400 must abort immediately without failover"
    );
    let b = gw.budget().lock().await;
    assert_eq!(b.active_reservations_count(), 0);
}
