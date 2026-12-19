//! End-to-End tests for Cross-Model Context Builder & Verification Engine (`CAP-012` Step 4.3).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, CheckpointKind, CheckpointRecord, ContentDigest, ContextBudgetConfig, EffectId,
    EffectRecord, EffectStatus, EffectTransition, GrantId, IdempotencyKey, ModelCapability,
    ModelCostTier, ModelHealthStatus, ModelSpec, PayloadRef, RoutingMode, StateScope, StepKey,
    TaintState, TaskId, TaskState, TaskTransitionTrigger, VerificationCheckSpec,
    VerificationFailureAction, VerificationPolicy, VerificationVerdict, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    ContextBuilderService, GatewayConfig, LlmGateway, PlanningEngine, PricingTable,
    RateLimitConfig, RateLimitShaper, SecretVault, VerificationEngine,
};
use orbit_protocol::{
    BlackboardKeyRef, BuildContextRequest, ContextBundleResponse, CreatePlanRequest,
    ExecutionPlanResponse, MetricsSnapshotResponse, PlannerConfig, RunVerificationRequest,
    VerificationResponse,
};
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams, WriteStateParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
struct MockLlmState {
    responses: Arc<Mutex<VecDeque<String>>>,
}

impl MockLlmState {
    fn new(items: Vec<String>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(items))),
        }
    }
}

async fn mock_chat_completions(
    AxumState(state): AxumState<MockLlmState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let content = state
        .responses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| r#"{"passed":true,"score":90,"reason":"ok"}"#.to_string());
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-ctx-ver",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content }
            }],
            "usage": { "prompt_tokens": 30, "completion_tokens": 15 }
        })),
    )
}

async fn send_req(
    base: &str,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let bytes = match body {
        Some(v) => Bytes::from(serde_json::to_vec(&v).unwrap()),
        None => Bytes::new(),
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base}{path}"));
    if !bytes.is_empty() {
        builder = builder.header("content-type", "application/json");
    }
    let req = builder.body(Full::new(bytes)).unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let val = if raw.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }))
    };
    (status, val)
}

struct TestHarness {
    _dir: TempDir,
    store: Arc<dyn orbit_state::StateStore>,
    base_url: String,
    shutdown: CancellationToken,
    sup_task: tokio::task::JoinHandle<()>,
    srv_task: tokio::task::JoinHandle<()>,
}

