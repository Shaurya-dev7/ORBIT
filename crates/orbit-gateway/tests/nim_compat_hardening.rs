//! Unit and local `$0` integration tests for NVIDIA NIM Full-Compatibility Hardening.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, GrantId, IdempotencyKey, ModelCapability, ModelCostTier,
    ModelHealthStatus, ModelSpec, PlannerConfig, RoutingMode, TaskId, TaskPriority,
    TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::proxy::sanitize_upstream_body;
use orbit_gateway::{
    extract_llm_json_str, GatewayConfig, LlmGateway, LlmProxyRequest, PlanningEngine, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{CapabilityGrantDto, CreatePlanRequest};
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use serde_json::json;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

fn test_now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn future_exp(now: OffsetDateTime) -> OffsetDateTime {
    now + TimeDuration::hours(24)
}

#[test]
fn sanitize_upstream_body_strips_orbit_fields_forces_non_streaming_and_clamps_nvidia_temp() {
    let mut nvidia_body = json!({
        "model": "nvidia/nemotron-3.5-lightning-30b-a3b",
        "messages": [{"role": "user", "content": "hi"}],
        "temperature": 0.0,
        "max_tokens": 512,
        "top_p": 0.9,
        "seed": 42,
        "reasoning_effort": "medium",
        "chat_template_kwargs": {"enable_thinking": false},
        "tools": [],
        "tool_choice": "auto",
        "response_format": {"type": "json_object"},
        "routing_policy": {"mode": "fixed", "model_id": "nvidia/nemotron-3.5-lightning-30b-a3b"},
        "cache_policy": {"enabled": true},
        "orbit_debug": true,
        "orbit_trace": "abc"
    });

    sanitize_upstream_body(
        &mut nvidia_body,
        "https://integrate.api.nvidia.com/v1",
        false,
    );

    let obj = nvidia_body.as_object().expect("json object");
    assert_eq!(obj.get("stream"), Some(&json!(false)));
    assert_eq!(obj.get("temperature"), Some(&json!(0.01)));
    assert!(!obj.contains_key("routing_policy"));
    assert!(!obj.contains_key("cache_policy"));
    assert!(!obj.contains_key("orbit_debug"));
    assert!(!obj.contains_key("orbit_trace"));

    // Preserved OpenAI/NIM passthrough fields
    for kept in [
        "max_tokens",
        "top_p",
        "seed",
        "reasoning_effort",
        "chat_template_kwargs",
        "tools",
        "tool_choice",
        "response_format",
    ] {
        assert!(obj.contains_key(kept), "expected '{kept}' preserved");
    }

    // Generic OpenAI URL leaves temperature 0.0 unchanged unless clamp_zero_temp=true
    let mut openai_body = json!({
        "model": "gpt-4o-mini",
        "temperature": 0.0,
        "stream": true
    });
    sanitize_upstream_body(&mut openai_body, "https://api.openai.com/v1", false);
    assert_eq!(openai_body.get("temperature"), Some(&json!(0.0)));
    assert_eq!(openai_body.get("stream"), Some(&json!(true)));
}

#[test]
fn reasoning_json_extraction_handles_think_prose_fences_and_null_content() {
    let wrapped = json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {
                "content": "<think>\nLet me analyze step by step.\n{bad draft}\n</think>\nSure! Here is the JSON:\n```json\n{\"passed\": true, \"score\": 96, \"reason\": \"all invariants hold\"}\n```\nHope that helps!"
            }
        }]
    });
    let extracted = extract_llm_json_str(&wrapped).expect("extracts balanced json");
    let parsed: serde_json::Value = serde_json::from_str(&extracted).expect("valid json");
    assert_eq!(parsed["passed"], json!(true));
    assert_eq!(parsed["score"], json!(96));

    let null_reasoning = json!({
        "choices": [{
            "finish_reason": "length",
            "message": {
                "content": null,
                "reasoning_content": "still thinking about tokens..."
            }
        }]
    });
    let err = extract_llm_json_str(&null_reasoning).unwrap_err();
    assert!(err.contains("null"), "unexpected err: {err}");
    assert!(
        err.contains("finish_reason=length"),
        "unexpected err: {err}"
    );
    assert!(
        err.contains("reasoning_content=present"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn registered_model_pricing_overrides_static_and_planner_retries_on_length() {
    type MockState = (Arc<Mutex<Vec<serde_json::Value>>>, Arc<AtomicUsize>, Uuid);

    let captured_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let call_counter = Arc::new(AtomicUsize::new(0));
    let agent_uuid = Uuid::new_v4();

    let state_bodies = Arc::clone(&captured_bodies);
    let state_calls = Arc::clone(&call_counter);
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                move |State((bodies, counter, aid)): State<MockState>,
                      Json(body): Json<serde_json::Value>| async move {
                    bodies.lock().expect("lock").push(body.clone());
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    let model = body
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    if model == "nvidia/nemotron-3-ultra-550b-a55b" && n == 1 {
                        // First planner attempt hits finish_reason=length with null content
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": "len-1",
                                "choices": [{
                                    "finish_reason": "length",
                                    "message": {
                                        "content": null,
                                        "reasoning_content": "ran out of thinking budget"
                                    }
                                }],
                                "usage": {"prompt_tokens": 50, "completion_tokens": 4096}
                            })),
                        );
                    }
                    let plan_json = json!({
                        "tasks": [{
                            "node_key": "step_a",
                            "agent_id": aid.to_string(),
                            "description": "Execute step A",
                            "input": {},
                            "depends_on": [],
                            "required_capabilities": [],
                            "priority": "normal",
                            "estimated_cost_nano_usd": 1000,
                            "acceptance_criteria": ["ok"]
                        }],
                        "failure_policy": "fail_fast",
                        "supervision_policy": {"kind": "isolate_failed_branch"}
                    });
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "ok-1",
                            "choices": [{
                                "finish_reason": "stop",
                                "message": {
                                    "content": format!("<think>plan check</think>\n```json\n{}\n```", plan_json)
                                }
                            }],
                            "usage": {"prompt_tokens": 100, "completion_tokens": 50}
                        })),
                    )
                },
            ),
        )
        .with_state((state_bodies, state_calls, agent_uuid));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("nim_hardening.db"), false)
            .await
            .expect("sqlite"),
    );

    let now = test_now();
    // Register custom NIM models with exact per-token pricing
    store
        .register_model(
            &ModelSpec {
                model_id: "nvidia/nemotron-3.5-lightning-30b-a3b".to_string(),
                provider: "nvidia".to_string(),
                display_name: "Lightning 30B".to_string(),
                capabilities: vec![
                    ModelCapability::FastCheap,
                    ModelCapability::StructuredOutput,
                ],
                context_window_tokens: 131_072,
                cost_tier: ModelCostTier::Economy,
                input_nano_usd_per_token: 60,
                output_nano_usd_per_token: 160,
                expected_latency_ms: 80,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            now,
        )
        .await
        .expect("register lightning");
    store
        .register_model(
            &ModelSpec {
                model_id: "nvidia/nemotron-3-ultra-550b-a55b".to_string(),
                provider: "nvidia".to_string(),
                display_name: "Nemotron Ultra 550B".to_string(),
                capabilities: vec![
                    ModelCapability::Reasoning,
                    ModelCapability::StructuredOutput,
                ],
                context_window_tokens: 131_072,
                cost_tier: ModelCostTier::Premium,
                input_nano_usd_per_token: 500,
                output_nano_usd_per_token: 2200,
                expected_latency_ms: 400,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: None,
            },
            now,
        )
        .await
        .expect("register ultra");
    let mut nv_spec = orbit_core::builtin_provider_presets()
        .into_iter()
        .find(|p| p.provider_id == "nvidia")
        .unwrap();
    nv_spec.base_url = format!("http://{addr}/v1");
    store
        .upsert_provider(&orbit_core::TenantId::default_tenant(), &nv_spec, now)
        .await
        .expect("override nvidia mock url");

    let mut ceiling = CapabilitySet::new();
    let mut ceiling_dtos = Vec::new();
    for m in [
        "nvidia/nemotron-3.5-lightning-30b-a3b",
        "nvidia/nemotron-3-ultra-550b-a55b",
    ] {
        let gid = GrantId::from_uuid(Uuid::new_v4());
        let cap = Capability::llm(m, WildcardPolicy::Deny).expect("cap");
        let exp = future_exp(now);
        ceiling
            .insert(CapabilityGrant {
                id: gid,
                capability: cap.clone(),
                expires_at: exp,
                revoked: false,
                bound_params: std::collections::BTreeMap::new(),
            })
            .expect("insert cap");
        ceiling_dtos.push(CapabilityGrantDto {
            grant_id: gid,
            capability: cap,
            expires_at: exp,
            bound_params: std::collections::BTreeMap::new(),
        });
    }

    let aid = AgentId::from_uuid(agent_uuid);
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".to_string(),
            name: "test-worker".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "ok".to_string(),
            capability_ceiling: ceiling.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .expect("register agent");

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: format!("http://{addr}/v1"),
                provider_name: "nvidia".to_string(),
                ..Default::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gw"),
    );

    // 1. Direct model call (no routing_policy) uses registered custom pricing: 100*60 + 50*160 = 14_000 nano-USD
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .expect("ensure_workflow");
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf_id,
            agent_id: aid,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("direct-pricing-check").expect("key"),
            request_digest: ContentDigest::new("a".repeat(64)).expect("digest"),
            input_json: json!({}),
            requested_caps: ceiling.clone(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .expect("submit");
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .expect("admit");
    store
        .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .expect("dispatch");

    let direct_resp = gw
        .chat_completions(LlmProxyRequest {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "nvidia/nemotron-3.5-lightning-30b-a3b",
                "messages": [{"role": "user", "content": "hi"}],
                "temperature": 0.0,
                "orbit_extra": "strip_me"
            }),
        })
        .await
        .expect("direct chat_completions");
    assert_eq!(direct_resp.cost_nano_usd.as_u64(), 14_000);

    // 2. Planner retries once with doubled max_tokens when finish_reason == "length"
    let engine = PlanningEngine::new(Arc::clone(&store), Arc::clone(&gw));
    let outcome = engine
        .create_plan(
            CreatePlanRequest {
                workflow_id: Some(WorkflowId::from_uuid(Uuid::new_v4())),
                goal: "Run step A".to_string(),
                planner_config: PlannerConfig {
                    routing_mode: RoutingMode::Fixed {
                        model_id: "nvidia/nemotron-3-ultra-550b-a55b".to_string(),
                    },
                    ..Default::default()
                },
                capability_ceiling: ceiling_dtos,
                available_agent_ids: Some(vec![aid]),
                auto_execute: false,
            },
            now,
        )
        .await
        .expect("planner should succeed on retry");
    assert_eq!(outcome.plan.tasks.len(), 1);

    let bodies = captured_bodies.lock().expect("lock");
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0].get("stream"), Some(&json!(false)));
    assert!(!bodies[0].as_object().unwrap().contains_key("orbit_extra"));
    assert_eq!(bodies[1].get("max_tokens"), Some(&json!(4096)));
    assert_eq!(bodies[2].get("max_tokens"), Some(&json!(8192)));
}

#[test]
fn planner_prompt_guides_required_capabilities_and_disables_thinking_for_nvidia() {
    let prompt = orbit_gateway::planner::PLANNER_SYSTEM_PROMPT;
    assert!(prompt.contains("\"required_capabilities\": []"));
    assert!(prompt.contains("tagged Capability JSON object"));
    assert!(prompt.contains("NEVER bare strings"));

    assert!(orbit_gateway::proxy::should_disable_thinking_for_url(
        "https://integrate.api.nvidia.com/v1"
    ));
    assert!(!orbit_gateway::proxy::should_disable_thinking_for_url(
        "https://api.openai.com/v1"
    ));
}
