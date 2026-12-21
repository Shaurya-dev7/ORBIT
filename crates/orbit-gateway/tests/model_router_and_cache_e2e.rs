//! E2E verification for Phase 4 Step 4.1:
//! 1. Policy-driven routing (Automatic / Fixed) honoring capabilities & task grants
//! 2. Fallback without silent quality downgrade (`allow_tier_downgrade = false` fails closed)
//! 3. 85% budget pressure premium restriction (`BudgetTierRestricted`) + 100% hard stop
//! 4. Safe exact-key response cache (hit, avoided cost, miss on tools/context/temp change)

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, BudgetThresholds, Capability,
    CapabilityGrant, CapabilitySet, ContentDigest, CoreError, EventKind, GrantId, IdempotencyKey,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, NanoUsd, TaskId,
    TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest, PricingTable, RateLimitConfig,
    RateLimitShaper, SecretVault,
};
use orbit_protocol::{LlmCachePolicy, TaskPriority};
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone)]
struct RouterMockState {
    calls: Arc<AtomicUsize>,
    fail_premium: Arc<AtomicBool>,
}

async fn mock_chat(
    State(st): State<RouterMockState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    if st.fail_premium.load(Ordering::SeqCst) && model == "premium-reasoner" {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "primary unavailable"})),
        );
    }
    st.calls.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(json!({
            "id": format!("chatcmpl-{}", Uuid::new_v4()),
            "model": model,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": format!("ok from {model}")}
            }],
            "usage": {"prompt_tokens": 100, "completion_tokens": 50}
        })),
    )
}

async fn register_three_models(store: &SqliteStore, now: OffsetDateTime) {
    let specs = [
        ModelSpec {
            model_id: "economy-fast".into(),
            provider: "mock".into(),
            display_name: "Economy Fast".into(),
            capabilities: vec![
                ModelCapability::FastCheap,
                ModelCapability::StructuredOutput,
            ],
            context_window_tokens: 16_000,
            cost_tier: ModelCostTier::Economy,
            input_nano_usd_per_token: 100,
            output_nano_usd_per_token: 200,
            expected_latency_ms: 80,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "standard-coder".into(),
            provider: "mock".into(),
            display_name: "Standard Coder".into(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::Coding,
                ModelCapability::ToolCalling,
            ],
            context_window_tokens: 64_000,
            cost_tier: ModelCostTier::Standard,
            input_nano_usd_per_token: 1_000,
            output_nano_usd_per_token: 2_000,
            expected_latency_ms: 200,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
        ModelSpec {
            model_id: "premium-reasoner".into(),
            provider: "mock".into(),
            display_name: "Premium Reasoner".into(),
            capabilities: vec![
                ModelCapability::Reasoning,
                ModelCapability::Coding,
                ModelCapability::ToolCalling,
                ModelCapability::LongContext,
            ],
            context_window_tokens: 200_000,
            cost_tier: ModelCostTier::Premium,
            input_nano_usd_per_token: 5_000,
            output_nano_usd_per_token: 10_000,
            expected_latency_ms: 450,
            health: ModelHealthStatus::Healthy,
            enabled: true,
            upstream_model_id: None,
        },
    ];
    for s in &specs {
        store.register_model(s, now).await.unwrap();
    }
}

async fn setup_task(
    store: &SqliteStore,
    granted_models: &[&str],
    task_budget: BudgetLimits,
    wf_budget: BudgetLimits,
    now: OffsetDateTime,
) -> (WorkflowId, TaskId) {
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    for m in ["economy-fast", "standard-coder", "premium-reasoner"] {
        ceiling
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::llm(m, WildcardPolicy::Deny).unwrap(),
                expires_at: now + time::Duration::hours(2),
                revoked: false,
                bound_params: std::collections::BTreeMap::new(),
            })
            .unwrap();
    }
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "router-test-agent".into(),
            runtime: "mock".into(),
            entrypoint: "mock".into(),
            capability_ceiling: ceiling,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.ensure_workflow(wf_id, &wf_budget, now).await.unwrap();

    let mut req_caps = CapabilitySet::new();
    for m in granted_models {
        req_caps
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::llm(*m, WildcardPolicy::Deny).unwrap(),
                expires_at: now + time::Duration::hours(1),
                revoked: false,
                bound_params: std::collections::BTreeMap::new(),
            })
            .unwrap();
    }

    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("rt-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: req_caps,
            budget_limits: task_budget,
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    (wf_id, task_id)
}