impl TestHarness {
    async fn start(llm_responses: Vec<String>) -> Self {
        let mock_state = MockLlmState::new(llm_responses);
        let mock_app = Router::new()
            .route("/chat/completions", post(mock_chat_completions))
            .with_state(mock_state);
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_app).await;
        });

        let dir = TempDir::new().unwrap();
        let store: Arc<dyn orbit_state::StateStore> = Arc::new(
            SqliteStore::connect(&dir.path().join("ctx_ver_e2e.db"), false)
                .await
                .unwrap(),
        );
        let artifacts: Arc<dyn orbit_state::ArtifactStore> =
            Arc::new(LocalArtifactStore::new(dir.path()));
        let vault = Arc::new(SecretVault::new());
        let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));

        let gateway = Arc::new(
            LlmGateway::new(
                Arc::clone(&store),
                GatewayConfig {
                    upstream_url: format!("http://{mock_addr}"),
                    ..Default::default()
                },
                vault,
                shaper,
                PricingTable::default(),
            )
            .unwrap(),
        );
        let planner = Arc::new(PlanningEngine::new(
            Arc::clone(&store),
            Arc::clone(&gateway),
        ));
        let context_builder = Arc::new(ContextBuilderService::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
        ));
        let verifier = Arc::new(VerificationEngine::new(
            Arc::clone(&store),
            Arc::clone(&gateway),
            Arc::clone(&planner),
        ));

        let sup_cfg = SupervisorConfig::new(
            "orbit_mock_worker".into(),
            default_ipc_address(dir.path(), Uuid::new_v4()),
        );
        let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), sup_cfg));
        let sup_handle = supervisor.handle();
        let shutdown = CancellationToken::new();
        let sup_shut = shutdown.clone();
        let sup_task = tokio::spawn(async move {
            let _ = supervisor.run(sup_shut).await;
        });

        let app = build_router(AppState {
            store: Arc::clone(&store),
            artifacts,
            supervisor: sup_handle,
            gateway: Some(gateway),
            tool_gateway: None,
            planner: Some(planner),
            context_builder: Some(context_builder),
            verifier: Some(verifier),
            api_key: None,
            auth_config: orbit_api::AuthConfig::default(),
            ui_dir: None,
            cors_origins: vec![],
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_shut = shutdown.clone();
        let srv_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { srv_shut.cancelled().await })
                .await;
        });

        Self {
            _dir: dir,
            store,
            base_url: format!("http://{addr}"),
            shutdown,
            sup_task,
            srv_task,
        }
    }

    async fn register_agent(&self, name: &str) -> AgentId {
        let aid = AgentId::from_uuid(Uuid::new_v4());
        self.register_agent_with_id(aid, name).await;
        aid
    }

    async fn register_agent_with_id(&self, aid: AgentId, name: &str) {
        let now = OffsetDateTime::now_utc();
        let mut ceiling = CapabilitySet::new();
        let exp = now + time::Duration::hours(24);
        let _ = ceiling.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
        });
        let _ = ceiling.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
        });
        self.store
            .register_agent(&AgentSpec {
                agent_id: aid,
                version: "1.0.0".to_string(),
                name: name.to_string(),
                runtime: "mock".to_string(),
                entrypoint: "orbit_mock_worker".to_string(),
                capability_ceiling: ceiling,
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: now,
            })
            .await
            .unwrap();
    }

    async fn register_model(&self, model_id: &str) {
        let now = OffsetDateTime::now_utc();
        self.store
            .register_model(
                &ModelSpec {
                    model_id: model_id.to_string(),
                    provider: "mock".to_string(),
                    display_name: model_id.to_string(),
                    capabilities: vec![
                        ModelCapability::Reasoning,
                        ModelCapability::StructuredOutput,
                    ],
                    context_window_tokens: 128_000,
                    cost_tier: ModelCostTier::Standard,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 100,
                    expected_latency_ms: 50,
                    health: ModelHealthStatus::Healthy,
                    enabled: true,
                    upstream_model_id: None,
                },
                now,
            )
            .await
            .unwrap();
    }

    async fn submit_task_with_state(&self, wf: WorkflowId, aid: AgentId, key: &str) -> TaskId {
        let now = OffsetDateTime::now_utc();
        self.store
            .ensure_workflow(wf, &BudgetLimits::default(), now)
            .await
            .unwrap();
        let tid = TaskId::from_uuid(Uuid::new_v4());
        let mut caps = CapabilitySet::new();
        let exp = now + time::Duration::hours(1);
        let _ = caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
        });
        let _ = caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
        });
        self.store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf,
                agent_id: aid,
                agent_version: "1.0.0".to_string(),
                priority: "normal".to_string(),
                idempotency_key: IdempotencyKey::new(key).unwrap(),
                request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
                input_json: json!({}),
                requested_caps: caps,
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .unwrap();
        tid
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.sup_task.await;
        let _ = self.srv_task.await;
    }
}

