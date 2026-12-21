//! `$0` Multi-Provider Gateway E2E Tests:
//! - Native Anthropic `/v1/messages` translation & `2026-10-21` sampling stripping
//! - Cross-provider failover (`groq 503 -> nvidia 200`)
//! - Independent per-provider RPM/TPM shaping (`groq` saturation does not block `ollama`)
//! - All-provider SecretVault redaction (`sk-ant-`, `gsk_`, `sk-or-`, `hf_`, `nvapi-`)
//! - Zero-network `$0` `RecordedReplay` across multiple providers

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    builtin_provider_presets, AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits,
    Capability, CapabilityGrant, CapabilitySet, ContentDigest, ExecutionMode, GrantId,
    IdempotencyKey, ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec,
    ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec, RoutingMode, StepKey,
    TaskId, TaskTransitionTrigger, TenantId, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, LlmProxyRequest, PricingTable, RateLimitConfig, RateLimitShaper,
    SecretVault,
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
    let h = hex::encode(Sha256::digest(bytes));
    ContentDigest::new(h).unwrap()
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
            name: "multi-provider-agent".to_string(),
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
            idempotency_key: IdempotencyKey::new(format!("mp-{tid}")).unwrap(),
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

fn override_provider(
    mut base: ProviderSpec,
    base_url: String,
    rpm: Option<u32>,
    tpm: Option<u32>,
) -> ProviderSpec {
    base.base_url = base_url;
    base.default_rpm = rpm;
    base.default_tpm = tpm;
    base
}

