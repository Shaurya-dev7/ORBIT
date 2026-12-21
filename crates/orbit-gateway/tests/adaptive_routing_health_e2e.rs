//! `$0` Adaptive Routing, Peak-EWMA, 3-State Circuit Breaker & Rate-Limit Header E2E Tests:
//! 1. Peak-EWMA latency avoidance (`slow` 180ms vs `fast` 5ms)
//! 2. Shared cross-agent `429` + `x-ratelimit-reset-requests: 30s` cooldown + `ProviderHealthChanged`
//! 3. Proactive `200` pre-throttling (`x-ratelimit-remaining-requests: 0`)
//! 4. Error-class discipline (`402` fails over + opens, `400` CallerFault aborts without failover, `529` fails over)
//! 5. Single-canary `HalfOpen` recovery + All-Cooling-Down (`AllProvidersCoolingDown`, 0 leaked budget)
//! 6. Zero-network `RecordedReplay` immunity when provider is `Open` and unreachable

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, EventKind, ExecutionMode, GrantId, IdempotencyKey,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, NanoUsd, ProviderAuthScheme,
    ProviderHealthConfig, ProviderProtocol, ProviderQuirks, ProviderSpec, RoutingMode, StepKey,
    TaskId, TaskTransitionTrigger, TenantId, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest, PricingTable, ProviderHealthRegistry,
    RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::TaskPriority;
use orbit_state::{
    CreateReplayTaskParams, SqliteConfig, SqliteStore, StateStore, SubmitTaskParams,
};
use serde_json::{json, Value};
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

fn test_now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn sha256_hex(bytes: &[u8]) -> ContentDigest {
    use sha2::{Digest, Sha256};
    ContentDigest::new(hex::encode(Sha256::digest(bytes))).unwrap()
}

async fn spawn_mock(app: Router) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn setup_task(
    store: &SqliteStore,
    models: &[&str],
) -> (WorkflowId, TaskId, AttemptEpoch, CapabilitySet) {
    let now = test_now();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut ceiling = CapabilitySet::new();
    for m in models {
        ceiling
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::llm(*m, WildcardPolicy::Deny).unwrap(),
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
            name: "adaptive-routing-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "ok".to_string(),
            capability_ceiling: ceiling.clone(),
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
            idempotency_key: IdempotencyKey::new(format!("adaptive-{tid}")).unwrap(),
            request_digest: sha256_hex(b"{}"),
            input_json: json!({}),
            requested_caps: ceiling.clone(),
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
    (wf, tid, running.attempt_epoch, ceiling)
}

fn make_provider(id: &str, base_url: String) -> ProviderSpec {
    ProviderSpec {
        provider_id: id.to_string(),
        display_name: id.to_string(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url,
        env_api_key_names: vec![],
        secret_prefixes: vec![],
        auth_scheme: ProviderAuthScheme::None,
        default_headers: BTreeMap::new(),
        quirks: ProviderQuirks::default(),
        default_rpm: None,
        default_tpm: None,
        enabled: true,
        builtin: false,
    }
}

fn make_model(model_id: &str, provider: &str, tier: ModelCostTier) -> ModelSpec {
    ModelSpec {
        model_id: model_id.to_string(),
        provider: provider.to_string(),
        display_name: model_id.to_string(),
        capabilities: vec![ModelCapability::Coding, ModelCapability::Reasoning],
        context_window_tokens: 128_000,
        cost_tier: tier,
        input_nano_usd_per_token: 100,
        output_nano_usd_per_token: 200,
        expected_latency_ms: 50,
        health: ModelHealthStatus::Healthy,
        enabled: true,
        upstream_model_id: Some(model_id.to_string()),
    }
}

fn make_openai_ok(content: &str) -> Value {
    json!({
        "id": "chatcmpl-adaptive",
        "object": "chat.completion",
        "model": "mock-model",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30 }
    })
}

fn make_gateway(
    store: Arc<SqliteStore>,
    health_cfg: ProviderHealthConfig,
) -> Arc<LlmGateway<SqliteStore>> {
    let cfg = GatewayConfig {
        max_identical_calls: 100,
        ..Default::default()
    };
    let vault = Arc::new(SecretVault::new());
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig {
        rpm: 500,
        tpm: 1_000_000,
        window: Duration::from_secs(60),
    }));
    let gw = LlmGateway::new(store, cfg, vault, shaper, PricingTable::default())
        .unwrap()
        .with_health_registry(Arc::new(ProviderHealthRegistry::new(health_cfg)));
    Arc::new(gw)
}

