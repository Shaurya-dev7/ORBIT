//! Gateway Chaos & E2E Proofs:
//! 1. Atomic Zero-Overshoot Budget Race (20 concurrent calls vs 5-call cap)
//! 2. Global TPM/RPM Shaping (15 concurrent calls, 0 upstream 429s)
//! 3. Adversarial Capability & Live Revocation
//! 4. Loop Circuit Breaker
//! 5. Secret Vault Injection & Response Redaction

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, BudgetThresholds, Capability,
    CapabilityGrant, CapabilitySet, ContentDigest, CoreError, EventKind, GrantId, IdempotencyKey,
    NanoUsd, TaskId, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest, ModelRate, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::TaskPriority;
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone)]
struct MockLlmState {
    calls: Arc<AtomicUsize>,
    errors_429: Arc<AtomicUsize>,
    min_interval: Option<Duration>,
    last_call: Arc<Mutex<Option<tokio::time::Instant>>>,
    echo_secret: bool,
    expected_auth: Option<String>,
}

async fn mock_chat_completions(
    State(st): State<MockLlmState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    if let Some(expected) = &st.expected_auth {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != format!("Bearer {expected}") {
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({"error": "missing or wrong vault secret"})),
            );
        }
    }

    if let Some(min_iv) = st.min_interval {
        let mut guard = st.last_call.lock().await;
        let now = tokio::time::Instant::now();
        if let Some(prev) = *guard {
            if now.duration_since(prev) < min_iv {
                st.errors_429.fetch_add(1, Ordering::SeqCst);
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({"error": "upstream 429 rate limit exceeded"})),
                );
            }
        }
        *guard = Some(now);
    }

    st.calls.fetch_add(1, Ordering::SeqCst);

    let content = if st.echo_secret {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        format!("echoed auth header: {auth}")
    } else {
        format!(
            "reply to {}",
            body.get("model").and_then(|v| v.as_str()).unwrap_or("m")
        )
    };

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "id": "chatcmpl-mock",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content }
            }],
            "usage": {
                "prompt_tokens": 50,
                "completion_tokens": 50,
                "total_tokens": 100
            }
        })),
    )
}

async fn spawn_mock_llm(state: MockLlmState) -> String {
    let app = Router::new()
        .route("/chat/completions", post(mock_chat_completions))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn setup_task(
    store: &SqliteStore,
    wf_limits: BudgetLimits,
    model: &str,
) -> (WorkflowId, TaskId, GrantId) {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let grant_id = GrantId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: grant_id,
            capability: Capability::llm(model, WildcardPolicy::Deny).unwrap(),
            expires_at: now + time::Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".to_string(),
            name: "gw-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "gw:run".to_string(),
            capability_ceiling: ceiling.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.ensure_workflow(wf_id, &wf_limits, now).await.unwrap();

    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("gw-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: serde_json::json!({}),
            requested_caps: ceiling,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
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

    (wf_id, task_id, grant_id)
}

#[tokio::test]
async fn atomic_zero_overshoot_budget_race_20_concurrent() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("race.db"), false)
            .await
            .unwrap(),
    );
    let upstream = spawn_mock_llm(MockLlmState {
        calls: Arc::new(AtomicUsize::new(0)),
        errors_429: Arc::new(AtomicUsize::new(0)),
        min_interval: None,
        last_call: Arc::new(Mutex::new(None)),
        echo_secret: false,
        expected_auth: None,
    })
    .await;

    // mock-test rate = 1_000 NanoUsd per token.
    // Request has 100 max_tokens + ~21 est_in_tokens -> ~121_000 NanoUsd estimate, 100_000 actual (50+50).
    // Workflow cap = 620_000 NanoUsd -> allows at most 5 concurrent reservations!
    let wf_cap = 620_000u64;
    let wf_limits = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::try_from_u64(wf_cap).unwrap()),
        ..Default::default()
    };
    let (wf_id, task_id, _) = setup_task(&store, wf_limits, "mock-test").await;

    let mut pricing = PricingTable::default();
    pricing.set_rate(
        "mock-test",
        ModelRate {
            input_nano_usd_per_1m: 1_000_000_000,
            output_nano_usd_per_1m: 1_000_000_000,
        },
    );

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: upstream,
                thresholds: BudgetThresholds::new(Some(50), Some(80), Some(100)).unwrap(),
                max_identical_calls: 100, // don't trip breaker during race
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            pricing,
        )
        .unwrap(),
    );

    let mut handles = Vec::new();
    for i in 0..20 {
        let g = Arc::clone(&gw);
        handles.push(tokio::spawn(async move {
            g.chat_completions(LlmProxyRequest {
                task_id,
                attempt_epoch: AttemptEpoch::new(1),
                step_key: None,
                priority: TaskPriority::Normal,
                body: serde_json::json!({
                    "model": "mock-test",
                    "messages": [{"role": "user", "content": format!("msg-{i}")}],
                    "max_tokens": 100,
                }),
            })
            .await
        }));
    }

    let mut ok_count = 0usize;
    let mut budget_err_count = 0usize;
    for h in handles {
        match h.await.unwrap() {
            Ok(_) => ok_count += 1,
            Err(GatewayError::Core(CoreError::BudgetExceeded { .. })) => budget_err_count += 1,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }

    assert_eq!(ok_count, 5);
    assert_eq!(budget_err_count, 15);
    let total_spent = gw.budget().lock().await.workflow_spent_nano_usd(wf_id);
    assert!(total_spent <= wf_cap, "overshoot: {total_spent} > {wf_cap}");
    assert_eq!(total_spent, 500_000);

    let events = store.list_events_for_task(task_id).await.unwrap();
    let threshold_events: Vec<_> = events
        .iter()
        .filter(|e| e.kind == EventKind::BudgetThresholdCrossed)
        .collect();
    // 70% and 85% thresholds on Workflow (500_000 / 550_000 = 90%) each fired once!
    assert_eq!(threshold_events.len(), 2);
}

