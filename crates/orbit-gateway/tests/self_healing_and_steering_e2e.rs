//! Automated `$0` Effectiveness Proof for Phase 1.2:
//! Durable Steering Inbox + 4-Tier Graduated Self-Healing (`orbit-gateway`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, CoreError, ExecutionMode, GrantId, IdempotencyKey,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, ProviderAuthScheme,
    ProviderProtocol, ProviderQuirks, ProviderSpec, SelfHealingConfig, StepKey, TaskId, TaskState,
    TaskTransitionTrigger, TenantId, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolSpec,
    ToolTrustLevel, WatchdogConfig, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest,
    PricingTable, RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
    ToolInvokeInput, VelocityWatchdog,
};
use orbit_protocol::{InvokeToolRequest, TaskPriority};
use orbit_state::{
    CreateReplayTaskParams, CreateSteeringDirectiveParams, LocalArtifactStore, SqliteStore,
    StateStore, SubmitTaskParams,
};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockLlmState {
    calls: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    mode: Arc<Mutex<String>>,
}

async fn mock_openai_chat(
    State(st): State<MockLlmState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let n = st.calls.fetch_add(1, Ordering::SeqCst) + 1;
    st.bodies.lock().unwrap().push(body.clone());
    let mode = st.mode.lock().unwrap().clone();

    let saw_reminder = body
        .get("messages")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_str())
                    .is_some_and(|s| s.contains("<system-reminder>"))
            })
        });

    match mode.as_str() {
        "monologue_then_pivot" => {
            if saw_reminder {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{n}"),
                        "choices": [{
                            "index": 0,
                            "finish_reason": "tool_calls",
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{
                                    "id": "call_1",
                                    "type": "function",
                                    "function": { "name": "read_file", "arguments": "{}" }
                                }]
                            }
                        }],
                        "usage": { "prompt_tokens": 20, "completion_tokens": 10 }
                    })),
                )
            } else {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{n}"),
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": "still thinking..." }
                        }],
                        "usage": { "prompt_tokens": 15, "completion_tokens": 10 }
                    })),
                )
            }
        }
        "truncate_until_boosted" => {
            let max_tokens = body.get("max_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
            if max_tokens >= 1024 && saw_reminder {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{n}"),
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": "completed after boost!" }
                        }],
                        "usage": { "prompt_tokens": 30, "completion_tokens": 40 }
                    })),
                )
            } else {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{n}"),
                        "choices": [{
                            "index": 0,
                            "finish_reason": "length",
                            "message": { "role": "assistant", "content": "truncated..." }
                        }],
                        "usage": { "prompt_tokens": 20, "completion_tokens": 20 }
                    })),
                )
            }
        }
        "stubborn_monologue" => (
            StatusCode::OK,
            Json(json!({
                "id": format!("chatcmpl-{n}"),
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "refusing to pivot" }
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        ),
        _ => (
            StatusCode::OK,
            Json(json!({
                "id": format!("chatcmpl-{n}"),
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "ok" }
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
            })),
        ),
    }
}

async fn mock_anthropic_messages(
    State(st): State<MockLlmState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    st.calls.fetch_add(1, Ordering::SeqCst);
    st.bodies.lock().unwrap().push(body);
    (
        StatusCode::OK,
        Json(json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "text", "text": "anthropic steered ok" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 12, "output_tokens": 6 }
        })),
    )
}

async fn mock_tool_endpoint(
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    if body.get("fail").and_then(|v| v.as_bool()) == Some(true) {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "ENOENT: missing file" })),
        )
    } else {
        (StatusCode::OK, Json(json!({ "ok": true, "args": body })))
    }
}

async fn spawn_mock_openai(mode: &str) -> (String, MockLlmState) {
    let st = MockLlmState {
        calls: Arc::new(AtomicUsize::new(0)),
        bodies: Arc::new(Mutex::new(Vec::new())),
        mode: Arc::new(Mutex::new(mode.to_string())),
    };
    let app = Router::new()
        .route("/chat/completions", post(mock_openai_chat))
        .with_state(st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), st)
}

async fn spawn_mock_anthropic() -> (String, MockLlmState) {
    let st = MockLlmState::default();
    let app = Router::new()
        .route("/messages", post(mock_anthropic_messages))
        .with_state(st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), st)
}