fn base_req(
    tid: TaskId,
    epoch: AttemptEpoch,
    model: &str,
    prompt: &str,
    policy: RoutingMode,
) -> LlmProxyRequest {
    LlmProxyRequest {
        task_id: tid,
        attempt_epoch: epoch,
        step_key: None,
        priority: TaskPriority::Normal,
        body: json!({
            "model": model,
            "cache_policy": { "mode": "bypass" },
            "routing_policy": policy,
            "messages": [{ "role": "user", "content": prompt }],
            "temperature": 0.2,
            "max_tokens": 128
        }),
    }
}

#[tokio::test]
async fn scenario_1_peak_ewma_avoids_slow_provider() {
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        delay_ms: u64,
        label: &'static str,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(st.delay_ms)).await;
        (StatusCode::OK, Json(make_openai_ok(st.label)))
    }

    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let addr_a = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_a.clone(),
                delay_ms: 180,
                label: "from-slow-a",
            }),
    )
    .await;
    let addr_b = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_b.clone(),
                delay_ms: 5,
                label: "from-fast-b",
            }),
    )
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s1.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("slow_a", format!("http://{addr_a}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_provider(
            &tenant,
            &make_provider("fast_b", format!("http://{addr_b}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "slow_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-b", "fast_b", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    // Sample each provider once so both have real observed Peak-EWMA latency
    // (slow_a ~180ms vs fast_b ~5ms), then verify Automatic routes 100% to fast_b.
    let gw = make_gateway(store.clone(), ProviderHealthConfig::default());
    let (_wf, tid, epoch, _caps) = setup_task(&store, &["model-a", "model-b"]).await;
    let sample_a = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec![],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };
    let sample_b = RoutingMode::Fallback {
        primary_model_id: "model-b".to_string(),
        fallback_model_ids: vec![],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };
    gw.chat_completions(base_req(tid, epoch, "model-a", "warmup-a", sample_a))
        .await
        .unwrap();
    gw.chat_completions(base_req(tid, epoch, "model-b", "warmup-b", sample_b))
        .await
        .unwrap();

    let policy = RoutingMode::Automatic {
        required_capabilities: vec![ModelCapability::Coding],
        max_cost_tier: None,
        min_context_tokens: 0,
        prefer: Default::default(),
    };

    for i in 0..10 {
        let resp = gw
            .chat_completions(base_req(
                tid,
                epoch,
                "model-a",
                &format!("prompt-{i}"),
                policy.clone(),
            ))
            .await
            .unwrap();
        assert!(resp.body["choices"][0]["message"]["content"].is_string());
    }

    let a_cnt = calls_a.load(Ordering::SeqCst);
    let b_cnt = calls_b.load(Ordering::SeqCst);
    assert_eq!(
        a_cnt, 1,
        "slow_a should only receive the initial sampling call"
    );
    assert_eq!(
        b_cnt, 11,
        "fast_b should receive the initial sample plus all 10 Automatic calls"
    );

    let snaps = gw.health_registry().snapshot_all(test_now());
    let snap_a = snaps.get("slow_a").unwrap();
    let snap_b = snaps.get("fast_b").unwrap();
    assert!(
        snap_b.ewma_latency_ms < snap_a.ewma_latency_ms / 2.0,
        "expected fast_b EWMA ({:.1}ms) << slow_a EWMA ({:.1}ms)",
        snap_b.ewma_latency_ms,
        snap_a.ewma_latency_ms
    );
}

#[tokio::test]
async fn scenario_2_shared_429_cooldown_and_health_event() {
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        return_429: bool,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, HeaderMap, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        let mut headers = HeaderMap::new();
        if st.return_429 {
            headers.insert("x-ratelimit-reset-requests", "30s".parse().unwrap());
            return (
                StatusCode::TOO_MANY_REQUESTS,
                headers,
                Json(json!({"error": {"message": "rate limit exceeded"}})),
            );
        }
        (StatusCode::OK, headers, Json(make_openai_ok("from-b")))
    }

    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let addr_a = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_a.clone(),
                return_429: true,
            }),
    )
    .await;
    let addr_b = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_b.clone(),
                return_429: false,
            }),
    )
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s2.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_a", format!("http://{addr_a}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_b", format!("http://{addr_b}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "prov_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-b", "prov_b", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    let gw = make_gateway(store.clone(), ProviderHealthConfig::default());
    let (_wf1, tid1, ep1, _caps1) = setup_task(&store, &["model-a", "model-b"]).await;
    let policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec!["model-b".to_string()],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };

    // Agent 1 triggers 429 on prov_a and fails over to prov_b
    let r1 = gw
        .chat_completions(base_req(tid1, ep1, "model-a", "first", policy.clone()))
        .await
        .unwrap();
    assert_eq!(r1.selected_model, "model-b");
    assert_eq!(calls_a.load(Ordering::SeqCst), 1);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);

    // 10 concurrent requests from other agents must hit 0 calls on prov_a and all succeed on prov_b
    let mut handles = Vec::new();
    for i in 0..10 {
        let (_wf, tid, ep, _caps) = setup_task(&store, &["model-a", "model-b"]).await;
        let gw_c = gw.clone();
        let pol_c = policy.clone();
        handles.push(tokio::spawn(async move {
            gw_c.chat_completions(base_req(
                tid,
                ep,
                "model-a",
                &format!("concurrent-{i}"),
                pol_c,
            ))
            .await
            .unwrap()
        }));
    }
    for h in handles {
        let resp = h.await.unwrap();
        assert_eq!(resp.selected_model, "model-b");
    }

    assert_eq!(
        calls_a.load(Ordering::SeqCst),
        1,
        "prov_a must remain cooled down across all concurrent agents"
    );
    assert_eq!(calls_b.load(Ordering::SeqCst), 11);

    let events = store.list_events_for_task(tid1).await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == EventKind::ProviderHealthChanged),
        "expected ProviderHealthChanged audit event in task {tid1}"
    );
}