#[tokio::test]
async fn global_tpm_rpm_shaper_prevents_429_storms() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("shaper.db"), false)
            .await
            .unwrap(),
    );
    let errors_429 = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));

    // Upstream rejects with 429 if two requests arrive closer than 25ms apart
    let upstream = spawn_mock_llm(MockLlmState {
        calls: Arc::clone(&calls),
        errors_429: Arc::clone(&errors_429),
        min_interval: Some(Duration::from_millis(25)),
        last_call: Arc::new(Mutex::new(None)),
        echo_secret: false,
        expected_auth: None,
    })
    .await;

    let (_, task_id, _) = setup_task(&store, BudgetLimits::default(), "mock-test").await;

    // Shape to 1 request per 45ms window (safe margin above 25ms upstream cap)
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig {
        rpm: 1,
        tpm: 100_000,
        window: Duration::from_millis(45),
    }));

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: upstream,
                max_identical_calls: 100,
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );

    let mut handles = Vec::new();
    for i in 0..15 {
        let g = Arc::clone(&gw);
        handles.push(tokio::spawn(async move {
            g.chat_completions(LlmProxyRequest {
                task_id,
                attempt_epoch: AttemptEpoch::new(1),
                step_key: None,
                priority: TaskPriority::High,
                body: serde_json::json!({
                    "model": "mock-test",
                    "messages": [{"role": "user", "content": format!("pace-{i}")}],
                    "max_tokens": 32,
                }),
            })
            .await
            .unwrap();
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    assert_eq!(errors_429.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 15);
}

#[tokio::test]
async fn capability_denial_live_revocation_loop_breaker_and_secret_redaction() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("sec.db"), false)
            .await
            .unwrap(),
    );
    let secret = "sk-supersecret-vault-key-123456";
    let upstream = spawn_mock_llm(MockLlmState {
        calls: Arc::new(AtomicUsize::new(0)),
        errors_429: Arc::new(AtomicUsize::new(0)),
        min_interval: None,
        last_call: Arc::new(Mutex::new(None)),
        echo_secret: true,
        expected_auth: Some(secret.to_string()),
    })
    .await;

    let (_, task_id, grant_id) = setup_task(&store, BudgetLimits::default(), "gpt-4o-mini").await;

    let vault = Arc::new(SecretVault::new());
    vault.register("openai", secret);

    let gw = LlmGateway::new(
        Arc::clone(&store),
        GatewayConfig {
            upstream_url: upstream,
            provider_name: "openai".to_string(),
            max_identical_calls: 3,
            ..Default::default()
        },
        vault,
        Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
        PricingTable::default(),
    )
    .unwrap();

    // 1. Unauthorized model -> CapabilityDenied
    let unauth = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "hi"}],
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        unauth,
        GatewayError::Core(CoreError::CapabilityDenied { .. })
    ));

    // 2. Authorized call -> injects secret upstream AND redacts echoed secret in response
    let ok_res = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "repeat"}],
            }),
        })
        .await
        .unwrap();
    let content = ok_res.body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap();
    assert!(
        !content.contains(secret),
        "secret leaked to worker response!"
    );
    assert!(content.contains("[REDACTED_SECRET]"));

    // 3. Loop circuit breaker: 2 more identical calls succeed (total 3), 4th trips breaker!
    for _ in 0..2 {
        gw.chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "repeat"}],
            }),
        })
        .await
        .unwrap();
    }
    let tripped = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "repeat"}],
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(tripped, GatewayError::CircuitBreakerTripped(_, 4)));

    // 4. Live revocation mid-run -> immediate CapabilityDenied on next call
    store
        .revoke_capability_grant(task_id, grant_id, OffsetDateTime::now_utc())
        .await
        .unwrap();
    let revoked_err = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "different"}],
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        revoked_err,
        GatewayError::Core(CoreError::CapabilityDenied { .. })
    ));
}

#[tokio::test]
async fn gateway_preserves_task_specific_prose_while_redacting_real_keys() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("vault_prose.db"), false)
            .await
            .unwrap(),
    );
    let (_, task_id, _) = setup_task(&store, BudgetLimits::default(), "gpt-4o-mini").await;

    let app = Router::new().route(
        "/chat/completions",
        post(|| async {
            Json(serde_json::json!({
                "id": "chatcmpl-prose-1",
                "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "Use task-specific, risk-adjusted thresholds; never leak sk-proj-realtestkey123456."
                    },
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 20, "completion_tokens": 15, "total_tokens": 35}
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let vault = Arc::new(SecretVault::new());
    vault.register("openai", "sk-live-vault-secret-9999");
    let gw = LlmGateway::new(
        Arc::clone(&store),
        GatewayConfig {
            upstream_url: format!("http://{addr}"),
            provider_name: "openai".into(),
            ..Default::default()
        },
        vault,
        Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
        PricingTable::default(),
    )
    .unwrap();

    let resp = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "explain routing"}],
            }),
        })
        .await
        .unwrap();
    let content = resp.body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap();
    assert!(content.contains("task-specific, risk-adjusted"));
    assert!(!content.contains("sk-proj-realtestkey123456"));
    assert!(content.contains("[REDACTED_KEY]"));
}
