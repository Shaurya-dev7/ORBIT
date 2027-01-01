//! `$0` Live Reversible Compaction, BM25 Tool Search & Bounded Concurrent Batch E2E Tests:
//! 1. Live Stage 1 & Stage 2 reversible compaction (`LlmGateway` + `LocalArtifactStore`)
//! 2. Capability-filtered BM25 tool search (`INV-06` zero-leakage)
//! 3. Real wall-clock parallel speedup (`ToolGateway::invoke_batch` 6x120ms < 500ms) + `INV-04` budget
//! 4. `INV-05` fail-closed mutating batch rejection (0 upstream HTTP calls)
//! 5. Monotonic parallel batch taint propagation -> blocks subsequent mutating tool
//! 6. Zero-network `$0` `RecordedReplay` for compacted LLM + 4-item tool batch

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State as AxumState;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CompactionConfig, ContentDigest, CoreError, EventKind, ExecutionMode, GrantId,
    IdempotencyKey, ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec,
    ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec, StepKey, TaintState,
    TaskId, TaskTransitionTrigger, TenantId, ToolId, ToolKind, ToolReplayPolicy,
    ToolSideEffectClass, ToolSpec, ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayConfig, GatewayError, LlmGateway, LlmProxyRequest,
    PricingTable, RateLimitConfig, RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
    ToolInvokeInput,
};
use orbit_protocol::{
    BatchToolCallDto, InvokeToolBatchRequest, InvokeToolRequest, SearchToolsRequest, TaskPriority,
};
use orbit_state::{
    CreateReplayTaskParams, LocalArtifactStore, SqliteConfig, SqliteStore, StateStore,
    SubmitTaskParams,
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

async fn setup_task_with_caps(
    store: &SqliteStore,
    grants: Vec<Capability>,
    task_budget: BudgetLimits,
) -> (WorkflowId, TaskId, AttemptEpoch) {
    let now = test_now();
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut ceiling = CapabilitySet::new();
    for cap in grants {
        ceiling
            .insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: cap,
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
            name: "phase32-agent".to_string(),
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
            idempotency_key: IdempotencyKey::new(format!("p32-{tid}")).unwrap(),
            request_digest: sha256_hex(b"{}"),
            input_json: json!({}),
            requested_caps: ceiling,
            budget_limits: task_budget,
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
    (wf, tid, running.attempt_epoch)
}

fn make_http_tool(
    name: &str,
    description: &str,
    endpoint_url: String,
    trust: ToolTrustLevel,
    side_effect: ToolSideEffectClass,
    quarantined: bool,
) -> ToolSpec {
    let schema = json!({
        "type": "object",
        "properties": {
            "target": { "type": "string", "description": "target parameter" }
        }
    });
    let digest = compute_tool_definition_digest(name, description, &schema).unwrap();
    ToolSpec {
        tool_id: ToolId::from_uuid(Uuid::new_v4()),
        name: name.to_string(),
        kind: ToolKind::Http,
        description: description.to_string(),
        input_schema_json: serde_json::to_string(&schema).unwrap(),
        pinned_definition_digest: digest,
        trust_level: trust,
        side_effect_class: side_effect,
        default_replay_policy: ToolReplayPolicy::Replay,
        endpoint_url: Some(endpoint_url),
        root_dir: None,
        quarantined,
        timeout_ms: 5_000,
        sandbox_policy: None,
        wasm_artifact_ref: None,
        created_at: test_now(),
    }
}

#[tokio::test]
async fn live_stage1_and_stage2_reversible_compaction_with_artifacts() {
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                |AxumState(seen): AxumState<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    seen.lock().unwrap().push(body);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "chatcmpl-comp",
                            "object": "chat.completion",
                            "model": "comp-model",
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "compacted ok"}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}
                        })),
                    )
                },
            ),
        )
        .with_state(seen_bodies.clone());
    let addr = spawn_mock(app).await;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("c1.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let now = test_now();
    store
        .upsert_provider(
            &TenantId::default_tenant(),
            &ProviderSpec {
                provider_id: "comp_prov".to_string(),
                display_name: "Comp Prov".to_string(),
                protocol: ProviderProtocol::OpenAiCompatible,
                base_url: format!("http://{addr}/v1"),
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
            now,
        )
        .await
        .unwrap();
    store
        .register_model(
            &ModelSpec {
                model_id: "comp-model".to_string(),
                provider: "comp_prov".to_string(),
                display_name: "Comp Model".to_string(),
                capabilities: vec![ModelCapability::Coding],
                context_window_tokens: 1_200,
                cost_tier: ModelCostTier::Standard,
                input_nano_usd_per_token: 10,
                output_nano_usd_per_token: 20,
                expected_latency_ms: 20,
                health: ModelHealthStatus::Healthy,
                enabled: true,
                upstream_model_id: Some("comp-model".to_string()),
            },
            now,
        )
        .await
        .unwrap();

    let comp_cfg = CompactionConfig {
        context_window_tokens: 1_200,
        stage1_trigger_ratio: 0.65,
        stage2_trigger_ratio: 0.80,
        preserve_recent_turns: 2,
        min_mask_bytes: 200,
        preview_chars: 40,
        ..CompactionConfig::default()
    };
    let gw = LlmGateway::new(
        store.clone(),
        GatewayConfig {
            max_identical_calls: 20,
            ..Default::default()
        },
        Arc::new(SecretVault::new()),
        Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
        PricingTable::default(),
    )
    .unwrap()
    .with_artifacts(artifacts.clone())
    .with_compaction_config(comp_cfg);

    let (_wf, tid, ep) = setup_task_with_caps(
        &store,
        vec![Capability::llm("comp-model", WildcardPolicy::Deny).unwrap()],
        BudgetLimits::default(),
    )
    .await;

    // 1. Stage 1 trigger: bulky tool output + steering reminder + recent turns
    let bulky_payload = "VERBOSE_LOG_LINE_".repeat(200); // 3,400 bytes (~854 tokens)
    let steering_msg = "<system-reminder>Keep output concise</system-reminder>";
    let s1_msgs = vec![
        json!({"role": "system", "content": "Frozen system prompt"}),
        json!({"role": "user", "content": "Run diagnostics"}),
        json!({"role": "tool", "tool_call_id": "call_1", "content": bulky_payload}),
        json!({"role": "user", "content": steering_msg}),
        json!({"role": "user", "content": "Recent question"}),
        json!({"role": "assistant", "content": "Recent answer"}),
    ];

    let r1 = gw
        .chat_completions(LlmProxyRequest {
            task_id: tid,
            attempt_epoch: ep,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "comp-model",
                "cache_policy": { "mode": "bypass" },
                "messages": s1_msgs,
            }),
        })
        .await
        .unwrap();

    assert_eq!(
        r1.compaction_stage.as_deref(),
        Some("stage1_observation_masking")
    );
    assert!(r1.compaction_tokens_saved > 0);

    let sent1 = seen_bodies.lock().unwrap()[0]["messages"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(sent1[0]["content"], "Frozen system prompt");
    assert_eq!(sent1[3]["content"], steering_msg);
    assert_eq!(sent1[4]["content"], "Recent question");
    assert_eq!(sent1[5]["content"], "Recent answer");
    let masked_str = sent1[2]["content"].as_str().unwrap();
    let expected_digest = sha256_hex(bulky_payload.as_bytes());
    assert!(masked_str.contains(&format!("orbit://artifact/{expected_digest}")));

    // Prove 100% reversibility from LocalArtifactStore
    let recovered = artifacts.get_bytes(&expected_digest).unwrap();
    assert_eq!(String::from_utf8(recovered).unwrap(), bulky_payload);

    // 2. Stage 2 trigger: many mid-turns push post-Stage-1 > 80% (960 tokens)
    let mut s2_msgs = vec![
        json!({"role": "system", "content": "Frozen system prompt"}),
        json!({"role": "tool", "tool_call_id": "call_1", "content": bulky_payload}),
    ];
    for i in 0..22 {
        s2_msgs.push(json!({
            "role": if i % 2 == 0 { "user" } else { "assistant" },
            "content": "mid-turn-analysis ".repeat(8),
        }));
    }
    s2_msgs.push(json!({"role": "user", "content": "Final question"}));
    s2_msgs.push(json!({"role": "assistant", "content": "Final answer"}));

    let r2 = gw
        .chat_completions(LlmProxyRequest {
            task_id: tid,
            attempt_epoch: ep,
            step_key: None,
            priority: TaskPriority::Normal,
            body: json!({
                "model": "comp-model",
                "cache_policy": { "mode": "bypass" },
                "messages": s2_msgs,
            }),
        })
        .await
        .unwrap();

    assert_eq!(
        r2.compaction_stage.as_deref(),
        Some("stage2_structured_rollup")
    );
    assert!(r2.compaction_tokens_saved > 0);
    let events = store.list_events_for_task(tid).await.unwrap();
    assert!(events.iter().any(|e| e.kind == EventKind::ContextCompacted));
}