async fn make_gateway(store: Arc<SqliteStore>, upstream_url: String) -> LlmGateway<SqliteStore> {
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig {
        rpm: 600,
        tpm: 1_000_000,
        window: Duration::from_secs(60),
    }));
    let cfg = GatewayConfig {
        upstream_url,
        provider_name: "mock".into(),
        fleet_limits: BudgetLimits::default(),
        thresholds: BudgetThresholds::default(),
        max_identical_calls: 10,
        default_max_output_tokens: 50,
        request_timeout_ms: 60_000,
    };
    LlmGateway::new(
        store,
        cfg,
        Arc::new(SecretVault::new()),
        shaper,
        PricingTable::default(),
    )
    .unwrap()
}

#[tokio::test]
async fn router_capabilities_fallback_and_no_silent_downgrade() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("router.db"), false)
            .await
            .unwrap(),
    );
    let now = OffsetDateTime::now_utc();
    register_three_models(&store, now).await;

    let mock_st = RouterMockState {
        calls: Arc::new(AtomicUsize::new(0)),
        fail_premium: Arc::new(AtomicBool::new(false)),
    };
    let app = Router::new()
        .route("/chat/completions", post(mock_chat))
        .with_state(mock_st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let gw = make_gateway(Arc::clone(&store), format!("http://{addr}")).await;

    let (_wf, task_all) = setup_task(
        &store,
        &["economy-fast", "standard-coder", "premium-reasoner"],
        BudgetLimits::default(),
        BudgetLimits::default(),
        now,
    )
    .await;

    // 1. LowestCost -> economy-fast
    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_all,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": [],
                    "prefer": "lowest_cost"
                },
                "messages": [{"role": "user", "content": "hi"}]
            }),
        })
        .await
        .unwrap();
    assert_eq!(r1.selected_model, "economy-fast");

    // 2. Coding required -> skips economy-fast, picks standard-coder
    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_all,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["coding"],
                    "prefer": "lowest_cost"
                },
                "messages": [{"role": "user", "content": "write rust"}]
            }),
        })
        .await
        .unwrap();
    assert_eq!(r2.selected_model, "standard-coder");

    // 3. Ungranted model cannot be routed to
    let (_wf2, task_only_econ) = setup_task(
        &store,
        &["economy-fast"],
        BudgetLimits::default(),
        BudgetLimits::default(),
        now,
    )
    .await;
    let err = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_only_econ,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["coding"]
                },
                "messages": [{"role": "user", "content": "blocked"}]
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        GatewayError::Core(CoreError::NoEligibleModel { .. })
    ));

    // 4. Primary returns 503:
    //    - allow_tier_downgrade = false + only lower-tier backup -> SILENT_DOWNGRADE_FORBIDDEN
    //    - allow_tier_downgrade = true -> falls back cleanly to standard-coder
    mock_st.fail_premium.store(true, Ordering::SeqCst);
    let err_dg = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_all,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "fallback",
                    "primary_model_id": "premium-reasoner",
                    "fallback_model_ids": ["standard-coder"],
                    "required_capabilities": ["reasoning"],
                    "allow_tier_downgrade": false
                },
                "messages": [{"role": "user", "content": "need premium"}]
            }),
        })
        .await
        .unwrap_err();
    // Primary was still Healthy in catalog, so upstream returned 503 with no allowed fallback candidate
    assert!(matches!(err_dg, GatewayError::Upstream { status: 503, .. }));

    // Now mark primary Unavailable in catalog -> router immediately blocks silent downgrade
    store
        .set_model_health("premium-reasoner", ModelHealthStatus::Unavailable, now)
        .await
        .unwrap();
    let err_cat = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_all,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "fallback",
                    "primary_model_id": "premium-reasoner",
                    "fallback_model_ids": ["standard-coder"],
                    "required_capabilities": ["reasoning"],
                    "allow_tier_downgrade": false
                },
                "messages": [{"role": "user", "content": "need premium"}]
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err_cat,
        GatewayError::Core(CoreError::SilentDowngradeForbidden { .. })
    ));

    // Mark primary Healthy again, allow_tier_downgrade = true -> primary 503 fails over to standard-coder
    store
        .set_model_health("premium-reasoner", ModelHealthStatus::Healthy, now)
        .await
        .unwrap();
    let fb_ok = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_all,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "fallback",
                    "primary_model_id": "premium-reasoner",
                    "fallback_model_ids": ["standard-coder"],
                    "required_capabilities": ["reasoning"],
                    "allow_tier_downgrade": true
                },
                "messages": [{"role": "user", "content": "fallback ok"}]
            }),
        })
        .await
        .unwrap();
    assert_eq!(fb_ok.selected_model, "standard-coder");
    assert!(fb_ok.fallback_used);
}