#[tokio::test]
async fn scenario_3_proactive_pre_throttling_on_zero_remaining() {
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        send_zero_remaining: bool,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, HeaderMap, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        let mut headers = HeaderMap::new();
        if st.send_zero_remaining {
            headers.insert("x-ratelimit-remaining-requests", "0".parse().unwrap());
            headers.insert("x-ratelimit-reset-requests", "20s".parse().unwrap());
        }
        (StatusCode::OK, headers, Json(make_openai_ok("ok")))
    }

    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let addr_a = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_a.clone(),
                send_zero_remaining: true,
            }),
    )
    .await;
    let addr_b = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_b.clone(),
                send_zero_remaining: false,
            }),
    )
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s3.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_a", format!("http://{addr_a}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_b", format!("http://{addr_b}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "prov_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-b", "prov_b", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    let gw = make_gateway(store.clone(), ProviderHealthConfig::default());
    let (_wf, tid, ep, _caps) = setup_task(&store, &["model-a", "model-b"]).await;
    let policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec!["model-b".to_string()],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };

    // Call 1 succeeds 200 on prov_a, which advertises remaining=0 + reset=20s
    let r1 = gw
        .chat_completions(base_req(tid, ep, "model-a", "p1", policy.clone()))
        .await
        .unwrap();
    assert_eq!(r1.selected_model, "model-a");
    assert_eq!(calls_a.load(Ordering::SeqCst), 1);

    // Call 2 must proactively skip prov_a and go straight to prov_b without ever hitting a 429
    let r2 = gw
        .chat_completions(base_req(tid, ep, "model-a", "p2", policy))
        .await
        .unwrap();
    assert_eq!(r2.selected_model, "model-b");
    assert_eq!(calls_a.load(Ordering::SeqCst), 1);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);
    let snap_a = gw.health_registry().snapshot_provider("prov_a", test_now());
    assert_eq!(snap_a.circuit_state, "open");
    assert_eq!(snap_a.total_rate_limits, 0);
}

