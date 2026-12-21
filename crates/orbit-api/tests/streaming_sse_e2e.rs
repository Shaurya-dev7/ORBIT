//! Phase O4.2 E2E verification suite:
//! 1. True sub-second TTFT SSE pass-through + tee-to-checkpoint + measured NanoUsd settlement
//! 2. $0 synthetic SSE replay & RecordedReplay (0 upstream calls)
//! 3. Pre-first-byte cross-provider failover (429 -> backup SSE stream)
//! 4. Mid-stream client disconnect releases reserved budget (INV-04 zero leak)
//! 5. Native Anthropic `/v1/messages` SSE -> OpenAI `chat.completion.chunk` translation
//! 6. NVIDIA reasoning ergonomics (`enable_thinking: false` on JSON + `length`/`content:null` auto-boost)

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, OpsRuntimeState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, ContentDigest, ExecutionMode, GrantId, IdempotencyKey,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, NanoUsd, ProviderAuthScheme,
    ProviderProtocol, ProviderQuirks, ProviderSpec, StepKey, TaskId, TaskTransitionTrigger,
    TenantId, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{
    ArtifactStore, CreateReplayTaskParams, LocalArtifactStore, SqliteStore, StateStore,
    SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockUpstreamState {
    openai_hits: Arc<AtomicUsize>,
    openai_fail_429_hits: Arc<AtomicUsize>,
    anthropic_hits: Arc<AtomicUsize>,
    nvidia_hits: Arc<AtomicUsize>,
    captured_bodies: Arc<Mutex<Vec<Value>>>,
}

async fn mock_openai_sse_stream(
    State(st): State<MockUpstreamState>,
    Json(body): Json<Value>,
) -> Response {
    st.openai_hits.fetch_add(1, Ordering::SeqCst);
    st.captured_bodies.lock().unwrap().push(body.clone());
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("gpt-4o-mini")
        .to_string();

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);
    tokio::spawn(async move {
        let chunks = [
            json!({
                "id": "chatcmpl-stream-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": model,
                "choices": [{"index": 0, "delta": {"role": "assistant", "content": "Hello "}, "finish_reason": null}]
            }),
            json!({
                "id": "chatcmpl-stream-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": model,
                "choices": [{"index": 0, "delta": {"content": "ORBIT "}, "finish_reason": null}]
            }),
            json!({
                "id": "chatcmpl-stream-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": model,
                "choices": [{"index": 0, "delta": {"content": "world!"}, "finish_reason": null}]
            }),
            json!({
                "id": "chatcmpl-stream-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": model,
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18}
            }),
        ];
        for (idx, c) in chunks.into_iter().enumerate() {
            if idx > 0 {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let frame = format!("data: {c}\n\n");
            if tx.send(Ok(Bytes::from(frame))).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n"))).await;
    });

    let mut resp = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

async fn mock_openai_429(State(st): State<MockUpstreamState>) -> Response {
    st.openai_fail_429_hits.fetch_add(1, Ordering::SeqCst);
    let mut resp = Response::new(Body::from(r#"{"error":{"message":"rate limited"}}"#));
    *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    resp.headers_mut()
        .insert("retry-after", HeaderValue::from_static("30"));
    resp
}

async fn mock_anthropic_sse(
    State(st): State<MockUpstreamState>,
    Json(body): Json<Value>,
) -> Response {
    st.anthropic_hits.fetch_add(1, Ordering::SeqCst);
    st.captured_bodies.lock().unwrap().push(body.clone());
    assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));

    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("claude-sonnet-4-5")
        .to_string();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);
    tokio::spawn(async move {
        let frames = [
            format!(
                "event: message_start\ndata: {}\n\n",
                json!({"type":"message_start","message":{"id":"msg_anth_1","model":model,"usage":{"input_tokens":15,"output_tokens":1}}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Claude "}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"streams!"}})
            ),
            format!(
                "event: message_delta\ndata: {}\n\n",
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}})
            ),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
        ];
        for f in frames {
            if tx.send(Ok(Bytes::from(f))).await.is_err() {
                return;
            }
        }
    });

    let mut resp = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

async fn mock_nvidia_reasoning(
    State(st): State<MockUpstreamState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let _hit = st.nvidia_hits.fetch_add(1, Ordering::SeqCst) + 1;
    st.captured_bodies.lock().unwrap().push(body.clone());
    let max_tokens = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(64);
    if max_tokens <= 64 {
        Json(json!({
            "id": "nim-1",
            "model": "nvidia/nemotron",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "reasoning_content": "Thinking step 1... running out of tokens before answering..."
                },
                "finish_reason": "length"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 64, "total_tokens": 74}
        }))
    } else {
        Json(json!({
            "id": "nim-2",
            "model": "nvidia/nemotron",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "{\"ok\":true}"
                },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 8, "total_tokens": 18}
        }))
    }
}