async fn spawn_mock_tool() -> String {
    let app = Router::new().route("/tool", post(mock_tool_endpoint));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/tool")
}

async fn create_running_task(
    store: &SqliteStore,
    caps: Vec<Capability>,
) -> (WorkflowId, TaskId, AttemptEpoch) {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    for c in caps {
        ceiling
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: c,
                expires_at: now + time::Duration::hours(1),
                revoked: false,
                bound_params: std::collections::BTreeMap::new(),
            })
            .unwrap();
    }
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".to_string(),
            name: "heal-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: ceiling.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("idem-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: ceiling,
            budget_limits: BudgetLimits::default(),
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
    let run = store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    (wf_id, task_id, run.attempt_epoch)
}

fn build_gateway(
    store: Arc<SqliteStore>,
    upstream_url: String,
    provider_name: &str,
    watchdog: Arc<VelocityWatchdog>,
) -> LlmGateway<SqliteStore> {
    let vault = Arc::new(SecretVault::new());
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig {
        rpm: 1000,
        tpm: 1_000_000,
        ..RateLimitConfig::default()
    }));
    let cfg = GatewayConfig {
        upstream_url,
        provider_name: provider_name.to_string(),
        ..GatewayConfig::default()
    };
    LlmGateway::new(store, cfg, vault, shaper, PricingTable::default())
        .unwrap()
        .with_watchdog(watchdog)
}

#[tokio::test]
async fn tier1_soft_nudge_breaks_monologue_and_records_loop_recovered() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("t1.db"), false)
            .await
            .unwrap(),
    );
    let (url, _mock) = spawn_mock_openai("monologue_then_pivot").await;
    let wd = Arc::new(
        VelocityWatchdog::new(WatchdogConfig::default())
            .with_self_healing(SelfHealingConfig::default()),
    );
    let gw = build_gateway(store.clone(), url, "openai", wd);
    let (_wf_id, task_id, epoch) = create_running_task(
        &store,
        vec![Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap()],
    )
    .await;

    // 3 consecutive monologue turns -> 3rd triggers Tier 1 nudge
    for i in 1..=3 {
        let resp = gw
            .chat_completions(LlmProxyRequest {
                task_id,
                attempt_epoch: epoch,
                step_key: None,
                priority: TaskPriority::Normal,
                body: json!({
                    "model": "gpt-4o-mini",
                    "messages": [{ "role": "user", "content": format!("step {i}") }]
                }),
            })
            .await
            .unwrap();
        if i == 3 {
            assert_eq!(resp.healing_tier, Some(1));
        }
    }

    // Turn 4: gateway injects <system-reminder>, mock emits tool_calls -> LoopRecovered!
    let turn4 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: epoch,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "step 4" }]
            }),
        })
        .await
        .unwrap();
    assert!(turn4.steered);
    assert_eq!(turn4.healing_tier, Some(1));

    let events = store.list_events_for_task(task_id).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == orbit_core::EventKind::LoopHealingTriggered));
    assert!(events
        .iter()
        .any(|e| e.kind == orbit_core::EventKind::LoopRecovered));
    assert_eq!(
        store.get_task(task_id).await.unwrap().unwrap().record.state,
        TaskState::Running
    );
}

