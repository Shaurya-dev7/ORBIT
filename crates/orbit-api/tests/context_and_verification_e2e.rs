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
    captured_bodies: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl MockLlmState {
    fn new(items: Vec<String>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(items))),
            captured_bodies: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

async fn mock_chat_completions(
    AxumState(state): AxumState<MockLlmState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    state.captured_bodies.lock().unwrap().push(body);
    let content = state
        .responses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| r#"{"passed":true,"score":90,"reason":"ok"}"#.to_string());
    if content == "__HTTP_429__" {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": { "message": "rate limit exceeded", "type": "tokens" }
            })),
        );
    }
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

async fn send_req_headers(
    base: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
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
    for (k, v) in headers {
        builder = builder.header(*k, *v);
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

async fn send_req(
    base: &str,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    send_req_headers(base, method, path, &[], body).await
}

struct TestHarness {
    _dir: TempDir,
    store: Arc<dyn orbit_state::StateStore>,
    base_url: String,
    captured_bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    shutdown: CancellationToken,
    sup_task: tokio::task::JoinHandle<()>,
    srv_task: tokio::task::JoinHandle<()>,
}

impl TestHarness {
    async fn start(llm_responses: Vec<String>) -> Self {
        let mock_state = MockLlmState::new(llm_responses);
        let captured_bodies = Arc::clone(&mock_state.captured_bodies);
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
            draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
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
            captured_bodies,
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
            bound_params: std::collections::BTreeMap::new(),
        });
        let _ = ceiling.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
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
            bound_params: std::collections::BTreeMap::new(),
        });
        let _ = caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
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
            summary: None,
            tags: Vec::new(),
            embedding: None,
            embedding_model: None,
            tenant_id: None,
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
                enforce_cross_family: false,
                producer_model_id: None,
                evidence_context_bundle_id: None,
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