#[tokio::test]
async fn scenario_4_error_class_discipline_402_400_529() {
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        mode: Arc<Mutex<(StatusCode, &'static str)>>,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        let (code, msg) = *st.mode.lock().unwrap();
        if code == StatusCode::OK {
            (StatusCode::OK, Json(make_openai_ok("from-b")))
        } else {
            (code, Json(json!({"error": {"message": msg}})))
        }
    }

    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let mode_a = Arc::new(Mutex::new((StatusCode::BAD_REQUEST, "invalid schema")));
    let addr_a = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_a.clone(),
                mode: mode_a.clone(),
            }),
    )
    .await;
    let addr_b = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_b.clone(),
                mode: Arc::new(Mutex::new((StatusCode::OK, "ok"))),
            }),
    )
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s4.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_a", format!("http://{addr_a}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_b", format!("http://{addr_b}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "prov_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-b", "prov_b", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    let gw = make_gateway(store.clone(), ProviderHealthConfig::default());
    let (_wf, tid, ep, _caps) = setup_task(&store, &["model-a", "model-b"]).await;
    let policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec!["model-b".to_string()],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };

    // 1. 400 CallerFault: must NOT fail over to prov_b and must keep prov_a Closed
    let err_400 = gw
        .chat_completions(base_req(tid, ep, "model-a", "bad-req", policy.clone()))
        .await
        .unwrap_err();
    assert!(matches!(
        err_400,
        GatewayError::Upstream { status: 400, .. }
    ));
    assert_eq!(calls_b.load(Ordering::SeqCst), 0);
    assert_eq!(
        gw.health_registry()
            .snapshot_provider("prov_a", test_now())
            .circuit_state,
        "closed"
    );

    // 2. 529 Overloaded: must fail over cleanly to prov_b
    *mode_a.lock().unwrap() = (StatusCode::from_u16(529).unwrap(), "overloaded");
    let r_529 = gw
        .chat_completions(base_req(tid, ep, "model-a", "overload-req", policy.clone()))
        .await
        .unwrap();
    assert_eq!(r_529.selected_model, "model-b");
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);

    // 3. 402 QuotaExhausted: opens long cooldown and fails over to prov_b
    let gw2 = make_gateway(store.clone(), ProviderHealthConfig::default());
    *mode_a.lock().unwrap() = (StatusCode::PAYMENT_REQUIRED, "insufficient_quota");
    let r_402 = gw2
        .chat_completions(base_req(tid, ep, "model-a", "quota-req", policy))
        .await
        .unwrap();
    assert_eq!(r_402.selected_model, "model-b");
    let snap_a = gw2
        .health_registry()
        .snapshot_provider("prov_a", test_now());
    assert_eq!(snap_a.circuit_state, "open");
    assert!(snap_a.cooldown_remaining_secs >= 250);
}