#[tokio::test]
async fn tier2_selective_tool_suppression_and_truncation_auto_boost() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("t2.db"), false)
            .await
            .unwrap(),
    );
    let tool_url = spawn_mock_tool().await;
    let wd = Arc::new(
        VelocityWatchdog::new(WatchdogConfig {
            max_identical_calls: 10,
            ..WatchdogConfig::default()
        })
        .with_self_healing(SelfHealingConfig::default()),
    );
    let tool_gw = ToolGateway::new(
        store.clone(),
        Arc::new(LocalArtifactStore::new(tmp.path())),
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap()
    .with_watchdog(wd.clone());

    let now = OffsetDateTime::now_utc();
    let schema = json!({ "type": "object" });
    let digest = compute_tool_definition_digest("fs_probe", "probe", &schema).unwrap();
    let tool_id = orbit_core::ToolId::from_uuid(Uuid::new_v4());
    store
        .register_tool(&ToolSpec {
            tool_id,
            name: "fs_probe".to_string(),
            kind: ToolKind::Http,
            description: "probe".to_string(),
            input_schema_json: schema.to_string(),
            pinned_definition_digest: digest,
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(tool_url.clone()),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5_000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let (_wf_id, task_id, epoch) = create_running_task(
        &store,
        vec![
            Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
            Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        ],
    )
    .await;

    // 4 identical failing calls: 1-2 grace, 3 Tier 1, 4 Tier 2 SuppressSignatureAndNudge
    for _ in 0..4 {
        let err = tool_gw
            .invoke_tool(ToolInvokeInput {
                task_id,
                attempt_epoch: epoch,
                req: InvokeToolRequest {
                    tool_name: "fs_probe".to_string(),
                    step_key: None,
                    idempotency_key: None,
                    arguments: json!({ "fail": true, "endpoint": tool_url }),
                    approved_taint_override: false,
                    release_token: None,
                    observed_definition_digest: None,
                },
            })
            .await
            .unwrap_err();
        assert!(matches!(err, GatewayError::Upstream { .. }));
    }

    // 5th call with SAME failing args is selectively blocked with ActionSignatureSuppressed!
    let blocked = tool_gw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: epoch,
            req: InvokeToolRequest {
                tool_name: "fs_probe".to_string(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({ "fail": true, "endpoint": tool_url }),
                approved_taint_override: false,
                release_token: None,
                observed_definition_digest: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        blocked,
        GatewayError::ActionSignatureSuppressed { .. }
    ));

    // Call with DIFFERENT args executes immediately and succeeds!
    let ok = tool_gw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: epoch,
            req: InvokeToolRequest {
                tool_name: "fs_probe".to_string(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({ "fail": false, "endpoint": tool_url }),
                approved_taint_override: false,
                release_token: None,
                observed_definition_digest: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(ok.output["ok"], json!(true));

    // Part B: Truncation Auto-Boost
    let (llm_url, _llm_mock) = spawn_mock_openai("truncate_until_boosted").await;
    let wd2 = Arc::new(
        VelocityWatchdog::new(WatchdogConfig::default())
            .with_self_healing(SelfHealingConfig::default()),
    );
    let llm_gw = build_gateway(store.clone(), llm_url, "openai", wd2);
    let (_wf2, task2, epoch2) = create_running_task(
        &store,
        vec![Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap()],
    )
    .await;

    let _t1 = llm_gw
        .chat_completions(LlmProxyRequest {
            task_id: task2,
            attempt_epoch: epoch2,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "max_tokens": 512,
                "messages": [{ "role": "user", "content": "write long 1" }]
            }),
        })
        .await
        .unwrap();

    // 2nd truncated turn automatically retries once with boosted max_tokens=1024!
    let t2 = llm_gw
        .chat_completions(LlmProxyRequest {
            task_id: task2,
            attempt_epoch: epoch2,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "max_tokens": 512,
                "messages": [{ "role": "user", "content": "write long 2" }]
            }),
        })
        .await
        .unwrap();
    assert_eq!(t2.healing_tier, Some(2));
    assert!(t2.steered);
    assert_eq!(
        t2.body["choices"][0]["message"]["content"],
        json!("completed after boost!")
    );
}