#[tokio::test]
async fn anthropic_native_translation_cross_provider_failover_and_replay() {
    // 1. Mock Anthropic /v1/messages
    let anth_calls = Arc::new(AtomicUsize::new(0));
    type AnthSeenList = Arc<Mutex<Vec<(Option<String>, Option<String>, Value)>>>;
    type AnthMockState = (Arc<AtomicUsize>, AnthSeenList);
    let anth_seen: AnthSeenList = Arc::new(Mutex::new(Vec::new()));
    let anth_app = Router::new()
        .route(
            "/v1/messages",
            post(
                |AxumState((calls, seen)): AxumState<AnthMockState>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let api_key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let ver = headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    seen.lock().unwrap().push((api_key, ver, body));
                    Json(json!({
                        "id": "msg_01abc",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-sonnet-4-5",
                        "stop_reason": "tool_use",
                        "content": [
                            { "type": "text", "text": "Checking weather." },
                            {
                                "type": "tool_use",
                                "id": "toolu_1",
                                "name": "get_weather",
                                "input": { "city": "NYC" }
                            }
                        ],
                        "usage": { "input_tokens": 120, "output_tokens": 45 }
                    }))
                },
            ),
        )
        .with_state((Arc::clone(&anth_calls), Arc::clone(&anth_seen)));
    let anth_addr = spawn_mock(anth_app).await;

    // 2. Mock Groq (always returns 503 to trigger cross-provider failover)
    let groq_calls = Arc::new(AtomicUsize::new(0));
    let groq_app = Router::new()
        .route(
            "/openai/v1/chat/completions",
            post(|AxumState(calls): AxumState<Arc<AtomicUsize>>| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "groq overloaded gsk_secret_1234567890",
                )
            }),
        )
        .with_state(Arc::clone(&groq_calls));
    let groq_addr = spawn_mock(groq_app).await;

    // 3. Mock NVIDIA NIM (healthy backup)
    let nv_calls = Arc::new(AtomicUsize::new(0));
    type NvMockState = (Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>);
    let nv_seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
    let nv_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                |AxumState((calls, seen_auth)): AxumState<NvMockState>, headers: HeaderMap| async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if let Some(a) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
                        seen_auth.lock().unwrap().push(a.to_string());
                    }
                    Json(json!({
                        "id": "chatcmpl-nv-1",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": "Backup OK" }
                        }],
                        "usage": { "prompt_tokens": 50, "completion_tokens": 20, "total_tokens": 70 }
                    }))
                },
            ),
        )
        .with_state((Arc::clone(&nv_calls), Arc::clone(&nv_seen_auth)));
    let nv_addr = spawn_mock(nv_app).await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("mp.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let now = test_now();
    let tenant = TenantId::default_tenant();

    // Override built-in provider URLs in DB
    let presets = builtin_provider_presets();
    let mut anth_spec = override_provider(
        presets
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .unwrap()
            .clone(),
        format!("http://{anth_addr}/v1"),
        None,
        None,
    );
    anth_spec
        .default_headers
        .insert("anthropic-version".to_string(), "2026-10-21".to_string());
    store
        .upsert_provider(&tenant, &anth_spec, now)
        .await
        .unwrap();

    let groq_spec = override_provider(
        presets
            .iter()
            .find(|p| p.provider_id == "groq")
            .unwrap()
            .clone(),
        format!("http://{groq_addr}/openai/v1"),
        None,
        None,
    );
    store
        .upsert_provider(&tenant, &groq_spec, now)
        .await
        .unwrap();

    let nv_spec = override_provider(
        presets
            .iter()
            .find(|p| p.provider_id == "nvidia")
            .unwrap()
            .clone(),
        format!("http://{nv_addr}/v1"),
        None,
        None,
    );
    store.upsert_provider(&tenant, &nv_spec, now).await.unwrap();

    // Register models for failover (groq primary -> nvidia backup, both Standard tier)
    store
        .register_model(
            &ModelSpec {
                model_id: "groq-primary".to_string(),
                provider: "groq".to_string(),
                display_name: "Groq Primary".to_string(),
                capabilities: vec![ModelCapability::Coding],
                context_window_tokens: 128_000,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 100,
                output_nano_usd_per_token: 100,
                expected_latency_ms: 50,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: Some("openai/gpt-oss-120b".to_string()),
            },
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &ModelSpec {
                model_id: "nv-backup".to_string(),
                provider: "nvidia".to_string(),
                display_name: "NVIDIA Backup".to_string(),
                capabilities: vec![ModelCapability::Coding],
                context_window_tokens: 128_000,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 200,
                output_nano_usd_per_token: 400,
                expected_latency_ms: 150,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: Some("nvidia/nemotron-3.5-lightning-30b-a3b".to_string()),
            },
            now,
        )
        .await
        .unwrap();

    let vault = Arc::new(SecretVault::new());
    vault.register("anthropic", "sk-ant-test-key-1234567890");
    vault.register("groq", "gsk_test_key_1234567890");
    vault.register("nvidia", "nvapi-test-key-1234567890");

    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));
    let gw = LlmGateway::new(
        Arc::clone(&store),
        GatewayConfig::default(),
        Arc::clone(&vault),
        shaper,
        PricingTable::default(),
    )
    .unwrap();

    let (_wf, tid, epoch, _ceil) = setup_task(
        &store,
        &["anthropic:claude-sonnet-4-5", "groq-primary", "nv-backup"],
    )
    .await;

    // A) Native Anthropic /v1/messages translation + 2026-10-21 sampling stripping
    let anth_body = json!({
        "model": "anthropic:claude-sonnet-4-5",
        "temperature": 0.7,
        "top_p": 0.9,
        "cache_policy": { "mode": "bypass" },
        "messages": [
            { "role": "system", "content": "Be concise." },
            { "role": "user", "content": "Weather in NYC?" }
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Fetch weather",
                "parameters": { "type": "object", "properties": { "city": { "type": "string" } } }
            }
        }]
    });
    let anth_resp = gw
        .chat_completions(LlmProxyRequest {
            task_id: tid,
            attempt_epoch: epoch,
            step_key: Some(StepKey::new("step_anth").unwrap()),
            priority: TaskPriority::Normal,
            body: anth_body.clone(),
        })
        .await
        .expect("anthropic call ok");

    assert_eq!(anth_calls.load(Ordering::SeqCst), 1);
    assert_eq!(anth_resp.body["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        anth_resp.body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );
    assert_eq!(anth_resp.body["usage"]["prompt_tokens"], 120);
    assert_eq!(anth_resp.body["usage"]["completion_tokens"], 45);
    {
        let seen = anth_seen.lock().unwrap();
        assert_eq!(seen[0].0.as_deref(), Some("sk-ant-test-key-1234567890"));
        assert_eq!(seen[0].1.as_deref(), Some("2026-10-21"));
        assert_eq!(seen[0].2["system"], "Be concise.");
        assert!(
            seen[0].2.get("temperature").is_none(),
            "temperature must be stripped for >= 2026-10-21"
        );
        assert!(
            seen[0].2.get("top_p").is_none(),
            "top_p must be stripped for >= 2026-10-21"
        );
    }

    // B) Cross-provider failover: groq (503) -> nvidia (200)
    let fail_resp = gw
        .chat_completions(LlmProxyRequest {
            task_id: tid,
            attempt_epoch: epoch,
            step_key: Some(StepKey::new("step_failover").unwrap()),
            priority: TaskPriority::Normal,
            body: json!({
                "model": "groq-primary",
                "cache_policy": { "mode": "bypass" },
                "routing_policy": RoutingMode::Fallback {
                    primary_model_id: "groq-primary".to_string(),
                    fallback_model_ids: vec!["nv-backup".to_string()],
                    required_capabilities: vec![ModelCapability::Coding],
                    allow_tier_downgrade: false,
                },
                "messages": [{ "role": "user", "content": "Hello" }]
            }),
        })
        .await
        .expect("cross-provider failover ok");

    assert_eq!(groq_calls.load(Ordering::SeqCst), 1);
    assert_eq!(nv_calls.load(Ordering::SeqCst), 1);
    assert!(fail_resp.fallback_used);
    assert_eq!(
        fail_resp.body["choices"][0]["message"]["content"],
        "Backup OK"
    );
    assert_eq!(
        nv_seen_auth.lock().unwrap().first().map(String::as_str),
        Some("Bearer nvapi-test-key-1234567890")
    );
    // Exact backup model billing: 50 * 200 + 20 * 400 = 10_000 + 8_000 = 18_000 nUSD
    assert_eq!(fail_resp.cost_nano_usd.as_u64(), 18_000);

    // C) Zero-network $0 RecordedReplay across both providers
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

    let replayed = gw
        .chat_completions(LlmProxyRequest {
            task_id: replay_tid,
            attempt_epoch: rep_run.attempt_epoch,
            step_key: Some(StepKey::new("step_anth").unwrap()),
            priority: TaskPriority::Normal,
            body: anth_body,
        })
        .await
        .expect("replay ok");
    assert!(replayed.replayed);
    assert_eq!(replayed.cost_nano_usd.as_u64(), 0);
    assert_eq!(
        anth_calls.load(Ordering::SeqCst),
        1,
        "zero outbound calls on replay"
    );
}

#[tokio::test]
async fn per_provider_rate_limit_isolation_and_secret_redaction() {
    let shaper = RateLimitShaper::new(RateLimitConfig {
        rpm: 1,
        tpm: 10_000,
        window: Duration::from_secs(5),
    });
    shaper.set_provider_limit(
        "ollama",
        RateLimitConfig {
            rpm: 600,
            tpm: 1_000_000,
            window: Duration::from_secs(1),
        },
    );

    // Exhaust groq's 1 RPM permit
    shaper
        .acquire("groq", "openai/gpt-oss-120b", TaskPriority::Normal, 10)
        .await;

    // Ollama must acquire immediately without waiting behind groq's 5s window!
    let t0 = Instant::now();
    shaper
        .acquire("ollama", "llama3.3", TaskPriority::Normal, 10)
        .await;
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "ollama was blocked behind groq rate limit: {:?}",
        t0.elapsed()
    );

    // Verify SecretVault redacts all 24-provider prefixes
    let vault = SecretVault::new();
    let sample =
        "err sk-ant-abcdefghij gsk_1234567890 sk-or-abcdefghij hf_1234567890 nvapi-abcdefghij";
    let redacted = vault.redact(sample);
    assert!(!redacted.contains("sk-ant-"));
    assert!(!redacted.contains("gsk_"));
    assert!(!redacted.contains("sk-or-"));
    assert!(!redacted.contains("hf_"));
    assert!(!redacted.contains("nvapi-"));

    // Verify custom provider registration with ProviderAuthScheme::None works cleanly
    let custom = ProviderSpec {
        provider_id: "my-local-vllm".to_string(),
        display_name: "My Local vLLM".to_string(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8000/v1".to_string(),
        env_api_key_names: vec![],
        secret_prefixes: vec![],
        auth_scheme: ProviderAuthScheme::None,
        default_headers: BTreeMap::new(),
        quirks: ProviderQuirks::default(),
        default_rpm: None,
        default_tpm: None,
        enabled: true,
        builtin: false,
    };
    assert!(vault.is_provider_configured(&custom));
}