#[tokio::test]
async fn persistent_goal_pinning_survives_turns_and_unpins_via_delete() {
    let harness = TestHarness::start(vec![
        "turn 1 ok".to_string(),
        "turn 2 ok".to_string(),
        "turn 3 ok".to_string(),
    ])
    .await;
    let now = OffsetDateTime::now_utc();
    let aid = AgentId::from_uuid(Uuid::new_v4());
    let mut ceiling = CapabilitySet::new();
    let _ = ceiling.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + time::Duration::hours(24),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    });
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".to_string(),
            name: "pin-agent".to_string(),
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
    harness.register_model("mock-writer").await;

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    harness
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    let mut caps = CapabilitySet::new();
    let _ = caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    });
    harness
        .store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf,
            agent_id: aid,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(format!("pin-{tid}")).unwrap(),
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
    harness
        .store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // 1. Pin persistent directive
    let (s_pin, b_pin) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/tasks/{}/steer", tid.as_uuid()),
        Some(json!({
            "message": "ALWAYS tag pre-2025 papers [PRE-2025]",
            "persistent": true,
        })),
    )
    .await;
    assert_eq!(s_pin, StatusCode::CREATED, "b_pin={b_pin}");
    assert_eq!(b_pin["persistent"], true);
    let directive_id = b_pin["directive_id"].as_str().unwrap().to_string();

    // 2. Turn 1 & Turn 2 BOTH receive [ORBIT_PINNED_CONSTRAINTS]
    let tid_str = tid.as_uuid().to_string();
    let llm_headers = [
        ("x-orbit-task-id", tid_str.as_str()),
        ("x-orbit-attempt-epoch", "1"),
    ];
    for turn in 1..=2 {
        let (st, resp) = send_req_headers(
            &harness.base_url,
            Method::POST,
            "/v1/llm/chat/completions",
            &llm_headers,
            Some(json!({
                "model": "mock-writer",
                "messages": [{ "role": "user", "content": format!("draft part {turn}") }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "turn {turn} failed: {resp}");
    }
    {
        let bodies = harness.captured_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].to_string().contains("[ORBIT_PINNED_CONSTRAINTS]"));
        assert!(bodies[0]
            .to_string()
            .contains("ALWAYS tag pre-2025 papers [PRE-2025]"));
        assert!(bodies[1].to_string().contains("[ORBIT_PINNED_CONSTRAINTS]"));
    }

    // 3. DELETE /v1/tasks/{id}/steer/{directive_id} unpins cleanly
    let (s_del, b_del) = send_req(
        &harness.base_url,
        Method::DELETE,
        &format!("/v1/tasks/{}/steer/{directive_id}", tid.as_uuid()),
        None,
    )
    .await;
    assert_eq!(s_del, StatusCode::OK, "b_del={b_del}");
    assert_eq!(b_del["cleared"], true);

    // 4. Turn 3 no longer receives the unpinned constraint
    let (st3, _) = send_req_headers(
        &harness.base_url,
        Method::POST,
        "/v1/llm/chat/completions",
        &llm_headers,
        Some(json!({
            "model": "mock-writer",
            "messages": [{ "role": "user", "content": "draft part 3" }]
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    {
        let bodies = harness.captured_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        assert!(!bodies[2].to_string().contains("[ORBIT_PINNED_CONSTRAINTS]"));
    }

    harness.stop().await;
}

#[tokio::test]
async fn cross_family_evidence_grounded_verifier_and_retry_with_feedback() {
    let harness = TestHarness::start(vec![
        r#"{"passed":false,"score":32,"reason":"Claimed p95 latency 999ms contradicts authoritative_evidence latency_p95_ms=42"}"#.to_string(),
    ])
    .await;
    let now = OffsetDateTime::now_utc();
    let aid = harness.register_agent("grounded-agent").await;

    for (mid, prov) in [
        ("provider-a:model-a", "provider-a"),
        ("provider-b:model-b", "provider-b"),
    ] {
        harness
            .store
            .register_model(
                &ModelSpec {
                    model_id: mid.to_string(),
                    provider: prov.to_string(),
                    display_name: mid.to_string(),
                    capabilities: vec![
                        ModelCapability::Reasoning,
                        ModelCapability::StructuredOutput,
                    ],
                    context_window_tokens: 128_000,
                    cost_tier: ModelCostTier::Standard,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 100,
                    expected_latency_ms: 40,
                    health: ModelHealthStatus::Healthy,
                    enabled: true,
                    upstream_model_id: None,
                },
                now,
            )
            .await
            .unwrap();
    }

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let producer_tid = harness
        .submit_task_with_state(wf, aid, "research-facts")
        .await;
    harness
        .store
        .transition_task(producer_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(producer_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    let producer_payload =
        json!({ "summary": "Measured benchmark corpus", "latency_p95_ms": 42 }).to_string();
    harness
        .store
        .commit_checkpoint(
            &CheckpointRecord {
                task_id: producer_tid,
                step_key: StepKey::new("research_out").unwrap(),
                attempt_epoch: AttemptEpoch::new(1),
                schema_version: 1,
                kind: CheckpointKind::Step,
                payload_ref: PayloadRef::Inline {
                    media_type: "application/json".to_string(),
                    body: producer_payload,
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
    harness
        .store
        .transition_task(
            producer_tid,
            TaskTransitionTrigger::Completed,
            Some(AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();

    let writer_tid = harness.submit_task_with_state(wf, aid, "writer-task").await;
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    let (s_ctx, b_ctx) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/context/build",
        Some(
            serde_json::to_value(&BuildContextRequest {
                workflow_id: wf,
                target_task_id: writer_tid,
                target_model_id: Some("provider-a:model-a".to_string()),
                upstream_task_ids: vec![producer_tid],
                blackboard_keys: vec![],
                artifact_refs: vec![],
                budget_config: Some(ContextBudgetConfig::default()),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_ctx, StatusCode::CREATED, "b_ctx={b_ctx}");
    let built: ContextBundleResponse = serde_json::from_value(b_ctx).unwrap();

    // Run cross-family evidence-grounded verification with RetryWithFeedback
    let (s_ver, b_ver) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: Some(writer_tid),
                target_output: json!({ "claim": "Observed latency_p95_ms = 999ms" }),
                policy: VerificationPolicy {
                    checks: vec![VerificationCheckSpec::LlmJudge {
                        routing_mode: RoutingMode::Fixed {
                            model_id: "provider-a:model-a".to_string(),
                        },
                        rubric: "Verify numeric claims match authoritative evidence".to_string(),
                        acceptance_criteria: vec!["No fabricated latency".to_string()],
                        min_score: 80,
                        enforce_cross_family: true,
                        producer_model_id: Some("provider-a:model-a".to_string()),
                        evidence_context_bundle_id: Some(built.bundle.bundle_id),
                    }],
                    on_failure: VerificationFailureAction::RetryWithFeedback,
                    max_remediations: 1,
                },
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_ver, StatusCode::CREATED, "b_ver={b_ver}");
    let ver_resp: VerificationResponse = serde_json::from_value(b_ver).unwrap();
    assert_eq!(
        ver_resp.verification.verifier_model_id.as_deref(),
        Some("provider-b:model-b")
    );
    assert_eq!(
        ver_resp.verification.verdict,
        VerificationVerdict::RetryTaskWithFeedback
    );
    assert!(ver_resp
        .feedback_directive
        .as_deref()
        .is_some_and(|s| s.contains("latency_p95_ms=42")));

    // Confirm judge received authoritative_evidence from ContextBundle
    {
        let bodies = harness.captured_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        let body_str = bodies[0].to_string();
        assert!(body_str.contains("model-b"));
        assert!(!body_str.contains("model-a"));
        assert!(body_str.contains("authoritative_evidence"));
        assert!(body_str.contains("latency_p95_ms"));
    }

    // Confirm steering directive from verification_engine was persisted on writer_tid
    let (s_st, b_st) = send_req(
        &harness.base_url,
        Method::GET,
        &format!("/v1/tasks/{}/steering", writer_tid.as_uuid()),
        None,
    )
    .await;
    assert_eq!(s_st, StatusCode::OK);
    let dirs = b_st["directives"].as_array().unwrap();
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0]["source"], "verification_engine");

    // INV-05: RetryWithFeedback with OUTCOME_UNKNOWN effect escalates to human
    let eff_id = EffectId::from_uuid(Uuid::new_v4());
    harness
        .store
        .begin_effect(
            &EffectRecord {
                effect_id: eff_id,
                task_id: writer_tid,
                attempt_epoch: AttemptEpoch::new(1),
                capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny)
                    .unwrap(),
                idempotency_key: IdempotencyKey::new("eff-ver-retry-unk").unwrap(),
                request_digest: ContentDigest::new("3".repeat(64)).unwrap(),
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
                workflow_id: wf,
                plan_id: None,
                task_id: Some(writer_tid),
                target_output: json!({ "score": 0.1 }),
                policy: VerificationPolicy {
                    checks: vec![VerificationCheckSpec::NumericRange {
                        json_pointer: "/score".to_string(),
                        min: Some(0.8),
                        max: Some(1.0),
                    }],
                    on_failure: VerificationFailureAction::RetryWithFeedback,
                    max_remediations: 3,
                },
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_esc, StatusCode::CREATED, "b_esc={b_esc}");
    let esc_resp: VerificationResponse = serde_json::from_value(b_esc).unwrap();
    assert_eq!(
        esc_resp.verification.verdict,
        VerificationVerdict::EscalatedForHuman
    );

    harness.stop().await;
}

#[tokio::test]
async fn atomic_claims_cross_family_and_surgical_repair_e2e() {
    let first_reply = json!({
        "claims": [
            {
                "claim_id": "c1",
                "claim_text": "45/45 accuracy, 3.163s mean latency",
                "span_quote": "45/45 accuracy with 3.163s mean latency",
                "status": "supported",
                "witness_source_id": "bench_summary",
                "reason": "Matched bench_summary"
            },
            {
                "claim_id": "c2",
                "claim_text": "68 priced models evaluated",
                "span_quote": "68 priced models",
                "status": "supported",
                "witness_source_id": "bench_summary",
                "reason": "Matched bench_summary"
            },
            {
                "claim_id": "c3",
                "claim_text": "OpenLux-Chat-7B achieved 112ms on single A100",
                "span_quote": "OpenLux-Chat-7B achieved 112ms on single A100",
                "status": "unsupported",
                "witness_source_id": null,
                "reason": "Not found in authoritative_evidence"
            }
        ]
    })
    .to_string();

    let patched_reply = json!({
        "claims": [
            {
                "claim_id": "c1",
                "claim_text": "45/45 accuracy, 3.163s mean latency",
                "span_quote": "45/45 accuracy with 3.163s mean latency",
                "status": "supported",
                "witness_source_id": "bench_summary",
                "reason": "Matched bench_summary"
            },
            {
                "claim_id": "c2",
                "claim_text": "68 priced models evaluated",
                "span_quote": "68 priced models",
                "status": "supported",
                "witness_source_id": "bench_summary",
                "reason": "Matched bench_summary"
            }
        ]
    })
    .to_string();

    let harness = TestHarness::start(vec![first_reply, patched_reply]).await;
    let aid = harness.register_agent("atomic-writer").await;
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();

    for (model_id, provider) in [
        ("provider-a:model-a", "provider-a"),
        ("provider-b:model-b", "provider-b"),
    ] {
        harness
            .store
            .register_model(
                &ModelSpec {
                    model_id: model_id.to_string(),
                    provider: provider.to_string(),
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

    let src_tid = harness.submit_task_with_state(wf, aid, "ac-src").await;
    harness
        .store
        .transition_task(src_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(src_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    let writer_tid = harness.submit_task_with_state(wf, aid, "ac-wrt").await;
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    harness
        .store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "bench_summary".to_string(),
            value: json!({
                "accuracy": "45/45",
                "mean_latency": "3.163s",
                "priced_models": 68,
            }),
            expected_version: 0,
            conflict_policy: Some(orbit_core::ConflictPolicy::RejectStale),
            base_value: None,
            acl: None,
            ttl_seconds: None,
            summary: Some("45/45 accuracy, 3.163s mean latency, 68 priced models".to_string()),
            tags: vec!["bench".to_string()],
            embedding: None,
            embedding_model: None,
            tenant_id: None,
            caller: orbit_state::StateCallerContext {
                task_id: Some(src_tid),
                attempt_epoch: Some(AttemptEpoch::new(1)),
                principals: vec![src_tid.as_uuid().to_string(), wf.as_uuid().to_string()],
            },
            now,
        })
        .await
        .unwrap();

    let (s_ctx, b_ctx) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/context/build",
        Some(
            serde_json::to_value(&BuildContextRequest {
                workflow_id: wf,
                target_task_id: writer_tid,
                target_model_id: Some("provider-b:model-b".to_string()),
                upstream_task_ids: vec![],
                blackboard_keys: vec![BlackboardKeyRef {
                    scope: StateScope::Workflow,
                    scope_id: wf.as_uuid().to_string(),
                    key: "bench_summary".to_string(),
                }],
                artifact_refs: vec![],
                budget_config: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_ctx, StatusCode::CREATED, "b_ctx={b_ctx}");
    let bundle_id: orbit_core::ContextBundleId =
        serde_json::from_value(b_ctx["bundle"]["bundle_id"].clone())
            .expect("bundle_id in build response");

    let policy = VerificationPolicy {
        checks: vec![
            VerificationCheckSpec::InventoryGrounding {
                allowed_identifiers: vec!["bench:summary-1".to_string()],
                pattern_regex: None,
                forbid_unlisted: true,
                max_unlisted: 0,
            },
            VerificationCheckSpec::AtomicClaims {
                routing_mode: RoutingMode::Fixed {
                    model_id: "provider-a:model-a".to_string(),
                },
                producer_model_id: Some("provider-a:model-a".to_string()),
                enforce_cross_family: true,
                evidence_context_bundle_id: bundle_id,
                max_claims: 24,
                min_supported_ratio: 1.0,
                fail_on_contradiction: true,
                allow_labeled_estimates: true,
                custom_rubric: None,
            },
        ],
        on_failure: VerificationFailureAction::RetryWithFeedback,
        max_remediations: 2,
    };

    let (s1, b1) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: Some(writer_tid),
                target_output: json!({
                    "report": "Source [bench:summary-1]: 45/45 accuracy with 3.163s mean latency across 68 priced models. Also OpenLux-Chat-7B achieved 112ms on single A100."
                }),
                policy: policy.clone(),
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "b1={b1}");
    let resp1: VerificationResponse = serde_json::from_value(b1).unwrap();
    assert_eq!(
        resp1.verification.verifier_model_id.as_deref(),
        Some("provider-b:model-b")
    );
    assert_eq!(
        resp1.verification.verdict,
        VerificationVerdict::RetryTaskWithFeedback
    );
    assert_eq!(resp1.verification.outcomes[1].claims.len(), 3);
    let sr = resp1.surgical_repair.expect("expected surgical_repair");
    assert_eq!(sr.preserve_claims.len(), 2);
    assert_eq!(sr.repair_claims.len(), 1);
    assert_eq!(sr.repair_claims[0].claim_id, "c3");

    let (s_st, b_st) = send_req(
        &harness.base_url,
        Method::GET,
        &format!("/v1/tasks/{}/steering", writer_tid.as_uuid()),
        None,
    )
    .await;
    assert_eq!(s_st, StatusCode::OK);
    let dirs = b_st["directives"].as_array().unwrap();
    assert_eq!(dirs.len(), 1);
    let msg = dirs[0]["message"].as_str().unwrap();
    assert!(msg.contains("PRESERVE"));
    assert!(msg.contains("45/45 accuracy, 3.163s mean latency"));
    assert!(msg.contains("OpenLux-Chat-7B achieved 112ms on single A100"));

    // Re-verify surgically patched output -> passes with 100% supported ratio
    let (s2, b2) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: Some(writer_tid),
                target_output: json!({
                    "report": "Source [bench:summary-1]: 45/45 accuracy with 3.163s mean latency across 68 priced models."
                }),
                policy,
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED, "b2={b2}");
    let resp2: VerificationResponse = serde_json::from_value(b2).unwrap();
    assert_eq!(resp2.verification.verdict, VerificationVerdict::Passed);
    assert_eq!(resp2.verification.outcomes[1].score, Some(100));
    assert!(resp2.surgical_repair.is_none());

    harness.stop().await;
}

#[tokio::test]
async fn atomic_claims_fails_over_across_cross_family_judge_candidates_on_429() {
    // Candidate 1 (deepseek) returns HTTP 429 -> VerificationEngine must fail over to Candidate 2 (qwen)
    let cand2_json = json!({
        "claims": [{
            "claim_id": "c1",
            "claim_text": "Accuracy is 45/45",
            "span_quote": "45/45 accuracy",
            "status": "supported",
            "witness_source_id": "bench_summary",
            "reason": "Verified in evidence"
        }]
    })
    .to_string();
    let harness = TestHarness::start(vec!["__HTTP_429__".to_string(), cand2_json]).await;
    let aid = harness.register_agent("failover-agent").await;
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();

    for (model_id, tier, lat) in [
        (
            "provider-a:nvidia/nemotron-3.5-super-vl-120b-a12b",
            ModelCostTier::Premium,
            800,
        ),
        (
            "provider-a:deepseek-ai/deepseek-v4.1-flash",
            ModelCostTier::Standard,
            400,
        ),
        (
            "provider-a:qwen/qwen4-35b-a3b",
            ModelCostTier::Standard,
            700,
        ),
    ] {
        harness
            .store
            .register_model(
                &ModelSpec {
                    model_id: model_id.to_string(),
                    provider: "provider-a".to_string(),
                    display_name: model_id.to_string(),
                    capabilities: vec![
                        ModelCapability::Reasoning,
                        ModelCapability::StructuredOutput,
                    ],
                    context_window_tokens: 128_000,
                    cost_tier: tier,
                    input_nano_usd_per_token: 100,
                    output_nano_usd_per_token: 100,
                    expected_latency_ms: lat,
                    health: ModelHealthStatus::Healthy,
                    enabled: true,
                    upstream_model_id: None,
                },
                now,
            )
            .await
            .unwrap();
    }

    let writer_tid = harness.submit_task_with_state(wf, aid, "ac-failover").await;
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    harness
        .store
        .transition_task(writer_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    harness
        .store
        .write_shared_state(WriteStateParams {
            scope: StateScope::Workflow,
            scope_id: wf.as_uuid().to_string(),
            key: "bench_summary".to_string(),
            value: json!({"accuracy": "45/45"}),
            expected_version: 0,
            conflict_policy: Some(orbit_core::ConflictPolicy::RejectStale),
            base_value: None,
            acl: None,
            summary: Some("45/45 accuracy".to_string()),
            tags: vec![],
            embedding: None,
            embedding_model: None,
            ttl_seconds: None,
            tenant_id: None,
            caller: orbit_state::StateCallerContext {
                task_id: Some(writer_tid),
                attempt_epoch: Some(AttemptEpoch::new(1)),
                principals: vec![writer_tid.as_uuid().to_string(), wf.as_uuid().to_string()],
            },
            now,
        })
        .await
        .unwrap();

    let (sc, bundle_val) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/context/build",
        Some(json!({
            "workflow_id": wf,
            "target_task_id": writer_tid,
            "target_model_id": "provider-a:nvidia/nemotron-3.5-super-vl-120b-a12b",
            "blackboard_keys": [{
                "scope": "workflow",
                "scope_id": wf.as_uuid().to_string(),
                "key": "bench_summary"
            }]
        })),
    )
    .await;
    assert_eq!(sc, StatusCode::CREATED, "bundle={bundle_val}");
    let bundle_id: orbit_core::ContextBundleId =
        serde_json::from_value(bundle_val["bundle"]["bundle_id"].clone()).unwrap();

    let policy = VerificationPolicy {
        checks: vec![VerificationCheckSpec::AtomicClaims {
            routing_mode: RoutingMode::Fixed {
                model_id: "provider-a:nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(),
            },
            producer_model_id: Some(
                "provider-a:nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(),
            ),
            enforce_cross_family: true,
            evidence_context_bundle_id: bundle_id,
            max_claims: 20,
            min_supported_ratio: 0.95,
            fail_on_contradiction: true,
            allow_labeled_estimates: true,
            custom_rubric: None,
        }],
        on_failure: VerificationFailureAction::RetryWithFeedback,
        max_remediations: 1,
    };

    let (s_ver, b_ver) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/verifications/run",
        Some(
            serde_json::to_value(&RunVerificationRequest {
                workflow_id: wf,
                plan_id: None,
                task_id: Some(writer_tid),
                target_output: json!({
                    "report": "Benchmark reached 45/45 accuracy on the evaluation suite."
                }),
                policy,
                capability_ceiling: vec![],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_ver, StatusCode::CREATED, "b_ver={b_ver}");
    let resp: VerificationResponse = serde_json::from_value(b_ver).unwrap();
    assert_eq!(resp.verification.verdict, VerificationVerdict::Passed);
    assert_eq!(
        resp.verification.verifier_model_id.as_deref(),
        Some("provider-a:qwen/qwen4-35b-a3b")
    );

    harness.stop().await;
}