#[tokio::test]
async fn context_handoff_offloads_24k_history_and_propagates_taint() {
    let harness = TestHarness::start(vec![]).await;
    let aid = harness.register_agent("researcher").await;
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();

    let task_a = harness.submit_task_with_state(wf, aid, "ctx-src-a").await;
    harness
        .store
        .transition_task(task_a, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(task_a, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    let task_b = harness.submit_task_with_state(wf, aid, "ctx-dst-b").await;

    // Mark Task A tainted and save a 24 KiB step checkpoint + raw conversation history
    let taint_a = TaintState::Tainted {
        sources: vec!["external_web".to_string()],
    };
    harness
        .store
        .update_task_taint(task_a, &taint_a, now)
        .await
        .unwrap();

    let large_payload = json!({
        "findings": "A".repeat(24 * 1024),
        "messages": [{"role": "user", "content": "raw chat transcript 1"}, {"role": "assistant", "content": "raw chat transcript 2"}]
    });
    let payload_str = large_payload.to_string();
    harness
        .store
        .commit_checkpoint(
            &CheckpointRecord {
                task_id: task_a,
                step_key: StepKey::new("research_out").unwrap(),
                attempt_epoch: AttemptEpoch::new(1),
                schema_version: 1,
                kind: CheckpointKind::Step,
                payload_ref: PayloadRef::Inline {
                    media_type: "application/json".to_string(),
                    body: payload_str,
                },
                payload_digest: ContentDigest::new("a".repeat(64)).unwrap(),
                request_digest: None,
                cost_nano_usd: orbit_core::NanoUsd::ZERO,
                created_at: now,
            },
            now,
        )
        .await
        .unwrap();

    // Write a scoped blackboard summary
    let _ = harness
        .store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "summary".to_string(),
            value: json!({ "bullet": "key architecture takeaway" }),
            expected_version: 0,
            conflict_policy: Some(orbit_core::ConflictPolicy::RejectStale),
            base_value: None,
            acl: None,
            ttl_seconds: None,
            caller: orbit_state::StateCallerContext {
                task_id: Some(task_a),
                attempt_epoch: Some(AttemptEpoch::new(1)),
                principals: vec![task_a.as_uuid().to_string(), wf.as_uuid().to_string()],
            },
            now,
        })
        .await
        .unwrap();

    let req = BuildContextRequest {
        workflow_id: wf,
        target_task_id: task_b,
        target_model_id: Some("model-b".to_string()),
        upstream_task_ids: vec![task_a],
        blackboard_keys: vec![BlackboardKeyRef {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "summary".to_string(),
        }],
        artifact_refs: vec![],
        budget_config: Some(ContextBudgetConfig {
            max_inline_bytes: 2048,
            max_upstream_summary_bytes: 1024,
            max_blackboard_entries: 16,
            include_artifact_refs: true,
        }),
    };

    let (status, body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/context/build",
        Some(serde_json::to_value(&req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body={body}");
    let resp: ContextBundleResponse = serde_json::from_value(body).unwrap();
    assert!(resp.bundle.total_inline_bytes <= 2048);
    assert!(resp.bundle.omitted_raw_history_bytes > 24 * 1024);
    assert!(resp.bundle.merged_taint.is_tainted());
    assert_eq!(resp.bundle.context_digest.as_str().len(), 64);

    // Anti-laundering: Task B must now be persisted as Tainted in SQLite
    let stored_b = harness.store.get_task(task_b).await.unwrap().unwrap();
    assert!(stored_b.taint_state.is_tainted());

    harness.stop().await;
}

#[tokio::test]
async fn deterministic_and_llm_judge_verification_with_metrics_and_remediation() {
    // Queue 4 mock LLM responses:
    // 1. LlmJudge pass (score 92)
    // 2. LlmJudge fail (score 40)
    // 3. Initial plan (1 task)
    // 4. Replan v2 (1 task) triggered automatically by VerificationEngine
    let a1_id = Uuid::new_v4();
    let plan_v1 = json!({
        "tasks": [{
            "node_key": "draft",
            "agent_id": a1_id.to_string(),
            "description": "Draft output",
            "input": { "mode": "complete" },
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();
    let replan_v2 = json!({
        "from_version": 1,
        "failed_node_key": "draft",
        "reason": "Verification failed: score below threshold",
        "preserved_completed_nodes": [],
        "revised_tasks": [{
            "node_key": "draft_v2",
            "agent_id": a1_id.to_string(),
            "description": "Draft v2",
            "input": { "mode": "complete" },
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    let harness = TestHarness::start(vec![
        r#"{"passed":true,"score":92,"reason":"meets all criteria"}"#.to_string(),
        r#"{"passed":false,"score":40,"reason":"missing depth"}"#.to_string(),
        plan_v1,
        replan_v2,
    ])
    .await;

    let now = OffsetDateTime::now_utc();
    harness
        .register_agent_with_id(AgentId::from_uuid(a1_id), "drafter")
        .await;
    harness.register_model("judge-std").await;

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    // Ensure workflow exists
    let _ = harness
        .submit_task_with_state(wf, AgentId::from_uuid(a1_id), "seed-wf")
        .await;

    let policy = VerificationPolicy {
        checks: vec![
            VerificationCheckSpec::JsonSchema {
                schema: json!({
                    "type": "object",
                    "required": ["summary", "confidence"],
                    "properties": {
                        "summary": { "type": "string" },
                        "confidence": { "type": "number" }
                    }
                }),
            },
            VerificationCheckSpec::RequiredKeywords {
                must_contain: vec!["orbit".to_string()],
                must_not_contain: vec!["secret".to_string()],
                case_sensitive: false,
            },
            VerificationCheckSpec::NumericRange {
                json_pointer: "/confidence".to_string(),
                min: Some(0.5),
                max: Some(1.0),
            },
            VerificationCheckSpec::LlmJudge {
                routing_mode: RoutingMode::Fixed {
                    model_id: "judge-std".to_string(),
                },
                rubric: "Evaluate clarity and accuracy".to_string(),
                acceptance_criteria: vec!["Explains ORBIT cleanly".to_string()],
                min_score: 75,
            },
        ],
        on_failure: VerificationFailureAction::Fail,
        max_remediations: 1,
    };

    // 1. Passing verification (deterministic + LlmJudge score=92 >= 75)
    let (s_pass, b_pass) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: None,
                target_output: json!({ "summary": "ORBIT kernel architecture", "confidence": 0.95 }),
                policy: policy.clone(),
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_pass, StatusCode::CREATED, "b_pass={b_pass}");
    let v_pass: VerificationResponse = serde_json::from_value(b_pass).unwrap();
    assert_eq!(v_pass.verification.verdict, VerificationVerdict::Passed);
    assert_eq!(v_pass.verification.outcomes.len(), 4);
    assert_eq!(
        v_pass.verification.verifier_model_id.as_deref(),
        Some("judge-std")
    );

    // 2. Failing verification (LlmJudge score=40 < 75) -> Failed
    let (s_fail, b_fail) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: None,
                target_output: json!({ "summary": "ORBIT", "confidence": 0.8 }),
                policy,
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_fail, StatusCode::CREATED, "b_fail={b_fail}");
    let v_fail: VerificationResponse = serde_json::from_value(b_fail).unwrap();
    assert_eq!(v_fail.verification.verdict, VerificationVerdict::Failed);

    // Verify GET /v1/metrics recorded LlmJudge token usage (no gateway bypass)
    let (m_status, m_body) = send_req(&harness.base_url, Method::GET, "/v1/metrics", None).await;
    assert_eq!(m_status, StatusCode::OK);
    let metrics: MetricsSnapshotResponse = serde_json::from_value(m_body).unwrap();
    assert!(metrics.llm_calls_total >= 2);
    assert!(metrics.measured_input_tokens >= 60);

    // 3. Remediation TriggerReplan -> automatically creates Plan v2 (replan_count = 1)
    let (_, p_body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "verify remediation".into(),
                workflow_id: None,
                planner_config: PlannerConfig::default(),
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    let created_plan: ExecutionPlanResponse = serde_json::from_value(p_body).unwrap();

    let (s_rem, b_rem) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: created_plan.plan.workflow_id,
                plan_id: Some(created_plan.plan.plan_id),
                task_id: None,
                target_output: json!({ "score": 0.1 }),
                policy: VerificationPolicy {
                    checks: vec![VerificationCheckSpec::NumericRange {
                        json_pointer: "/score".to_string(),
                        min: Some(0.8),
                        max: Some(1.0),
                    }],
                    on_failure: VerificationFailureAction::TriggerReplan,
                    max_remediations: 1,
                },
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_rem, StatusCode::CREATED, "b_rem={b_rem}");
    let v_rem: VerificationResponse = serde_json::from_value(b_rem).unwrap();
    assert_eq!(
        v_rem.verification.verdict,
        VerificationVerdict::RemediateReplan
    );
    let replanned = v_rem.replan_triggered_plan.unwrap();
    assert_eq!(replanned.plan.plan_version, 2);
    assert_eq!(replanned.plan.replan_count, 1);

    // 4. INV-05: Unresolved OUTCOME_UNKNOWN effect forces EscalatedForHuman and pauses task
    let wf_unk = WorkflowId::from_uuid(Uuid::new_v4());
    let tid_unk = harness
        .submit_task_with_state(wf_unk, AgentId::from_uuid(a1_id), "unk-task")
        .await;
    harness
        .store
        .transition_task(tid_unk, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(tid_unk, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    let eff_id = EffectId::from_uuid(Uuid::new_v4());
    harness
        .store
        .begin_effect(
            &EffectRecord {
                effect_id: eff_id,
                task_id: tid_unk,
                attempt_epoch: AttemptEpoch::new(1),
                capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny)
                    .unwrap(),
                idempotency_key: IdempotencyKey::new("eff-ver-unk").unwrap(),
                request_digest: ContentDigest::new("2".repeat(64)).unwrap(),
                status: EffectStatus::Pending,
                receipt_ref: None,
                resolution_source: None,
                updated_at: now,
            },
            now,
        )
        .await
        .unwrap();
    harness
        .store
        .transition_effect(
            eff_id,
            Some(AttemptEpoch::new(1)),
            EffectTransition::MarkOutcomeUnknown,
            now,
        )
        .await
        .unwrap();

    let (s_esc, b_esc) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf_unk,
                plan_id: None,
                task_id: Some(tid_unk),
                target_output: json!({ "score": 0.1 }),
                policy: VerificationPolicy {
                    checks: vec![VerificationCheckSpec::NumericRange {
                        json_pointer: "/score".to_string(),
                        min: Some(0.8),
                        max: Some(1.0),
                    }],
                    on_failure: VerificationFailureAction::TriggerReplan,
                    max_remediations: 2,
                },
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_esc, StatusCode::CREATED, "b_esc={b_esc}");
    let v_esc: VerificationResponse = serde_json::from_value(b_esc).unwrap();
    assert_eq!(
        v_esc.verification.verdict,
        VerificationVerdict::EscalatedForHuman
    );
    let paused_task = harness.store.get_task(tid_unk).await.unwrap().unwrap();
    assert_eq!(paused_task.record.state, TaskState::Paused);

    harness.stop().await;
}