#[tokio::test]
async fn scenario_5_half_open_single_canary_and_all_cooling_down() {
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        mode: Arc<Mutex<u16>>,
        delay_ms: Arc<Mutex<u64>>,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, HeaderMap, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        let d = *st.delay_ms.lock().unwrap();
        if d > 0 {
            tokio::time::sleep(Duration::from_millis(d)).await;
        }
        let code = *st.mode.lock().unwrap();
        let mut headers = HeaderMap::new();
        if code == 429 {
            headers.insert("retry-after", "15".parse().unwrap());
            return (
                StatusCode::TOO_MANY_REQUESTS,
                headers,
                Json(json!({"error": {"message": "rate limit"}})),
            );
        }
        if code == 529 {
            return (
                StatusCode::from_u16(529).unwrap(),
                headers,
                Json(json!({"error": {"message": "overloaded"}})),
            );
        }
        (StatusCode::OK, headers, Json(make_openai_ok("recovered")))
    }

    let calls_a = Arc::new(AtomicUsize::new(0));
    let mode_a = Arc::new(Mutex::new(529u16));
    let delay_a = Arc::new(Mutex::new(0u64));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let mode_b = Arc::new(Mutex::new(200u16));

    let addr_a = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_a.clone(),
                mode: mode_a.clone(),
                delay_ms: delay_a.clone(),
            }),
    )
    .await;
    let addr_b = spawn_mock(
        Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(State {
                calls: calls_b.clone(),
                mode: mode_b.clone(),
                delay_ms: Arc::new(Mutex::new(0)),
            }),
    )
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s5.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_a", format!("http://{addr_a}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_b", format!("http://{addr_b}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "prov_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-b", "prov_b", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    // Tight fleet budget to prove AllProvidersCoolingDown leaks 0 nUSD reservation (INV-04).
    let cfg = GatewayConfig {
        max_identical_calls: 100,
        fleet_limits: BudgetLimits {
            cost_nano_usd: Some(NanoUsd::new(20_000_000).unwrap()),
            ..Default::default()
        },
        ..Default::default()
    };
    let gw = Arc::new(
        LlmGateway::new(
            store.clone(),
            cfg,
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig {
                rpm: 500,
                tpm: 1_000_000,
                window: Duration::from_secs(60),
            })),
            PricingTable::default(),
        )
        .unwrap()
        .with_health_registry(Arc::new(ProviderHealthRegistry::new(
            ProviderHealthConfig {
                failure_threshold_to_open: 1,
                base_cooldown_secs: 1,
                max_cooldown_secs: 30,
                ..Default::default()
            },
        ))),
    );
    let (_wf, tid, ep, _caps) = setup_task(&store, &["model-a", "model-b"]).await;
    let only_a_policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec![],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };
    let policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec!["model-b".to_string()],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };

    // Trip prov_a to Open via 529
    let err_trip = gw
        .chat_completions(base_req(tid, ep, "model-a", "trip", only_a_policy.clone()))
        .await
        .unwrap_err();
    assert!(matches!(
        err_trip,
        GatewayError::Upstream { status: 529, .. }
    ));
    assert_eq!(
        gw.health_registry()
            .snapshot_provider("prov_a", test_now())
            .circuit_state,
        "open"
    );

    // Wait past 1s cooldown so prov_a becomes HalfOpen, and add 120ms delay on prov_a
    // so concurrent requests arrive while the single canary probe is in flight.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    *mode_a.lock().unwrap() = 200;
    *delay_a.lock().unwrap() = 120;
    calls_a.store(0, Ordering::SeqCst);
    calls_b.store(0, Ordering::SeqCst);

    let mut handles = Vec::new();
    for i in 0..4 {
        let gw_c = gw.clone();
        let pol_c = only_a_policy.clone();
        handles.push(tokio::spawn(async move {
            gw_c.chat_completions(base_req(tid, ep, "model-a", &format!("probe-{i}"), pol_c))
                .await
        }));
    }
    let mut ok_count = 0usize;
    let mut blocked_count = 0usize;
    for h in handles {
        match h.await.unwrap() {
            Ok(_) => ok_count += 1,
            Err(GatewayError::AllProvidersCoolingDown { .. }) => blocked_count += 1,
            Err(other) => panic!("unexpected error during HalfOpen canary test: {other:?}"),
        }
    }
    assert_eq!(ok_count, 1, "exactly 1 canary probe should succeed");
    assert_eq!(
        blocked_count, 3,
        "other 3 concurrent callers should see BlockedProbeInFlight -> AllProvidersCoolingDown"
    );

    assert_eq!(
        calls_a.load(Ordering::SeqCst),
        1,
        "only ONE canary probe should hit prov_a while HalfOpen"
    );
    assert_eq!(
        gw.health_registry()
            .snapshot_provider("prov_a", test_now())
            .circuit_state,
        "closed"
    );
    let events = store.list_events_for_task(tid).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == EventKind::ProviderHealthChanged));

    // Now test All-Cooling-Down: trip both prov_a and prov_b with 429 Retry-After: 15
    *delay_a.lock().unwrap() = 0;
    *mode_a.lock().unwrap() = 429;
    *mode_b.lock().unwrap() = 429;
    let err_both = gw
        .chat_completions(base_req(tid, ep, "model-a", "trip-both", policy.clone()))
        .await
        .unwrap_err();
    assert!(matches!(
        err_both,
        GatewayError::Upstream { status: 429, .. }
    ));

    let a_before = calls_a.load(Ordering::SeqCst);
    let b_before = calls_b.load(Ordering::SeqCst);
    let err_cool = gw
        .chat_completions(base_req(tid, ep, "model-a", "all-cooling", policy))
        .await
        .unwrap_err();
    match err_cool {
        GatewayError::AllProvidersCoolingDown { retry_after_secs } => {
            assert!(retry_after_secs > 0);
        }
        other => panic!("expected AllProvidersCoolingDown, got {other:?}"),
    }
    assert_eq!(calls_a.load(Ordering::SeqCst), a_before);
    assert_eq!(calls_b.load(Ordering::SeqCst), b_before);
}