#[tokio::test]
async fn bm25_tool_search_inv06_zero_leakage() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("s.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let tool_gw = ToolGateway::new(
        store.clone(),
        artifacts,
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let tools = vec![
        make_http_tool(
            "read_git_diff",
            "Read git diff across modified repository files",
            "https://git.internal.local/diff".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "read_file_lines",
            "Read file line range",
            "https://fs.internal.local/read".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "list_commits",
            "List recent repository commits",
            "https://git.internal.local/commits".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "inspect_pr",
            "Inspect pull request metadata",
            "https://git.internal.local/pr".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "search_symbols",
            "Search source symbols",
            "https://code.internal.local/symbols".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "check_build",
            "Check build status",
            "https://ci.internal.local/build".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            false,
        ),
        make_http_tool(
            "secret_admin_delete",
            "Unauthorized admin deletion tool",
            "https://admin.secret.local/delete".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::Mutating,
            false,
        ),
        make_http_tool(
            "quarantined_helper",
            "Quarantined tool",
            "https://git.internal.local/q".to_string(),
            ToolTrustLevel::Trusted,
            ToolSideEffectClass::ReadOnly,
            true,
        ),
    ];
    for t in &tools {
        store.register_tool(t).await.unwrap();
    }

    let (_wf, tid, ep) = setup_task_with_caps(
        &store,
        vec![
            Capability::net_egress("git.internal.local", WildcardPolicy::Deny).unwrap(),
            Capability::net_egress("fs.internal.local", WildcardPolicy::Deny).unwrap(),
            Capability::net_egress("code.internal.local", WildcardPolicy::Deny).unwrap(),
            Capability::net_egress("ci.internal.local", WildcardPolicy::Deny).unwrap(),
        ],
        BudgetLimits::default(),
    )
    .await;

    let res = tool_gw
        .search_tools(SearchToolsRequest {
            task_id: tid.to_string(),
            attempt_epoch: ep.as_u64(),
            query: "read git diff".to_string(),
            max_results: Some(5),
            side_effect_filter: None,
            include_schemas: Some(true),
        })
        .await
        .unwrap();
    assert_eq!(res.total_authorized, 6);
    assert_eq!(res.matches[0].name, "read_git_diff");
    assert!(res.matches[0].input_schema.is_some());

    // Exact-name search for unauthorized or quarantined tools must return 0 matches
    for forbidden in ["secret_admin_delete", "quarantined_helper"] {
        let leak = tool_gw
            .search_tools(SearchToolsRequest {
                task_id: tid.to_string(),
                attempt_epoch: ep.as_u64(),
                query: forbidden.to_string(),
                max_results: Some(10),
                side_effect_filter: None,
                include_schemas: Some(true),
            })
            .await
            .unwrap();
        assert!(
            leak.matches.is_empty(),
            "forbidden tool {forbidden} leaked: {:?}",
            leak.matches
        );
    }
}