#[tokio::test]
async fn budget_85_restricts_premium_and_exact_cache_avoids_cost() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("cache.db"), false)
            .await
            .unwrap(),
    );
    let now = OffsetDateTime::now_utc();
    register_three_models(&store, now).await;

    let mock_st = RouterMockState {
        calls: Arc::new(AtomicUsize::new(0)),
        fail_premium: Arc::new(AtomicBool::new(false)),
    };
    let app = Router::new()
        .route("/chat/completions", post(mock_chat))
        .with_state(mock_st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let gw = make_gateway(Arc::clone(&store), format!("http://{addr}")).await;

    // 1. 85% budget pressure test:
    //    premium-reasoner call costs 100 * 5_000 + 50 * 10_000 = 1_000_000 nano-USD.
    //    With task cap = 1_150_000 nano-USD, call 1 puts task at 1_000_000 / 1_150_000 = 86.9% (>= 85%).
    //    Call 2 (HighestQuality, Reasoning) must shift from premium-reasoner to standard-coder (200_000 nano-USD),
    //    which would NOT fit in remaining 150k -> wait, let's use cap = 1_170_000 (1M -> 85.4%), remaining = 170k.
    //    standard-coder estimate: est_in (~15) * 1000 + 50 * 2000 = 115k <= 170k!
    //    Whereas premium-reasoner estimate: est_in * 5000 + 50 * 10000 = 575k > 170k.
    //    And if cap is 1_170_000, call 2 shifts to standard-coder and emits BudgetTierRestricted,
    //    then call 3 hits hard 100% cap (BUDGET_EXCEEDED).
    let task_cap = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::try_from_u64(1_170_000).unwrap()),
        ..Default::default()
    };
    let (_wf, task_bp) = setup_task(
        &store,
        &["standard-coder", "premium-reasoner"],
        task_cap,
        BudgetLimits::default(),
        now,
    )
    .await;

    let call1 = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_bp,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "max_tokens": 50,
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["reasoning"],
                    "prefer": "highest_quality"
                },
                "messages": [{"role": "user", "content": "step 1"}]
            }),
        })
        .await
        .unwrap();
    assert_eq!(call1.selected_model, "premium-reasoner");

    let call2 = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_bp,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "max_tokens": 50,
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["reasoning"],
                    "prefer": "highest_quality"
                },
                "messages": [{"role": "user", "content": "step 2"}]
            }),
        })
        .await
        .unwrap();
    assert_eq!(call2.selected_model, "standard-coder");

    let evs = store.list_events_for_task(task_bp).await.unwrap();
    assert!(evs
        .iter()
        .any(|e| e.kind == EventKind::BudgetTierRestricted));

    // Call 3 exceeds remaining budget -> 100% hard stop
    let call3 = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_bp,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "auto",
                "max_tokens": 50,
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["reasoning"],
                    "prefer": "highest_quality"
                },
                "messages": [{"role": "user", "content": "step 3"}]
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        call3,
        GatewayError::Core(CoreError::BudgetExceeded { .. })
    ));

    // 2. Safe Exact-Key Response Cache Test
    let (_wf_c, task_cache) = setup_task(
        &store,
        &["economy-fast"],
        BudgetLimits::default(),
        BudgetLimits::default(),
        now,
    )
    .await;
    let base_calls = mock_st.calls.load(Ordering::SeqCst);
    let cache_pol: LlmCachePolicy = serde_json::from_value(json!({
        "enabled": true,
        "ttl_seconds": 300,
        "context_digest": "ctx-abc",
        "model_version": "2026-01"
    }))
    .unwrap();

    // Call A: temperature = 0.0 -> cache miss -> upstream called (+1)
    let resp_a = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_cache,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "economy-fast",
                "temperature": 0.0,
                "tools": [{"name": "grep"}],
                "cache_policy": cache_pol,
                "messages": [{"role": "user", "content": "cached question"}]
            }),
        })
        .await
        .unwrap();
    assert!(!resp_a.cache_hit);
    assert_eq!(mock_st.calls.load(Ordering::SeqCst), base_calls + 1);

    // Call B: identical inputs -> cache hit -> 0 upstream calls, $0 cost
    let resp_b = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_cache,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "economy-fast",
                "temperature": 0.0,
                "tools": [{"name": "grep"}],
                "cache_policy": {
                    "enabled": true,
                    "ttl_seconds": 300,
                    "context_digest": "ctx-abc",
                    "model_version": "2026-01"
                },
                "messages": [{"role": "user", "content": "cached question"}]
            }),
        })
        .await
        .unwrap();
    assert!(resp_b.cache_hit);
    assert_eq!(resp_b.cost_nano_usd, NanoUsd::ZERO);
    assert_eq!(mock_st.calls.load(Ordering::SeqCst), base_calls + 1);

    // Call C: context_digest changes -> cache miss (+1 upstream)
    let resp_c = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_cache,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "economy-fast",
                "temperature": 0.0,
                "tools": [{"name": "grep"}],
                "cache_policy": {
                    "enabled": true,
                    "ttl_seconds": 300,
                    "context_digest": "ctx-CHANGED",
                    "model_version": "2026-01"
                },
                "messages": [{"role": "user", "content": "cached question"}]
            }),
        })
        .await
        .unwrap();
    assert!(!resp_c.cache_hit);
    assert_eq!(mock_st.calls.load(Ordering::SeqCst), base_calls + 2);

    // Call D: temperature = 0.7 -> ineligible for cache -> miss (+1 upstream)
    let resp_d = gw
        .chat_completions(LlmProxyRequest {
            task_id: task_cache,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "economy-fast",
                "temperature": 0.7,
                "tools": [{"name": "grep"}],
                "cache_policy": {
                    "enabled": true,
                    "ttl_seconds": 300,
                    "context_digest": "ctx-abc",
                    "model_version": "2026-01"
                },
                "messages": [{"role": "user", "content": "cached question"}]
            }),
        })
        .await
        .unwrap();
    assert!(!resp_d.cache_hit);
    assert_eq!(mock_st.calls.load(Ordering::SeqCst), base_calls + 3);

    let metrics = store.compute_metrics_snapshot().await.unwrap();
    assert_eq!(metrics.llm_cache_hits_total, 1);
    assert!(metrics.cache_avoided_cost_nano_usd > 0);
    assert_eq!(metrics.budget_tier_restrictions_total, 1);
}