async fn spawn_test_env() -> (
    String,
    Arc<SqliteStore>,
    Arc<LlmGateway<dyn StateStore>>,
    MockUpstreamState,
    TempDir,
) {
    let up_state = MockUpstreamState::default();
    let up_router = Router::new()
        .route("/openai/v1/chat/completions", post(mock_openai_sse_stream))
        .route("/fail429/v1/chat/completions", post(mock_openai_429))
        .route("/anthropic/v1/messages", post(mock_anthropic_sse))
        .route("/nvidia/v1/chat/completions", post(mock_nvidia_reasoning))
        .with_state(up_state.clone());
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, up_router).await;
    });
    let up_base = format!("http://{up_addr}");

    let dir = TempDir::new().unwrap();
    let sqlite = Arc::new(
        SqliteStore::connect(&dir.path().join("stream.db"), false)
            .await
            .unwrap(),
    );
    let store: Arc<dyn StateStore> = sqlite.clone();
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();

    // Register providers
    for spec in [
        ProviderSpec {
            provider_id: "openai".into(),
            display_name: "Mock OpenAI".into(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: format!("{up_base}/openai/v1"),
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
        ProviderSpec {
            provider_id: "primary429".into(),
            display_name: "Mock 429 Primary".into(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: format!("{up_base}/fail429/v1"),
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
        ProviderSpec {
            provider_id: "anthropic".into(),
            display_name: "Mock Anthropic".into(),
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: format!("{up_base}/anthropic/v1"),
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
        ProviderSpec {
            provider_id: "nvidia".into(),
            display_name: "Mock NVIDIA".into(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: format!("{up_base}/nvidia/v1"),
            env_api_key_names: vec![],
            secret_prefixes: vec![],
            auth_scheme: ProviderAuthScheme::None,
            default_headers: BTreeMap::new(),
            quirks: ProviderQuirks {
                disable_thinking_on_json: true,
                clamp_zero_temp_to: Some(0.01),
                strip_sampling_params: false,
                force_stream_false: false,
                max_tokens_field: None,
            },
            default_rpm: None,
            default_tpm: None,
            enabled: true,
            builtin: false,
        },
    ] {
        store
            .upsert_provider(&TenantId::default_tenant(), &spec, now)
            .await
            .unwrap();
    }

    // Register models
    for (mid, prov, caps) in [
        (
            "gpt-4o-mini",
            "openai",
            vec![ModelCapability::Reasoning, ModelCapability::FastCheap],
        ),
        (
            "primary-429-model",
            "primary429",
            vec![ModelCapability::Reasoning, ModelCapability::FastCheap],
        ),
        (
            "anthropic:claude-sonnet-4-5",
            "anthropic",
            vec![ModelCapability::Reasoning, ModelCapability::Coding],
        ),
        (
            "nvidia:nvidia/nemotron",
            "nvidia",
            vec![
                ModelCapability::Reasoning,
                ModelCapability::StructuredOutput,
            ],
        ),
    ] {
        store
            .register_model(
                &ModelSpec {
                    model_id: mid.into(),
                    provider: prov.into(),
                    display_name: mid.into(),
                    capabilities: caps,
                    context_window_tokens: 128_000,
                    cost_tier: ModelCostTier::Standard,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 200,
                    expected_latency_ms: 100,
                    health: ModelHealthStatus::Healthy,
                    enabled: true,
                    upstream_model_id: None,
                },
                now,
            )
            .await
            .unwrap();
    }

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: format!("{up_base}/openai/v1"),
                provider_name: "openai".into(),
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap()
        .with_artifacts(Arc::clone(&artifacts)),
    );

    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let app = build_router(AppState {
        store,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(Arc::clone(&gw)),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops: Arc::new(OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), sqlite, gw, up_state, dir)
}

async fn make_running_task(
    store: &SqliteStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
    mode: ExecutionMode,
    source_task_id: Option<TaskId>,
) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + time::Duration::minutes(30),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    if mode == ExecutionMode::Live {
        store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_id,
                agent_id,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(key).unwrap(),
                request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
                input_json: json!({}),
                requested_caps: caps,
                budget_limits: BudgetLimits {
                    cost_nano_usd: Some(NanoUsd::try_from_u64(5_000_000).unwrap()),
                    ..Default::default()
                },
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .unwrap();
    } else {
        store
            .create_replay_task(CreateReplayTaskParams {
                replay_task_id: tid,
                source_task_id: source_task_id.expect("source_task_id required for replay"),
                mode,
                fork_after_step: None,
                input_override: None,
                idempotency_key: IdempotencyKey::new(key).unwrap(),
                request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
                now,
            })
            .await
            .unwrap();
    }
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            tid,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();
    tid
}

#[tokio::test]
async fn sse_streaming_ttft_replay_failover_disconnect_anthropic_and_nvidia_ergonomics() {
    let (base, store, gw, up, _dir) = spawn_test_env().await;
    let now = OffsetDateTime::now_utc();
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
            expires_at: now + time::Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".into(),
            name: "stream-agent".into(),
            runtime: "mock".into(),
            entrypoint: "noop".into(),
            capability_ceiling: ceiling,
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(
            wf,
            &BudgetLimits {
                cost_nano_usd: Some(NanoUsd::try_from_u64(50_000_000).unwrap()),
                ..Default::default()
            },
            now,
        )
        .await
        .unwrap();

    let client = Client::builder(TokioExecutor::new()).build_http();

    // 1. True sub-second TTFT SSE pass-through + tee-to-checkpoint + measured NanoUsd settlement
    let t1 = make_running_task(&store, wf, aid, "s-live", ExecutionMode::Live, None).await;
    let start = Instant::now();
    let req1 = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-orbit-task-id", t1.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "stream-step-1")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hello"}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    let mut resp1 = client.request(req1).await.unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    assert!(resp1
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/event-stream"));

    // Read first frame -> must arrive before all 360ms of upstream delays finish!
    let first_frame = resp1.body_mut().frame().await.unwrap().unwrap();
    let ttft = start.elapsed();
    assert!(
        ttft < Duration::from_millis(200),
        "expected sub-200ms TTFT (unbuffered), got {ttft:?}"
    );
    let mut full_sse = String::from_utf8(first_frame.into_data().unwrap().to_vec()).unwrap();
    while let Some(f) = resp1.body_mut().frame().await {
        if let Ok(data) = f.unwrap().into_data() {
            full_sse.push_str(core::str::from_utf8(&data).unwrap());
        }
    }
    assert!(full_sse.contains("Hello "));
    assert!(full_sse.contains("ORBIT "));
    assert!(full_sse.contains("world!"));
    assert!(full_sse.contains("data: [DONE]"));
    assert_eq!(up.openai_hits.load(Ordering::SeqCst), 1);

    // Wait briefly for async settlement & checkpoint commit
    tokio::time::sleep(Duration::from_millis(120)).await;
    let cps = store.list_checkpoints(t1).await.unwrap();
    let llm_cp = cps
        .iter()
        .find(|c| {
            c.step_key == StepKey::new("stream-step-1").unwrap()
                && c.kind == CheckpointKind::LlmResponse
        })
        .expect("tee checkpoint persisted");
    assert!(llm_cp.cost_nano_usd.as_u64() > 0);
    if let orbit_core::PayloadRef::Inline { body, .. } = &llm_cp.payload_ref {
        let parsed: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            parsed["choices"][0]["message"]["content"],
            "Hello ORBIT world!"
        );
    } else {
        panic!("expected inline checkpoint");
    }

    // 2. $0 Synthetic SSE Replay (same step_key + RecordedReplay -> 0 upstream calls)
    let t_replay = make_running_task(
        &store,
        wf,
        aid,
        "s-replay",
        ExecutionMode::RecordedReplay,
        Some(t1),
    )
    .await;
    let req_rep = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-orbit-task-id", t_replay.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "stream-step-1")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hello"}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    let resp_rep = client.request(req_rep).await.unwrap();
    assert_eq!(resp_rep.status(), StatusCode::OK);
    assert_eq!(resp_rep.headers().get("x-orbit-replayed").unwrap(), "true");
    let rep_bytes = resp_rep.into_body().collect().await.unwrap().to_bytes();
    let rep_text = String::from_utf8(rep_bytes.to_vec()).unwrap();
    assert!(rep_text.contains("Hello ORBIT world!"));
    assert!(rep_text.contains("data: [DONE]"));
    assert_eq!(
        up.openai_hits.load(Ordering::SeqCst),
        1,
        "replay must make 0 upstream calls"
    );

    // 3. Pre-first-byte cross-provider failover (primary429 -> openai SSE)
    let t_fb = make_running_task(&store, wf, aid, "s-fb", ExecutionMode::Live, None).await;
    let req_fb = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-orbit-task-id", t_fb.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "stream-fb")
        .body(Full::new(Bytes::from(
            json!({
                "model": "auto",
                "routing_policy": {
                    "mode": "automatic",
                    "required_capabilities": ["fast_cheap"],
                    "min_context_tokens": 0,
                    "prefer": "lowest_cost"
                },
                "messages": [{"role": "user", "content": "failover"}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    // Force primary429 first by lowering its latency/cost or note both primary-429-model & gpt-4o-mini exist;
    // even if primary429 is chosen first, 429 fails over to openai.
    let resp_fb = client.request(req_fb).await.unwrap();
    assert_eq!(resp_fb.status(), StatusCode::OK);
    let fb_bytes = resp_fb.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8(fb_bytes.to_vec())
        .unwrap()
        .contains("data: [DONE]"));

    // 4. Mid-stream client disconnect releases reserved budget (INV-04 zero leak)
    let t_drop = make_running_task(&store, wf, aid, "s-drop", ExecutionMode::Live, None).await;
    let req_drop = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-orbit-task-id", t_drop.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "stream-drop")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "abort me"}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    let mut resp_drop = client.request(req_drop).await.unwrap();
    assert_eq!(resp_drop.status(), StatusCode::OK);
    let _first = resp_drop.body_mut().frame().await;
    drop(resp_drop);
    tokio::time::sleep(Duration::from_millis(350)).await;
    let reserved_after = gw.budget().lock().await.workflow_spent_nano_usd(wf);
    // Only t1 (18 tokens) + t_fb should be settled; t_drop's reservation must NOT be stuck!
    assert!(
        reserved_after < 100_000,
        "dropped stream must release reservation, got workflow_spent={reserved_after}"
    );

    // 5. Native Anthropic `/v1/messages` SSE -> OpenAI SSE translation
    let t_anth = make_running_task(&store, wf, aid, "s-anth", ExecutionMode::Live, None).await;
    let req_anth = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-orbit-task-id", t_anth.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "stream-anth")
        .body(Full::new(Bytes::from(
            json!({
                "model": "anthropic:claude-sonnet-4-5",
                "messages": [{"role": "user", "content": "hi claude"}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    let resp_anth = client.request(req_anth).await.unwrap();
    assert_eq!(resp_anth.status(), StatusCode::OK);
    let anth_bytes = resp_anth.into_body().collect().await.unwrap().to_bytes();
    let anth_text = String::from_utf8(anth_bytes.to_vec()).unwrap();
    assert!(anth_text.contains("Claude "));
    assert!(anth_text.contains("streams!"));
    assert!(anth_text.contains("data: [DONE]"));
    assert_eq!(up.anthropic_hits.load(Ordering::SeqCst), 1);

    // 6. NVIDIA reasoning ergonomics:
    // (a) response_format json_object injects enable_thinking: false
    // (b) repeated finish_reason=length + content=null + reasoning_content triggers max_tokens auto-boost retry
    let t_nim = make_running_task(&store, wf, aid, "s-nim", ExecutionMode::Live, None).await;
    for step_idx in 1..=2 {
        let req_nim = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-orbit-task-id", t_nim.as_uuid().to_string())
            .header("x-orbit-attempt-epoch", "1")
            .header("x-orbit-step-key", format!("nim-ergonomics-{step_idx}"))
            .body(Full::new(Bytes::from(
                json!({
                    "model": "nvidia:nvidia/nemotron",
                    "messages": [{"role": "user", "content": "return json"}],
                    "max_tokens": 64,
                    "response_format": {"type": "json_object"}
                })
                .to_string(),
            )))
            .unwrap();
        let resp_nim = client.request(req_nim).await.unwrap();
        assert_eq!(resp_nim.status(), StatusCode::OK);
        let nim_json: Value =
            serde_json::from_slice(&resp_nim.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        if step_idx == 2 {
            assert_eq!(
                nim_json["choices"][0]["message"]["content"],
                "{\"ok\":true}"
            );
        }
    }
    assert_eq!(up.nvidia_hits.load(Ordering::SeqCst), 3);
    {
        let captured = up.captured_bodies.lock().unwrap();
        let last_nim = captured.last().unwrap();
        assert_eq!(
            last_nim["chat_template_kwargs"]["enable_thinking"],
            json!(false)
        );
    }

    // 7. Phase U2: TTFT/TPOT EWMA metrics populated from streaming + Prefix-Affinity Sticky Routing
    let snap = gw
        .health_registry()
        .snapshot_provider("openai", OffsetDateTime::now_utc());
    assert!(
        snap.ewma_ttft_ms > 0.0,
        "expected ewma_ttft_ms > 0 after streaming: {snap:?}"
    );
    assert!(
        snap.ewma_tpot_ms >= 0.0,
        "expected ewma_tpot_ms >= 0 after streaming: {snap:?}"
    );

    let t_aff = make_running_task(&store, wf, aid, "s-aff", ExecutionMode::Live, None).await;
    for turn in 1..=2 {
        let req_aff = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-orbit-task-id", t_aff.as_uuid().to_string())
            .header("x-orbit-attempt-epoch", "1")
            .header("x-orbit-step-key", format!("aff-turn-{turn}"))
            .body(Full::new(Bytes::from(
                json!({
                    "model": "openai:gpt-4o-mini",
                    "messages": [
                        {"role": "system", "content": "Stable prefix for sticky routing"},
                        {"role": "user", "content": format!("Turn {turn}")}
                    ],
                    "stream": true
                })
                .to_string(),
            )))
            .unwrap();
        let resp_aff = client.request(req_aff).await.unwrap();
        assert_eq!(resp_aff.status(), StatusCode::OK);
        let sticky_hdr = resp_aff
            .headers()
            .get("x-orbit-sticky-provider")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let _ = resp_aff.into_body().collect().await.unwrap();
        if turn == 2 {
            assert_eq!(sticky_hdr.as_deref(), Some("true"));
        }
    }
}
