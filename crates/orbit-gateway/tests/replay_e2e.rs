//! Deterministic Zero-Network Recorded Replay & Hybrid Fork E2E Tests (Phase 2 Step 2.3).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, BudgetThresholds, Capability,
    CapabilityGrant, CapabilitySet, ContentDigest, CoreError, EventKind, ExecutionMode, GrantId,
    IdempotencyKey, NanoUsd, StepKey, TaskId, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest, ModelRate, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::TaskPriority;
use orbit_state::{CreateReplayTaskParams, SqliteStore, StateStore, SubmitTaskParams};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone)]
struct CountingMockLlm {
    calls: Arc<AtomicUsize>,
}

async fn mock_chat(
    State(st): State<CountingMockLlm>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let n = st.calls.fetch_add(1, Ordering::SeqCst) + 1;
    let prompt = body
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|arr| arr.last())
        .and_then(|msg| msg.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "id": format!("chatcmpl-call-{n}"),
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": format!("call #{n}: {prompt}")
                }
            }],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 50
            }
        })),
    )
}

async fn spawn_counting_mock() -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/chat/completions", post(mock_chat))
        .with_state(CountingMockLlm {
            calls: calls.clone(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), calls)
}

async fn setup_store_and_gateway(
    upstream_url: String,
) -> (TempDir, Arc<SqliteStore>, LlmGateway<SqliteStore>) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("replay.db");
    let store = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());

    let mut pricing = PricingTable::default();
    pricing.set_rate(
        "gpt-4o-mini",
        ModelRate {
            input_nano_usd_per_1m: 1_000_000_000,
            output_nano_usd_per_1m: 2_000_000_000,
        },
    );

    let vault = SecretVault::new();

    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));

    let cfg = GatewayConfig {
        upstream_url,
        provider_name: "openai".to_string(),
        fleet_limits: BudgetLimits {
            cost_nano_usd: Some(NanoUsd::try_from_u64(1_000_000_000).unwrap()),
            ..Default::default()
        },
        thresholds: BudgetThresholds::new(Some(70), Some(85), Some(100)).unwrap(),
        max_identical_calls: 5,
        default_max_output_tokens: 100,
        request_timeout_ms: 60_000,
    };

    let gw = LlmGateway::new(store.clone(), cfg, Arc::new(vault), shaper, pricing).unwrap();
    (tmp, store, gw)
}

async fn seed_running_two_step_source(
    store: &SqliteStore,
    gw: &LlmGateway<SqliteStore>,
) -> (WorkflowId, TaskId, serde_json::Value, serde_json::Value) {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(2),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "replay-agent".into(),
            runtime: "mock".into(),
            entrypoint: "replay".into(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    store
        .ensure_workflow(
            wf_id,
            &BudgetLimits {
                cost_nano_usd: Some(NanoUsd::try_from_u64(1_000_000_000).unwrap()),
                ..Default::default()
            },
            now,
        )
        .await
        .unwrap();

    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("src-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: serde_json::json!({"topic": "orbit"}),
            requested_caps: caps,
            budget_limits: BudgetLimits {
                cost_nano_usd: Some(NanoUsd::try_from_u64(1_000_000_000).unwrap()),
                ..Default::default()
            },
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

    let body1 = serde_json::json!({
        "model": "gpt-4o-mini",
        "messages": [{"role": "user", "content": "step one prompt"}],
        "max_tokens": 64
    });
    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: body1.clone(),
        })
        .await
        .unwrap();
    assert!(!r1.replayed);

    let body2 = serde_json::json!({
        "model": "gpt-4o-mini",
        "messages": [{"role": "user", "content": "step two prompt"}],
        "max_tokens": 64
    });
    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_2").unwrap()),
            priority: TaskPriority::Normal,
            body: body2.clone(),
        })
        .await
        .unwrap();
    assert!(!r2.replayed);

    store
        .complete_task_fenced(
            task_id,
            AttemptEpoch::new(1),
            serde_json::json!({"r1": r1.body, "r2": r2.body}),
            now,
        )
        .await
        .unwrap();

    (wf_id, task_id, body1, body2)
}

#[tokio::test]
async fn recorded_replay_uses_zero_network_and_tags_events() {
    let (upstream_url, upstream_calls) = spawn_counting_mock().await;
    let (_tmp, store, gw) = setup_store_and_gateway(upstream_url).await;

    let (_wf_id, source_id, body1, body2) = seed_running_two_step_source(&store, &gw).await;
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    let now = OffsetDateTime::now_utc();
    let replay_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: replay_id,
            source_task_id: source_id,
            mode: ExecutionMode::RecordedReplay,
            fork_after_step: None,
            input_override: None,
            idempotency_key: IdempotencyKey::new(format!("rep-{replay_id}")).unwrap(),
            request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
            now,
        })
        .await
        .unwrap();

    store
        .transition_task(replay_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(replay_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let rep1 = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: body1,
        })
        .await
        .unwrap();
    assert!(rep1.replayed);
    assert_eq!(rep1.execution_mode, ExecutionMode::RecordedReplay);
    assert_eq!(rep1.cost_nano_usd, NanoUsd::ZERO);
    assert_eq!(rep1.body["id"], "chatcmpl-call-1");

    let rep2 = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_2").unwrap()),
            priority: TaskPriority::Normal,
            body: body2,
        })
        .await
        .unwrap();
    assert!(rep2.replayed);
    assert_eq!(rep2.execution_mode, ExecutionMode::RecordedReplay);
    assert_eq!(rep2.cost_nano_usd, NanoUsd::ZERO);
    assert_eq!(rep2.body["id"], "chatcmpl-call-2");

    // Zero new outbound network requests occurred
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    let events = store.list_events_for_task(replay_id).await.unwrap();
    assert!(!events.is_empty());
    assert!(events
        .iter()
        .all(|ev| ev.execution_mode == ExecutionMode::RecordedReplay));
    assert!(events.iter().any(|ev| ev.kind == EventKind::ReplayStarted));
}