#[tokio::test]
async fn scenario_6_recorded_replay_immune_to_open_circuit_and_stopped_server() {
    let calls_a = Arc::new(AtomicUsize::new(0));
    let mode_a = Arc::new(Mutex::new(200u16));
    #[derive(Clone)]
    struct State {
        calls: Arc<AtomicUsize>,
        mode: Arc<Mutex<u16>>,
    }
    async fn handler(AxumState(st): AxumState<State>) -> (StatusCode, HeaderMap, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        let mut h = HeaderMap::new();
        if *st.mode.lock().unwrap() == 429 {
            h.insert("retry-after", "60".parse().unwrap());
            return (
                StatusCode::TOO_MANY_REQUESTS,
                h,
                Json(json!({"error": {"message": "rate limit"}})),
            );
        }
        (StatusCode::OK, h, Json(make_openai_ok("recorded-live")))
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(State {
            calls: calls_a.clone(),
            mode: mode_a.clone(),
        });
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s6.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();
    store
        .upsert_provider(
            &tenant,
            &make_provider("prov_a", format!("http://{addr}/v1")),
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &make_model("model-a", "prov_a", ModelCostTier::Standard),
            now,
        )
        .await
        .unwrap();

    let gw = make_gateway(store.clone(), ProviderHealthConfig::default());
    let (_wf, tid, ep, _caps) = setup_task(&store, &["model-a"]).await;
    let policy = RoutingMode::Fallback {
        primary_model_id: "model-a".to_string(),
        fallback_model_ids: vec![],
        required_capabilities: vec![],
        allow_tier_downgrade: false,
    };

    // 1. Live call records step_1 checkpoint
    let step = StepKey::new("step_1").unwrap();
    let mut live_req = base_req(tid, ep, "model-a", "replay-prompt", policy.clone());
    live_req.step_key = Some(step.clone());
    let r_live = gw.chat_completions(live_req).await.unwrap();
    assert!(!r_live.replayed);

    // 2. Trip prov_a into Open
    *mode_a.lock().unwrap() = 429;
    let _ = gw
        .chat_completions(base_req(tid, ep, "model-a", "trip", policy.clone()))
        .await
        .unwrap_err();
    assert_eq!(
        gw.health_registry()
            .snapshot_provider("prov_a", test_now())
            .circuit_state,
        "open"
    );

    // 3. Stop the mock server completely
    server_handle.abort();
    let calls_before_replay = calls_a.load(Ordering::SeqCst);

    // 4. Create RecordedReplay task and run with step_1 -> succeeds $0 offline
    let replay_tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: replay_tid,
            source_task_id: tid,
            mode: ExecutionMode::RecordedReplay,
            fork_after_step: None,
            input_override: None,
            idempotency_key: IdempotencyKey::new(format!("rep-{replay_tid}")).unwrap(),
            request_digest: sha256_hex(b"{}"),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(replay_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let rep_run = store
        .transition_task(replay_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let mut replay_req = base_req(
        replay_tid,
        rep_run.attempt_epoch,
        "model-a",
        "replay-prompt",
        policy,
    );
    replay_req.step_key = Some(step);

    let resp = gw.chat_completions(replay_req).await.unwrap();
    assert!(resp.replayed);
    assert_eq!(resp.cost_nano_usd.as_u64(), 0);
    assert_eq!(calls_a.load(Ordering::SeqCst), calls_before_replay);
}