#[tokio::test]
async fn tier3_cross_provider_fresh_eyes_and_tier4_pause() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("t34.db"), false)
            .await
            .unwrap(),
    );
    let (groq_url, groq_mock) = spawn_mock_openai("stubborn_monologue").await;
    let (nvidia_url, nvidia_mock) = spawn_mock_openai("monologue_then_pivot").await;
    let now = OffsetDateTime::now_utc();

    for (pid, url) in [("groq", &groq_url), ("nvidia", &nvidia_url)] {
        store
            .upsert_provider(
                &TenantId::default(),
                &ProviderSpec {
                    provider_id: pid.to_string(),
                    display_name: pid.to_string(),
                    protocol: ProviderProtocol::OpenAiCompatible,
                    base_url: url.clone(),
                    env_api_key_names: vec![],
                    secret_prefixes: vec![],
                    auth_scheme: ProviderAuthScheme::None,
                    default_headers: BTreeMap::new(),
                    quirks: ProviderQuirks::default(),
                    default_rpm: Some(1000),
                    default_tpm: Some(1_000_000),
                    enabled: true,
                    builtin: false,
                },
                now,
            )
            .await
            .unwrap();
    }
    for (mid, prov) in [("groq-m", "groq"), ("nvidia-m", "nvidia")] {
        store
            .register_model(
                &ModelSpec {
                    model_id: mid.to_string(),
                    upstream_model_id: None,
                    provider: prov.to_string(),
                    display_name: mid.to_string(),
                    capabilities: vec![ModelCapability::Reasoning],
                    context_window_tokens: 32_000,
                    cost_tier: ModelCostTier::Standard,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 200,
                    expected_latency_ms: 50,
                    health: ModelHealthStatus::Healthy,
                    enabled: true,
                },
                now,
            )
            .await
            .unwrap();
    }

    let wd = Arc::new(
        VelocityWatchdog::new(WatchdogConfig::default())
            .with_self_healing(SelfHealingConfig::default()),
    );
    let gw = build_gateway(store.clone(), groq_url.clone(), "groq", wd);
    let (_wf_id, task_id, epoch) = create_running_task(
        &store,
        vec![Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap()],
    )
    .await;

    // 5 stubborn monologue turns on groq -> Tier 1 (turn 3), Tier 2 (turn 4), Tier 3 (turn 5)
    for i in 1..=5 {
        let _ = gw
            .chat_completions(LlmProxyRequest {
                task_id,
                attempt_epoch: epoch,
                step_key: None,
                priority: TaskPriority::Normal,
                body: json!({
                    "model": "groq-m",
                    "messages": [{ "role": "user", "content": format!("stubborn {i}") }]
                }),
            })
            .await
            .unwrap();
    }
    assert_eq!(groq_mock.calls.load(Ordering::SeqCst), 5);

    // Turn 6: Tier 3 CrossProviderFreshEyes routes away from groq to nvidia-m!
    let fresh = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: epoch,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "groq-m",
                "messages": [{ "role": "user", "content": "stubborn 6" }]
            }),
        })
        .await
        .unwrap();
    assert_eq!(fresh.healing_tier, Some(3));
    assert!(fresh.steered);
    assert_eq!(fresh.selected_model, "nvidia-m");
    assert_eq!(nvidia_mock.calls.load(Ordering::SeqCst), 1);

    // Part B: Tier 4 Pause on hopeless agent
    let wd_hopeless = Arc::new(
        VelocityWatchdog::new(WatchdogConfig::default()).with_self_healing(SelfHealingConfig {
            max_total_interventions: 1,
            ..SelfHealingConfig::default()
        }),
    );
    let gw_hopeless = build_gateway(store.clone(), groq_url, "groq", wd_hopeless);
    let (_wf2, task2, epoch2) = create_running_task(
        &store,
        vec![Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap()],
    )
    .await;

    for i in 1..=3 {
        let _ = gw_hopeless
            .chat_completions(LlmProxyRequest {
                task_id: task2,
                attempt_epoch: epoch2,
                step_key: None,
                priority: TaskPriority::Normal,
                body: json!({
                    "model": "groq-m",
                    "messages": [{ "role": "user", "content": format!("hopeless {i}") }]
                }),
            })
            .await
            .unwrap();
    }
    let err = gw_hopeless
        .chat_completions(LlmProxyRequest {
            task_id: task2,
            attempt_epoch: epoch2,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "groq-m",
                "messages": [{ "role": "user", "content": "hopeless 4" }]
            }),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        GatewayError::Core(CoreError::VelocityWatchdogTripped { .. })
    ));
    assert_eq!(
        store.get_task(task2).await.unwrap().unwrap().record.state,
        TaskState::Paused
    );
}