#[tokio::test]
async fn recorded_replay_missing_recording_and_divergence_fail_closed() {
    let (upstream_url, upstream_calls) = spawn_counting_mock().await;
    let (_tmp, store, gw) = setup_store_and_gateway(upstream_url).await;

    let (_wf_id, source_id, _body1, _body2) = seed_running_two_step_source(&store, &gw).await;
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    let now = OffsetDateTime::now_utc();
    let replay_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: replay_id,
            source_task_id: source_id,
            mode: ExecutionMode::RecordedReplay,
            fork_after_step: None,
            input_override: None,
            idempotency_key: IdempotencyKey::new(format!("rep-fail-{replay_id}")).unwrap(),
            request_digest: ContentDigest::new("c".repeat(64)).unwrap(),
            now,
        })
        .await
        .unwrap();

    store
        .transition_task(replay_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(replay_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // 1. Unrecorded step_key fails closed with REPLAY_RECORDING_MISSING
    let missing_err = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_missing").unwrap()),
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "new"}],
                "max_tokens": 64
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        missing_err,
        GatewayError::Core(CoreError::ReplayRecordingMissing { .. })
    ));

    // 2. Modified prompt on recorded step_1 fails closed with REPLAY_DIVERGENCE
    let div_err = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "MUTATED PROMPT"}],
                "max_tokens": 64
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        div_err,
        GatewayError::Core(CoreError::ReplayDivergence { .. })
    ));

    // 3. Missing step_key in RecordedReplay is forbidden
    let net_err = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "untracked"}],
                "max_tokens": 64
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        net_err,
        GatewayError::Core(CoreError::ReplayNetworkForbidden)
    ));

    // Zero outbound calls occurred during any failure path
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    let events = store.list_events_for_task(replay_id).await.unwrap();
    assert!(events
        .iter()
        .any(|ev| ev.kind == EventKind::ReplayDivergenceDetected));
}

#[tokio::test]
async fn hybrid_fork_replays_prefix_and_executes_live_past_fork() {
    let (upstream_url, upstream_calls) = spawn_counting_mock().await;
    let (_tmp, store, gw) = setup_store_and_gateway(upstream_url).await;

    let (_wf_id, source_id, body1, _body2) = seed_running_two_step_source(&store, &gw).await;
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    let now = OffsetDateTime::now_utc();

    // Nonexistent fork point must fail immediately
    let bad_fork = store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: TaskId::from_uuid(Uuid::new_v4()),
            source_task_id: source_id,
            mode: ExecutionMode::HybridFork,
            fork_after_step: Some("nonexistent_step".into()),
            input_override: None,
            idempotency_key: IdempotencyKey::new("bad-fork").unwrap(),
            request_digest: ContentDigest::new("d".repeat(64)).unwrap(),
            now,
        })
        .await
        .unwrap_err();
    assert!(bad_fork.to_string().contains("nonexistent_step"));

    // Valid fork after step_1
    let fork_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: fork_id,
            source_task_id: source_id,
            mode: ExecutionMode::HybridFork,
            fork_after_step: Some("step_1".into()),
            input_override: None,
            idempotency_key: IdempotencyKey::new(format!("fork-{fork_id}")).unwrap(),
            request_digest: ContentDigest::new("e".repeat(64)).unwrap(),
            now,
        })
        .await
        .unwrap();

    store
        .transition_task(fork_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(fork_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // step_1 replays with 0 upstream calls
    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id: fork_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: body1,
        })
        .await
        .unwrap();
    assert!(r1.replayed);
    assert_eq!(r1.execution_mode, ExecutionMode::HybridFork);
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    // step_2 is past fork_after_step -> executes live (+1 upstream call)
    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id: fork_id,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: Some(StepKey::new("step_2").unwrap()),
            priority: TaskPriority::Normal,
            body: serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "forked step two prompt"}],
                "max_tokens": 64
            }),
        })
        .await
        .unwrap();
    assert!(!r2.replayed);
    assert_eq!(r2.execution_mode, ExecutionMode::HybridFork);
    assert_eq!(r2.body["id"], "chatcmpl-call-3");
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 3);

    // Fresh checkpoint persisted under fork_id
    let fork_cps = store.list_checkpoints(fork_id).await.unwrap();
    assert_eq!(fork_cps.len(), 1);
    assert_eq!(fork_cps[0].step_key.as_str(), "step_2");
}
