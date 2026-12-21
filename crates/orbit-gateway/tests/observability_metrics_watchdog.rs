//! Measured vs. Estimated Metrics & Progress-Aware Velocity Watchdog Tests (Phase 2 Step 2.5).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, BudgetThresholds, Capability,
    CapabilityGrant, CapabilitySet, ContentDigest, CoreError, EventKind, GrantId, IdempotencyKey,
    StepKey, TaskId, TaskState, TaskTransitionTrigger, WatchdogConfig, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest, PricingTable, RateLimitConfig,
    RateLimitShaper, SecretVault, VelocityWatchdog,
};
use orbit_protocol::TaskPriority;
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone)]
struct UsageToggleMock {
    calls: Arc<AtomicUsize>,
}

async fn mock_usage_chat(
    State(st): State<UsageToggleMock>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let n = st.calls.fetch_add(1, Ordering::SeqCst) + 1;
    let omit_usage = body
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|a| a.last())
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .is_some_and(|s| s.contains("OMIT_USAGE"));

    if omit_usage {
        (
            StatusCode::OK,
            Json(json!({
                "id": format!("chatcmpl-{n}"),
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "estimated response content here" }
                }]
            })),
        )
    } else {
        (
            StatusCode::OK,
            Json(json!({
                "id": format!("chatcmpl-{n}"),
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "measured" }
                }],
                "usage": { "prompt_tokens": 40, "completion_tokens": 20 }
            })),
        )
    }
}

async fn setup_env() -> (TempDir, Arc<SqliteStore>, String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/chat/completions", post(mock_usage_chat))
        .with_state(UsageToggleMock {
            calls: calls.clone(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("metrics.db"), false)
            .await
            .unwrap(),
    );
    (tmp, store, format!("http://{addr}"), calls)
}

async fn seed_running_task(store: &SqliteStore) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let mut caps = CapabilitySet::new();
    for model in ["gpt-4o-mini", "gpt-4o"] {
        caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm(model, WildcardPolicy::Deny).unwrap(),
            expires_at: now + time::Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "obs-agent".into(),
            runtime: "mock".into(),
            entrypoint: "obs:run".into(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("obs-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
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
    task_id
}

#[tokio::test]
async fn metrics_separates_measured_estimated_and_replay_avoided_usage() {
    let (_tmp, store, upstream_url, _calls) = setup_env().await;
    let task_id = seed_running_task(&store).await;

    let gw = LlmGateway::new(
        store.clone(),
        GatewayConfig {
            upstream_url,
            max_identical_calls: 10,
            ..Default::default()
        },
        Arc::new(SecretVault::new()),
        Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
        PricingTable::default(),
    )
    .unwrap();

    // 1. Measured call
    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("s1").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hello"}]
            }),
        })
        .await
        .unwrap();
    assert!(!r1.replayed);

    // 2. Estimated call (provider omits usage)
    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("s2").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "OMIT_USAGE"}]
            }),
        })
        .await
        .unwrap();
    assert!(!r2.replayed);

    // 3. Replayed call on s1
    let r3 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("s1").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hello"}]
            }),
        })
        .await
        .unwrap();
    assert!(r3.replayed);

    let snap = store.compute_metrics_snapshot().await.unwrap();
    assert_eq!(snap.llm_calls_total, 3);
    assert_eq!(snap.llm_calls_replayed, 1);
    assert_eq!(snap.measured_input_tokens, 40);
    assert_eq!(snap.measured_output_tokens, 20);
    assert!(snap.measured_cost_nano_usd > 0);
    assert!(snap.estimated_input_tokens > 0);
    assert!(snap.estimated_output_tokens > 0);
    assert!(snap.estimated_cost_nano_usd > 0);
    assert_eq!(
        snap.replay_avoided_cost_nano_usd,
        snap.measured_cost_nano_usd
    );
    assert!(snap.gateway_overhead_median_ms >= 0.0);
}

#[tokio::test]
async fn progress_aware_watchdog_catches_oscillating_rephrased_loops_and_resets_on_progress() {
    let (_tmp, store, upstream_url, _calls) = setup_env().await;
    let task_id = seed_running_task(&store).await;

    let watchdog = Arc::new(VelocityWatchdog::new(WatchdogConfig {
        max_identical_calls: 10,
        max_stall_calls_without_progress: 20,
        max_stall_spend_nano_usd: 1_000_000_000,
        max_oscillating_cycle_repeats: 2,
    }));

    let gw = LlmGateway::new(
        store.clone(),
        GatewayConfig {
            upstream_url,
            thresholds: BudgetThresholds::new(Some(70), Some(85), Some(100)).unwrap(),
            max_identical_calls: 10,
            ..Default::default()
        },
        Arc::new(SecretVault::new()),
        Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
        PricingTable::default(),
    )
    .unwrap()
    .with_watchdog(watchdog.clone());

    // Simulate oscillating rephrased calls: A -> B -> A (then progress reset!) -> B -> A -> B -> A
    for (idx, model) in ["gpt-4o-mini", "gpt-4o", "gpt-4o-mini"]
        .into_iter()
        .enumerate()
    {
        gw.chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": model,
                "messages": [{"role": "user", "content": format!("rephrased {idx}")}]
            }),
        })
        .await
        .unwrap();
    }

    // Durable progress resets watchdog counters
    watchdog.record_progress(task_id);

    // Now complete 3 calls of an oscillating cycle A -> B -> A, then 4th call (B) completes 2x [A, B] -> trips!
    for (idx, model) in ["gpt-4o-mini", "gpt-4o", "gpt-4o-mini"]
        .into_iter()
        .enumerate()
    {
        gw.chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": model,
                "messages": [{"role": "user", "content": format!("cycle {idx}")}]
            }),
        })
        .await
        .unwrap();
    }

    let err = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "cycle 3"}]
            }),
        })
        .await
        .unwrap_err();

    assert!(matches!(
        err,
        GatewayError::Core(CoreError::VelocityWatchdogTripped { .. })
    ));

    let paused = store.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(paused.record.state, TaskState::Paused);

    let events = store.list_events_for_task(task_id).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == EventKind::VelocityWatchdogTripped));
}