#[tokio::test]
async fn durable_steering_inbox_injects_once_for_openai_and_anthropic_and_replay_is_zero_network() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("steer.db"), false)
            .await
            .unwrap(),
    );
    let (oai_url, oai_mock) = spawn_mock_openai("ok").await;
    let (anth_url, anth_mock) = spawn_mock_anthropic().await;
    let now = OffsetDateTime::now_utc();

    store
        .upsert_provider(
            &TenantId::default(),
            &ProviderSpec {
                provider_id: "anthropic".to_string(),
                display_name: "Anthropic".to_string(),
                protocol: ProviderProtocol::AnthropicMessages,
                base_url: anth_url,
                env_api_key_names: vec![],
                secret_prefixes: vec![],
                auth_scheme: ProviderAuthScheme::None,
                default_headers: BTreeMap::new(),
                quirks: ProviderQuirks::default(),
                default_rpm: Some(1000),
                default_tpm: Some(1_000_000),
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
                model_id: "claude-sonnet-4".to_string(),
                upstream_model_id: None,
                provider: "anthropic".to_string(),
                display_name: "Claude".to_string(),
                capabilities: vec![ModelCapability::Reasoning],
                context_window_tokens: 100_000,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 100,
                output_nano_usd_per_token: 200,
                expected_latency_ms: 50,
                health: ModelHealthStatus::Healthy,
                enabled: true,
            },
            now,
        )
        .await
        .unwrap();

    let wd = Arc::new(VelocityWatchdog::new(WatchdogConfig::default()));
    let gw = build_gateway(store.clone(), oai_url, "openai", wd);
    let (_wf_id, task_id, epoch) = create_running_task(
        &store,
        vec![Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap()],
    )
    .await;

    // 1. OpenAI steering directive consumed once
    store
        .enqueue_steering_directive(CreateSteeringDirectiveParams {
            tenant_id: TenantId::default(),
            task_id,
            source: "human".to_string(),
            actor: "lead-eng".to_string(),
            message: "Use ripgrep instead of find".to_string(),
            persistent: false,
            now,
        })
        .await
        .unwrap();

    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: epoch,
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "hello" }]
            }),
        })
        .await
        .unwrap();
    assert!(r1.steered);
    let oai_body = oai_mock.bodies.lock().unwrap()[0].to_string();
    assert!(oai_body.contains("Use ripgrep instead of find"));

    // Next turn has NO re-injection
    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: epoch,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "next turn" }]
            }),
        })
        .await
        .unwrap();
    assert!(!r2.steered);

    // 2. Anthropic steering directive consumed & translated cleanly
    store
        .enqueue_steering_directive(CreateSteeringDirectiveParams {
            tenant_id: TenantId::default(),
            task_id,
            source: "human".to_string(),
            actor: "lead-eng".to_string(),
            message: "Switch to JSON output".to_string(),
            persistent: false,
            now,
        })
        .await
        .unwrap();
    let r3 = gw
        .chat_completions(LlmProxyRequest {
            task_id,
            attempt_epoch: epoch,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "claude-sonnet-4",
                "messages": [{ "role": "user", "content": "summarize" }]
            }),
        })
        .await
        .unwrap();
    assert!(r3.steered);
    let anth_body = anth_mock.bodies.lock().unwrap()[0].to_string();
    assert!(anth_body.contains("Switch to JSON output"));

    // 3. Zero-Network Replay Purity even if a new pending directive exists!
    store
        .enqueue_steering_directive(CreateSteeringDirectiveParams {
            tenant_id: TenantId::default(),
            task_id,
            source: "human".to_string(),
            actor: "lead-eng".to_string(),
            message: "Should NOT be consumed during replay".to_string(),
            persistent: false,
            now,
        })
        .await
        .unwrap();

    let replay_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id: replay_id,
            source_task_id: task_id,
            mode: ExecutionMode::RecordedReplay,
            fork_after_step: None,
            input_override: None,
            idempotency_key: IdempotencyKey::new(format!("replay-{replay_id}")).unwrap(),
            request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(replay_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let rep_run = store
        .transition_task(replay_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let calls_before = oai_mock.calls.load(Ordering::SeqCst);
    let rep_resp = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_id,
            attempt_epoch: rep_run.attempt_epoch,
            step_key: Some(StepKey::new("step_1").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "hello" }]
            }),
        })
        .await
        .unwrap();
    assert!(rep_resp.replayed);
    assert!(!rep_resp.steered);
    assert_eq!(oai_mock.calls.load(Ordering::SeqCst), calls_before);
}