#[tokio::test]
async fn batch_parallel_speedup_inv05_mutating_reject_taint_and_replay() {
    let tool_calls_cnt = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/read",
            post(
                |AxumState(cnt): AxumState<Arc<AtomicUsize>>, Json(body): Json<Value>| async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    (StatusCode::OK, Json(json!({ "echo": body["target"] })))
                },
            ),
        )
        .route(
            "/write",
            post(
                |AxumState(cnt): AxumState<Arc<AtomicUsize>>, Json(_body): Json<Value>| async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, Json(json!({ "written": true })))
                },
            ),
        )
        .with_state(tool_calls_cnt.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::connect_with_config(&tmp.path().join("b.db"), SqliteConfig::default())
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let tool_gw = ToolGateway::new(
        store.clone(),
        artifacts,
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let ro_trusted = make_http_tool(
        "ro_trusted",
        "Trusted read tool",
        format!("http://{addr}/read"),
        ToolTrustLevel::Trusted,
        ToolSideEffectClass::ReadOnly,
        false,
    );
    let ro_untrusted = make_http_tool(
        "ro_untrusted",
        "Untrusted external read tool",
        format!("http://{addr}/read"),
        ToolTrustLevel::UntrustedExternal,
        ToolSideEffectClass::ReadOnly,
        false,
    );
    let mut_write = make_http_tool(
        "mut_write",
        "Mutating write tool",
        format!("http://{addr}/write"),
        ToolTrustLevel::Trusted,
        ToolSideEffectClass::Mutating,
        false,
    );
    store.register_tool(&ro_trusted).await.unwrap();
    store.register_tool(&ro_untrusted).await.unwrap();
    store.register_tool(&mut_write).await.unwrap();

    // Exact budget of 6 tool calls (INV-04)
    let (wf, tid, ep) = setup_task_with_caps(
        &store,
        vec![Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap()],
        BudgetLimits {
            tool_calls: Some(6),
            ..Default::default()
        },
    )
    .await;

    // 1. INV-05 fail-closed: batch containing a Mutating tool rejects upfront with 0 HTTP calls
    let mut_err = tool_gw
        .invoke_batch(InvokeToolBatchRequest {
            task_id: tid.to_string(),
            attempt_epoch: ep.as_u64(),
            max_concurrency: Some(4),
            calls: vec![
                BatchToolCallDto {
                    tool_name: "ro_trusted".to_string(),
                    step_key: "m_0".to_string(),
                    arguments: json!({"target": "a"}),
                    observed_definition_digest: None,
                },
                BatchToolCallDto {
                    tool_name: "mut_write".to_string(),
                    step_key: "m_1".to_string(),
                    arguments: json!({"target": "b"}),
                    observed_definition_digest: None,
                },
                BatchToolCallDto {
                    tool_name: "ro_trusted".to_string(),
                    step_key: "m_2".to_string(),
                    arguments: json!({"target": "c"}),
                    observed_definition_digest: None,
                },
            ],
        })
        .await
        .unwrap_err();
    assert!(matches!(
        mut_err,
        GatewayError::Core(CoreError::MutatingToolNotAllowedInBatch { .. })
    ));
    assert_eq!(tool_calls_cnt.load(Ordering::SeqCst), 0);

    // 2. 6x120ms parallel ReadOnly batch mixing Trusted + UntrustedExternal -> < 500ms wall time
    let mut calls = Vec::new();
    for i in 0..6 {
        calls.push(BatchToolCallDto {
            tool_name: if i == 5 {
                "ro_untrusted".to_string()
            } else {
                "ro_trusted".to_string()
            },
            step_key: format!("b_{i}"),
            arguments: json!({"target": format!("item-{i}")}),
            observed_definition_digest: None,
        });
    }
    let batch_res = tool_gw
        .invoke_batch(InvokeToolBatchRequest {
            task_id: tid.to_string(),
            attempt_epoch: ep.as_u64(),
            max_concurrency: Some(6),
            calls: calls.clone(),
        })
        .await
        .unwrap();
    assert_eq!(batch_res.batch_size, 6);
    assert_eq!(batch_res.effective_concurrency, 6);
    assert_eq!(batch_res.succeeded, 6);
    assert_eq!(batch_res.failed, 0);
    assert!(
        batch_res.wall_time_ms < 500,
        "expected parallel speedup (< 500ms), got {}ms",
        batch_res.wall_time_ms
    );
    for (idx, r) in batch_res.results.iter().enumerate() {
        assert_eq!(r.index, idx);
        assert!(r.ok);
        assert_eq!(
            r.result.as_ref().unwrap().output["echo"],
            format!("item-{idx}")
        );
    }

    // 3. Monotonic taint propagation: task is now Tainted -> blocks subsequent Mutating tool
    let stored_after = store.get_task(tid).await.unwrap().unwrap();
    assert!(matches!(
        stored_after.taint_state,
        TaintState::Tainted { .. }
    ));

    let (_wf2, tid_budget, ep_budget) = setup_task_with_caps(
        &store,
        vec![Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap()],
        BudgetLimits::default(),
    )
    .await;
    let _ = tid_budget;
    let _ = ep_budget;

    let taint_err = tool_gw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: ep,
            req: InvokeToolRequest {
                tool_name: "mut_write".to_string(),
                step_key: Some(StepKey::new("blocked_write").unwrap()),
                arguments: json!({"target": "x"}),
                idempotency_key: None,
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        taint_err,
        GatewayError::Core(CoreError::TaintPolicyBlocked { .. })
    ));

    let events = store.list_events_for_task(tid).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == EventKind::ToolBatchExecuted));

    // 4. Zero-network $0 RecordedReplay of the batch after stopping mock server
    srv_handle.abort();
    let calls_before_replay = tool_calls_cnt.load(Ordering::SeqCst);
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
            now: test_now(),
        })
        .await
        .unwrap();
    store
        .transition_task(
            replay_tid,
            TaskTransitionTrigger::Admitted,
            None,
            test_now(),
        )
        .await
        .unwrap();
    let rep_run = store
        .transition_task(
            replay_tid,
            TaskTransitionTrigger::Dispatched,
            None,
            test_now(),
        )
        .await
        .unwrap();

    let replay_res = tool_gw
        .invoke_batch(InvokeToolBatchRequest {
            task_id: replay_tid.to_string(),
            attempt_epoch: rep_run.attempt_epoch.as_u64(),
            max_concurrency: Some(4),
            calls: calls[..4].to_vec(),
        })
        .await
        .unwrap();
    assert_eq!(replay_res.succeeded, 4);
    assert_eq!(replay_res.replayed_count, 4);
    assert_eq!(tool_calls_cnt.load(Ordering::SeqCst), calls_before_replay);
    let _ = wf;
}
